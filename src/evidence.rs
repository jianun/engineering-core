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

/// Classify the newest run of each configured task against the current fingerprint.
pub fn evaluate(c: &Project, runs: &[Value]) -> Value {
    let now = fingerprint(c);
    let mut tasks = serde_json::Map::new();
    for name in c.data.task_names() {
        // Prefer the newest run on exactly the current code (e.g. after reverting an
        // edit); otherwise the newest run of the task, which is then stale.
        let of_task = || runs.iter().filter(|r| r["task"] == name.as_str());
        let latest = of_task()
            .find(|r| now.is_some() && r["source_fingerprint"].as_str() == now.as_deref())
            .or_else(|| of_task().next());
        let row = match latest {
            None => json!({"state": "not_run"}),
            Some(r) => {
                let status = r["status"].as_str().unwrap_or("");
                let current = now.is_some() && r["source_fingerprint"].as_str() == now.as_deref();
                let state = match status {
                    "queued" | "running" | "cancelling" if current => "running",
                    "queued" | "running" | "cancelling" => "running_stale",
                    _ if !current => "stale",
                    "passed" => "verified",
                    "failed" | "timeout" | "cancelled" => "failed",
                    _ => "blocked",
                };
                json!({"state": state, "run_id": r["id"], "status": status, "exit_code": r["exit_code"],
                       "termination_reason": r["termination_reason"]})
            }
        };
        tasks.insert(name, row);
    }
    let states: Vec<&str> = tasks.values().filter_map(|t| t["state"].as_str()).collect();
    let build = tasks
        .get("build")
        .and_then(|b| b["state"].as_str())
        .unwrap_or("not_configured");
    // Overall verdict for the current code, worst first.
    let verdict = if now.is_none() {
        "unknown"
    } else if states.contains(&"blocked") {
        "blocked"
    } else if states.contains(&"failed") {
        "failed"
    } else if states.iter().any(|s| s.starts_with("running")) {
        "running"
    } else if build == "verified" && states.iter().all(|s| *s == "verified" || *s == "not_run") {
        "verified"
    } else {
        "not_verified"
    };
    json!({
        "fingerprint": now,
        "verdict": verdict,
        "tasks": tasks,
        "note": if now.is_none() { "not a Git repository: results cannot be tied to the current code" }
                else { "a result counts only if the run started on exactly the current code (tracked changes and untracked files, excluding the build root)" },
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
        assert_eq!(e["verdict"], "verified");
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
}
