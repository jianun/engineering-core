//! Milestone 1: script contents in the approval digest, `eng migrate`, `eng history clean`.
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Sandbox {
    root: PathBuf,
}
impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("eng-m1-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&root).unwrap();
        Self {
            root: root.canonicalize().unwrap(),
        }
    }
    fn eng(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_eng"))
            .env("HOME", &self.root)
            .env_remove("PI_CODING_AGENT_DIR")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, cwd: &Path, args: &[&str]) -> String {
        let o = self.eng(cwd, args);
        assert!(
            o.status.success(),
            "eng {args:?} failed:\n{}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }
    fn err(&self, cwd: &Path, args: &[&str]) -> String {
        let o = self.eng(cwd, args);
        assert!(!o.status.success(), "eng {args:?} unexpectedly succeeded");
        String::from_utf8_lossy(&o.stderr).into_owned()
    }
    fn module(&self, rel: &str, config: &str) -> PathBuf {
        let m = self.root.join(rel);
        fs::create_dir_all(m.join(".pi")).unwrap();
        fs::write(m.join(".pi/engineering.json"), config).unwrap();
        m
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn script(p: &Path, body: &str) {
    fs::write(p, body).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn editing_a_build_script_invalidates_trust() {
    let s = Sandbox::new();
    let m = s.module("proj", r#"{"tasks":{"build":[["./build.sh"]]}}"#);
    script(&m.join("build.sh"), "#!/bin/sh\necho v1\n");
    s.ok(&m, &["trust"]);
    assert!(s.ok(&m, &["run", "build", "--tail", "5"]).contains("v1"));
    let preview: Value = serde_json::from_str(&s.ok(&m, &["preview", "build"])).unwrap();
    assert_eq!(
        preview["trust_inputs"][0]["path"],
        Value::String(m.join("build.sh").display().to_string())
    );
    // Same configuration bytes, different script: approval no longer holds.
    script(&m.join("build.sh"), "#!/bin/sh\necho v2\n");
    assert!(s.err(&m, &["run", "build"]).contains("not trusted"));
    s.ok(&m, &["trust"]);
    assert!(s.ok(&m, &["run", "build", "--tail", "5"]).contains("v2"));
}

#[test]
fn migrate_converts_runtime_config_to_environment() {
    let s = Sandbox::new();
    let ws = s.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let ws_s = ws.display().to_string();
    s.ok(
        &ws,
        &[
            "env",
            "register",
            "phx",
            "--host-root",
            &ws_s,
            "--runtime-root",
            &ws_s,
        ],
    );
    let legacy = format!(
        r#"{{"name":"m","runtime":{{"type":"runner","shared_dir":"{ws_s}/.eng-mailbox/phx","workdir":"{ws_s}/m"}},"tasks":{{"build":[["./b.sh","-j8"]]}},"timeout_seconds":1800}}"#
    );
    let m = s.module("ws/m", &legacy);
    let cfg = m.join(".pi/engineering.json");
    s.ok(&m, &["trust"]);
    // Preview only.
    let out = s.ok(&m, &["migrate", "--dry-run"]);
    assert!(out.contains("commands keep running in"), "{out}");
    assert_eq!(fs::read_to_string(&cfg).unwrap(), legacy);
    // No TTY and no --yes: refuse.
    assert!(s.err(&m, &["migrate"]).contains("--yes"));
    s.ok(&m, &["migrate", "--yes"]);
    let new: Value = serde_json::from_slice(&fs::read(&cfg).unwrap()).unwrap();
    assert_eq!(new["environment"], "phx");
    assert!(new.get("runtime").is_none() && new.get("execution").is_none());
    assert_eq!(new["tasks"]["build"][0][1], "-j8");
    assert_eq!(new["timeout_seconds"], 1800);
    assert_eq!(new["name"], "m");
    let backups: Vec<_> = fs::read_dir(m.join(".pi"))
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("engineering.json.bak-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), legacy);
    // Approval was for the old file.
    assert!(s.err(&m, &["plan", "build"]).contains("not trusted"));
    let ctx: Value = serde_json::from_str(&s.ok(&m, &["context"])).unwrap();
    assert_eq!(ctx["environment"], "phx");
    // Idempotent.
    assert!(s
        .ok(&m, &["migrate", "--yes"])
        .contains("nothing to migrate"));

    // A different working directory needs explicit acceptance.
    let other = s.module("ws/o", &format!(r#"{{"runtime":{{"type":"runner","shared_dir":"{ws_s}/x","workdir":"/elsewhere"}},"tasks":{{"build":[["make"]]}}}}"#));
    assert!(s
        .err(&other, &["migrate", "--yes"])
        .contains("--accept-workdir-change"));
    let out = s.ok(&other, &["migrate", "--yes", "--accept-workdir-change"]);
    assert!(out.contains("WORKING DIRECTORY CHANGES"), "{out}");
    // Host projects have nothing to migrate.
    let host = s.module("ws/h", r#"{"tasks":{"build":[["make"]]}}"#);
    assert!(s.ok(&host, &["migrate"]).contains("nothing to migrate"));
}

#[test]
fn history_clean_keeps_newest_and_unresolved_runs() {
    let s = Sandbox::new();
    let m = s.module("proj", r#"{"tasks":{"build":[["echo","hi"]]}}"#);
    s.ok(&m, &["trust"]);
    for _ in 0..5 {
        s.ok(&m, &["run", "build"]);
    }
    let runs = s.root.join(".local/state/engineering-core/native-runs");
    let ids: Vec<String> = serde_json::from_str::<Value>(&s.ok(&m, &["list"]))
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 5);
    // The oldest run is unresolved: it must survive any cleanup.
    let oldest = runs.join(&ids[4]).join("state.json");
    let mut st: Value = serde_json::from_slice(&fs::read(&oldest).unwrap()).unwrap();
    st["status"] = serde_json::json!("uncertain");
    fs::write(&oldest, serde_json::to_vec(&st).unwrap()).unwrap();

    assert!(s
        .ok(&m, &["history", "clean", "--keep", "2", "--dry-run"])
        .contains("2 finished run(s) to remove"));
    assert_eq!(
        fs::read_dir(&runs).unwrap().count(),
        5,
        "dry run removes nothing"
    );
    assert!(s
        .err(&m, &["history", "clean", "--keep", "2"])
        .contains("--yes"));
    s.ok(&m, &["history", "clean", "--keep", "2", "--yes"]);
    let mut left: Vec<String> = fs::read_dir(&runs)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    let mut expect = vec![ids[0].clone(), ids[1].clone(), ids[4].clone()];
    expect.sort();
    assert_eq!(left, expect, "newest two plus the unresolved run remain");
}
