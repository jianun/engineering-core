use std::{fs, process::Command};
#[test]
fn native_host_run() {
    let root = std::env::temp_dir().join(format!("eng-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join(".pi")).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    fs::write(
        root.join(".pi/engineering.json"),
        r#"{"tasks":{"build":[["echo","native"]]}}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_eng"))
            .env("HOME", &root)
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(run(&["trust"]).status.success());
    assert!(run(&["run", "build"]).status.success());
    assert!(run(&["list"]).status.success());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn spawn_failure_is_terminal() {
    let root = std::env::temp_dir().join(format!("eng-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join(".pi")).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    fs::write(
        root.join(".pi/engineering.json"),
        r#"{"tasks":{"build":[["/nonexistent-eng-test-command"]]}}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_eng"))
            .env("HOME", &root)
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(run(&["trust"]).status.success());
    assert!(!run(&["run", "build"]).status.success());
    let rows: serde_json::Value = serde_json::from_slice(&run(&["list"]).stdout).unwrap();
    assert_eq!(rows[0]["status"], "failed");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn background_cancel() {
    let root = std::env::temp_dir().join(format!("eng-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join(".pi")).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    fs::write(
        root.join(".pi/engineering.json"),
        r#"{"tasks":{"build":[["sleep","60"]]}}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_eng"))
            .env("HOME", &root)
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(run(&["trust"]).status.success());
    let started = run(&["start", "build"]);
    assert!(started.status.success());
    let state: serde_json::Value = serde_json::from_slice(&started.stdout).unwrap();
    let id = state["id"].as_str().unwrap();
    assert!(run(&["cancel", id]).status.success());
    let waited = run(&["wait", id, "--timeout", "15"]);
    let state: serde_json::Value = serde_json::from_slice(&waited.stdout).unwrap();
    assert_eq!(state["status"], "cancelled");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn routing_policy_fails_closed() {
    let p = std::env::temp_dir().join(format!("eng-policy-{}.json", uuid::Uuid::new_v4()));
    fs::write(&p,r#"{"allowed_providers":["copilot"],"models":{"deep":{"provider":"copilot","model":"example-id","thinking":"high","enabled":true}}}"#).unwrap();
    let run = |risk: &str| {
        Command::new(env!("CARGO_BIN_EXE_eng"))
            .arg("route")
            .arg(&p)
            .args(["review", risk])
            .output()
            .unwrap()
    };
    let o = run("high");
    assert!(o.status.success());
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["tier"], "deep");
    assert!(!run("unknown").status.success());
    fs::remove_file(p).unwrap();
}

#[test]
fn validation_reports_source_lines() {
    let root = std::env::temp_dir().join(format!("eng-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join(".pi")).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    fs::write(root.join(".pi/engineering.json"), "{\n\"runtime\":{\"type\":\"runner\",\n\"shared_dir\":\"~/mailbox\",\n\"workdir\":\"~/project\"}}\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_eng"))
        .current_dir(&root)
        .args(["validate", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(v["valid"], false);
    assert_eq!(v["diagnostics"][0]["line"], 3);
    assert_eq!(v["diagnostics"][1]["line"], 4);
    fs::remove_dir_all(root).unwrap();
}
