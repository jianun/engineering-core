//! Verification evidence: which configured task results cover the *current* code.
//!
//! A run records a fingerprint of the module's source state when it starts. The
//! fingerprint covers tracked changes against HEAD and untracked, non-ignored files
//! below the module (Git only), excluding the build root and `.pi/`. Any later edit
//! changes the fingerprint, so older results become stale.
use crate::context::Context as Project;
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

/// Untracked files larger than this are fingerprinted by size and mtime only.
const HASH_LIMIT: u64 = 1024 * 1024;

fn git(module: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(module)
        .args(args)
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

fn excludes(c: &Project) -> Vec<String> {
    let mut v = vec![".".to_owned(), ":(exclude).pi".to_owned()];
    if let Ok(rel) = c.build.strip_prefix(&c.module) {
        if !rel.as_os_str().is_empty() {
            v.push(format!(":(exclude){}", rel.display()));
        }
    }
    v
}

/// Fingerprint of the module's current source state, or None outside Git.
pub fn fingerprint(c: &Project) -> Option<String> {
    let m = &c.module;
    let head =
        git(m, &["rev-parse", "--verify", "-q", "HEAD"]).unwrap_or_else(|| b"no-commit".to_vec());
    let specs = excludes(c);
    let spec: Vec<&str> = specs.iter().map(String::as_str).collect();
    let mut input = b"engineering-core-fingerprint-v1\0".to_vec();
    input.extend_from_slice(&head);
    let mut diff_args = vec![
        "diff",
        "HEAD",
        "--no-ext-diff",
        "--no-textconv",
        "--binary",
        "--",
    ];
    if head == b"no-commit" {
        diff_args = vec!["diff", "--cached", "--no-ext-diff", "--binary", "--"];
    }
    diff_args.extend(&spec);
    input.extend_from_slice(&git(m, &diff_args)?);
    let mut ls = vec!["ls-files", "-z", "--others", "--exclude-standard", "--"];
    ls.extend(&spec);
    let untracked = git(m, &ls)?;
    for rel in untracked.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let rel = String::from_utf8_lossy(rel);
        let p = m.join(rel.as_ref());
        input.extend_from_slice(b"\0untracked\0");
        input.extend_from_slice(rel.as_bytes());
        match fs::symlink_metadata(&p) {
            Ok(md) if md.is_file() && md.len() <= HASH_LIMIT => {
                if let Ok(b) = fs::read(&p) {
                    input.extend_from_slice(crate::context::digest(&b).as_bytes());
                }
            }
            Ok(md) => {
                let mtime = md
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                input.extend_from_slice(format!("{}:{mtime}", md.len()).as_bytes());
            }
            Err(_) => {}
        }
    }
    Some(crate::context::digest(&input))
}

/// A task exiting with this code (EX_UNAVAILABLE) reports that a prerequisite is
/// unavailable (for example the test device is offline). That is not a code failure.
pub const EX_UNAVAILABLE: i64 = 69;

/// Creation order of a run record: (nanoseconds, id).
pub fn created_key(s: &Value) -> (u64, String) {
    (
        s["created_ns"].as_u64().unwrap_or(
            s["created"]
                .as_u64()
                .unwrap_or(0)
                .saturating_mul(1_000_000_000),
        ),
        s["id"].as_str().unwrap_or("").to_owned(),
    )
}

/// Tasks whose results decide the verdict; others (lint, ...) only matter when they
/// fail, block or are still running.
const GATING: &[&str] = &["build", "test"];
/// Tasks that are reported next to the verdict but never change it (a coverage report
/// describes the code; it does not decide whether the code is verified).
const REPORT_ONLY: &[&str] = &["coverage"];

/// Requirements of `task` that run `r` did not meet. Each required task needs a passed run
/// on the very same code that was created before `r` (the dependent started after it
/// finished, because runs of one environment are serialized in creation order) and whose
/// own requirements were met, so a chain such as coverage -> test -> build holds all the
/// way down. Requirement cycles are rejected when the configuration is validated.
fn unmet_for(c: &Project, runs: &[Value], r: &Value, task: &str) -> Vec<String> {
    c.data
        .requires
        .get(task)
        .map(|req| {
            req.iter()
                .filter(|dep| {
                    !runs.iter().any(|b| {
                        b["task"] == dep.as_str()
                            && b["status"] == "passed"
                            && b["source_fingerprint"].is_string()
                            && b["source_fingerprint"] == r["source_fingerprint"]
                            && created_key(b) < created_key(r)
                            && unmet_for(c, runs, b, dep).is_empty()
                    })
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Classify the newest run of each configured task against the current fingerprint.
/// `runs` is newest first.
pub fn evaluate(c: &Project, runs: &[Value]) -> Value {
    let now = fingerprint(c);
    let on_now = |r: &Value| now.is_some() && r["source_fingerprint"].as_str() == now.as_deref();
    let mut tasks = serde_json::Map::new();
    for name in c.data.task_names() {
        // Prefer the newest run on exactly the current code whose requirements are met (e.g.
        // after reverting an edit); then the newest on the current code; otherwise the
        // newest run of the task, which is then stale.
        let of_task = || runs.iter().filter(|r| r["task"] == name.as_str());
        let current: Vec<&Value> = of_task().filter(|r| on_now(r)).collect();
        let latest = current
            .iter()
            .find(|r| unmet_for(c, runs, r, &name).is_empty())
            .or(current.first())
            .copied()
            .or_else(|| of_task().next());
        let mut row = match latest {
            None => json!({"state": "not_run"}),
            Some(r) => {
                let status = r["status"].as_str().unwrap_or("");
                let state = match status {
                    "queued" | "running" | "cancelling" if on_now(r) => "running",
                    "queued" | "running" | "cancelling" => "running_stale",
                    _ if !on_now(r) => "stale",
                    "passed" => "verified",
                    "failed" if r["exit_code"].as_i64() == Some(EX_UNAVAILABLE) => "blocked",
                    "failed" | "timeout" | "cancelled" => "failed",
                    _ => "blocked",
                };
                let unmet = if matches!(state, "verified" | "failed" | "blocked") {
                    unmet_for(c, runs, r, &name)
                } else {
                    Vec::new()
                };
                let mut row = json!({"state": if unmet.is_empty() { state } else { "unmet" },
                       "run_id": r["id"], "status": status, "exit_code": r["exit_code"],
                       "termination_reason": r["termination_reason"]});
                if !unmet.is_empty() {
                    row["unmet"] = json!(unmet);
                }
                row
            }
        };
        if let Some(req) = c.data.requires.get(&name) {
            row["requires"] = json!(req);
        }
        if REPORT_ONLY.contains(&name.as_str()) {
            row["report_only"] = json!(true);
        }
        tasks.insert(name, row);
    }
    // Report-only tasks are shown but never decide, block or delay the verdict.
    let states: Vec<&str> = tasks
        .iter()
        .filter(|(n, _)| !REPORT_ONLY.contains(&n.as_str()))
        .filter_map(|(_, t)| t["state"].as_str())
        .collect();
    let gating: Vec<&str> = GATING
        .iter()
        .filter_map(|g| tasks.get(*g).and_then(|t| t["state"].as_str()))
        .collect();
    // Overall verdict for the current code, worst first. "verified" needs every configured
    // build/test task verified; a configured test that was never run is not verified.
    let verdict = if now.is_none() {
        "unknown"
    } else if states.contains(&"blocked") {
        "blocked"
    } else if states.contains(&"failed") {
        "failed"
    } else if states.iter().any(|s| s.starts_with("running")) {
        "running"
    } else if !gating.is_empty() && gating.iter().all(|s| *s == "verified") {
        "verified"
    } else {
        "not_verified"
    };
    json!({
        "fingerprint": now,
        "verdict": verdict,
        "tasks": tasks,
        "note": if now.is_none() { "not a Git repository: results cannot be tied to the current code" }
                else { "a result counts only if the run started on exactly the current code (tracked changes and untracked files, excluding the build root); a task with requirements counts only if they were verified on that code before it" },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ctx(dir: &Path) -> Project {
        crate::context::load(dir).unwrap()
    }
    fn sh(dir: &Path, args: &[&str]) {
        assert!(Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success());
    }
    #[test]
    fn edits_change_fingerprint_but_build_output_does_not() {
        let d = std::env::temp_dir().join(format!("eng-fp-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(d.join(".pi")).unwrap();
        fs::write(
            d.join(".pi/engineering.json"),
            r#"{"tasks":{"build":[["make"]],"test":[["make","t"]]}}"#,
        )
        .unwrap();
        fs::write(d.join("a.c"), "int a;").unwrap();
        sh(&d, &["init", "-q"]);
        sh(
            &d,
            &["-c", "user.email=t@t", "-c", "user.name=t", "add", "-A"],
        );
        sh(
            &d,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "x",
            ],
        );
        let c = ctx(&d);
        let f0 = fingerprint(&c).unwrap();
        assert_eq!(fingerprint(&c).unwrap(), f0, "stable");
        fs::create_dir_all(d.join("build")).unwrap();
        fs::write(d.join("build/out.o"), "obj").unwrap();
        fs::write(d.join(".pi/note"), "x").unwrap();
        assert_eq!(
            fingerprint(&c).unwrap(),
            f0,
            "build root and .pi are excluded"
        );
        fs::write(d.join("a.c"), "int a = 1;").unwrap();
        let f1 = fingerprint(&c).unwrap();
        assert_ne!(f1, f0, "tracked edit");
        fs::write(d.join("new.h"), "#pragma once").unwrap();
        let f2 = fingerprint(&c).unwrap();
        assert_ne!(f2, f1, "new untracked file");
        fs::write(d.join("new.h"), "#pragma once\n").unwrap();
        assert_ne!(fingerprint(&c).unwrap(), f2, "untracked content");

        let now = fingerprint(&c).unwrap();
        let runs = vec![
            json!({"id":"b2","task":"build","status":"passed","source_fingerprint":now}),
            json!({"id":"b1","task":"build","status":"failed","source_fingerprint":"old"}),
        ];
        let e = evaluate(&c, &runs);
        assert_eq!(e["tasks"]["build"]["state"], "verified");
        assert_eq!(e["tasks"]["test"]["state"], "not_run");
        assert_eq!(
            e["verdict"], "not_verified",
            "a configured test that never ran is not verified"
        );
        let e = evaluate(
            &c,
            &[json!({"id":"b","task":"build","status":"passed","source_fingerprint":"old"})],
        );
        assert_eq!(
            (e["tasks"]["build"]["state"].as_str(), e["verdict"].as_str()),
            (Some("stale"), Some("not_verified"))
        );
        let e = evaluate(
            &c,
            &[json!({"id":"b","task":"build","status":"failed","source_fingerprint":now})],
        );
        assert_eq!(e["verdict"], "failed");
        let e = evaluate(
            &c,
            &[json!({"id":"b","task":"build","status":"uncertain","source_fingerprint":now})],
        );
        assert_eq!(e["verdict"], "blocked");
        let e = evaluate(
            &c,
            &[json!({"id":"b","task":"build","status":"running","source_fingerprint":now})],
        );
        assert_eq!(e["verdict"], "running");
        fs::remove_dir_all(d).unwrap();
    }

    fn repo(cfg: &str) -> (std::path::PathBuf, Project) {
        let d = std::env::temp_dir().join(format!("eng-ev-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(d.join(".pi")).unwrap();
        fs::write(d.join(".pi/engineering.json"), cfg).unwrap();
        fs::write(d.join("a.c"), "int a;").unwrap();
        sh(&d, &["init", "-q"]);
        sh(
            &d,
            &["-c", "user.email=t@t", "-c", "user.name=t", "add", "-A"],
        );
        sh(
            &d,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "x",
            ],
        );
        let c = ctx(&d);
        (d, c)
    }
    fn run(id: &str, task: &str, status: &str, ns: u64, fp: &str, code: Option<i64>) -> Value {
        json!({"id":id,"task":task,"status":status,"created_ns":ns,"source_fingerprint":fp,"exit_code":code})
    }

    #[test]
    fn a_task_counts_only_if_its_requirements_were_verified_before_it() {
        let (d, c) =
            repo(r#"{"tasks":{"build":[["b"]],"test":[["t"]]},"requires":{"test":["build"]}}"#);
        let now = fingerprint(&c).unwrap();
        let state = |runs: &[Value]| {
            let e = evaluate(&c, runs);
            (
                e["tasks"]["test"]["state"].as_str().unwrap().to_owned(),
                e["verdict"].as_str().unwrap().to_owned(),
                e["tasks"]["test"]["unmet"].clone(),
            )
        };
        // Test without any build: its result says nothing about the current binary.
        let (st, verdict, unmet) = state(&[run("t1", "test", "passed", 20, &now, Some(0))]);
        assert_eq!((st.as_str(), verdict.as_str()), ("unmet", "not_verified"));
        assert_eq!(unmet, json!(["build"]));
        // Build first, then test, on the same code: verified.
        let ok = [
            run("t1", "test", "passed", 20, &now, Some(0)),
            run("b1", "build", "passed", 10, &now, Some(0)),
        ];
        assert_eq!(state(&ok).0, "verified");
        assert_eq!(state(&ok).1, "verified");
        // A build created after the test does not cover it (the test ran on an older binary).
        let late = [
            run("b1", "build", "passed", 30, &now, Some(0)),
            run("t1", "test", "passed", 20, &now, Some(0)),
        ];
        assert_eq!(state(&late).0, "unmet");
        // A build of different code does not count; neither does a failed build.
        let other = [
            run("t1", "test", "passed", 20, &now, Some(0)),
            run("b1", "build", "passed", 10, "old", Some(0)),
        ];
        assert_eq!(state(&other).0, "unmet");
        let broken = [
            run("t1", "test", "passed", 20, &now, Some(0)),
            run("b1", "build", "failed", 10, &now, Some(1)),
        ];
        assert_eq!(state(&broken).0, "unmet");
        // A failing test on a stale binary is not evidence either.
        assert_eq!(
            state(&[run("t1", "test", "failed", 20, &now, Some(1))]).0,
            "unmet"
        );
        // With the requirement met, a failure is a failure; exit 69 means "prerequisite
        // unavailable" and is reported as blocked, never as a code failure.
        let failed = [
            run("t1", "test", "failed", 20, &now, Some(1)),
            run("b1", "build", "passed", 10, &now, Some(0)),
        ];
        assert_eq!(
            (state(&failed).0.as_str(), state(&failed).1.as_str()),
            ("failed", "failed")
        );
        let blocked = [
            run("t1", "test", "failed", 20, &now, Some(EX_UNAVAILABLE)),
            run("b1", "build", "passed", 10, &now, Some(0)),
        ];
        assert_eq!(
            (state(&blocked).0.as_str(), state(&blocked).1.as_str()),
            ("blocked", "blocked")
        );
        // Only a build verified on the code, test never run: not verified.
        let e = evaluate(&c, &[run("b1", "build", "passed", 10, &now, Some(0))]);
        assert_eq!(e["verdict"], "not_verified");
        assert_eq!(e["tasks"]["test"]["requires"], json!(["build"]));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn projects_without_a_test_task_verify_on_build_alone() {
        let (d, c) = repo(r#"{"tasks":{"build":[["b"]],"lint":[["l"]]}}"#);
        let now = fingerprint(&c).unwrap();
        let e = evaluate(&c, &[run("b1", "build", "passed", 10, &now, Some(0))]);
        assert_eq!(e["verdict"], "verified", "lint is not gating: {e}");
        // ...but a failing lint still fails the verdict.
        let e = evaluate(
            &c,
            &[
                run("l1", "lint", "failed", 20, &now, Some(1)),
                run("b1", "build", "passed", 10, &now, Some(0)),
            ],
        );
        assert_eq!(e["verdict"], "failed");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn coverage_follows_the_chain_but_never_decides_the_verdict() {
        let (d, c) = repo(
            r#"{"tasks":{"build":[["b"]],"test":[["t"]],"coverage":[["c"]]},
                "requires":{"test":["build"],"coverage":["test"]}}"#,
        );
        let now = fingerprint(&c).unwrap();
        let b = run("b1", "build", "passed", 10, &now, Some(0));
        let t = run("t1", "test", "passed", 20, &now, Some(0));
        let cov = |status: &str, code: Option<i64>| run("c1", "coverage", status, 30, &now, code);
        let coverage = |runs: &[Value]| {
            let e = evaluate(&c, runs);
            (
                e["tasks"]["coverage"]["state"].as_str().unwrap().to_owned(),
                e["verdict"].as_str().unwrap().to_owned(),
                e["tasks"]["coverage"]["unmet"].clone(),
            )
        };
        // Coverage needs the tests verified first.
        let (st, _, unmet) = coverage(&[cov("passed", Some(0)), b.clone()]);
        assert_eq!((st.as_str(), unmet), ("unmet", json!(["test"])));
        // ...and the chain holds all the way down: a test that ran without a build is itself
        // unmet, so coverage after it is unmet too.
        assert_eq!(coverage(&[cov("passed", Some(0)), t.clone()]).0, "unmet");
        // Full chain on the same code: verified, marked report-only.
        let full = [cov("passed", Some(0)), t.clone(), b.clone()];
        let (st, verdict, _) = coverage(&full);
        assert_eq!((st.as_str(), verdict.as_str()), ("verified", "verified"));
        assert_eq!(
            evaluate(&c, &full)["tasks"]["coverage"]["report_only"],
            true
        );
        assert!(evaluate(&c, &full)["tasks"]["build"]["report_only"].is_null());
        // A coverage run that fails, is blocked or is still running does not change the verdict.
        for (status, code) in [("failed", Some(1)), ("failed", Some(69)), ("running", None)] {
            let (_, verdict, _) = coverage(&[cov(status, code), t.clone(), b.clone()]);
            assert_eq!(verdict, "verified", "coverage {status} {code:?}");
        }
        // And a coverage report cannot make unverified code verified.
        let only = evaluate(&c, &[cov("passed", Some(0))]);
        assert_eq!(only["verdict"], "not_verified");
        fs::remove_dir_all(d).unwrap();
    }
}
