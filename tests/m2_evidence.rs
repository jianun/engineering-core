//! Milestone 2: verification evidence follows the current code.
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn eng(home: &Path, cwd: &Path, args: &[&str]) -> (bool, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_eng"))
        .env("HOME", home)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    (
        o.status.success(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
    )
}
fn evidence(home: &Path, m: &Path) -> Value {
    let (ok, out) = eng(home, m, &["evidence", "--format", "json"]);
    assert!(ok, "{out}");
    // `--format json` returns the versioned envelope; the evidence is its data.
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (v["schema_version"].as_i64(), v["ok"].as_bool()),
        (Some(1), Some(true))
    );
    v["data"].clone()
}
fn git(m: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .arg("-C")
        .arg(m)
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn results_cover_only_the_code_they_ran_on() {
    let root: PathBuf =
        std::env::temp_dir().join(format!("eng-m2-{}", uuid::Uuid::new_v4().simple()));
    let m = root.join("mod");
    fs::create_dir_all(m.join(".pi")).unwrap();
    fs::write(m.join(".pi/engineering.json"), r#"{"tasks":{"build":[["sh","-c","mkdir -p build && echo obj > build/a.o"]],"test":[["sh","-c","grep -q ok src.c"]]}}"#).unwrap();
    fs::write(m.join("src.c"), "ok\n").unwrap();
    git(&m, &["init", "-q"]);
    git(&m, &["add", "-A"]);
    git(&m, &["commit", "-qm", "init"]);
    assert!(eng(&root, &m, &["trust"]).0);

    let e = evidence(&root, &m);
    assert_eq!(
        (e["verdict"].as_str(), e["tasks"]["build"]["state"].as_str()),
        (Some("not_verified"), Some("not_run"))
    );

    assert!(eng(&root, &m, &["run", "build"]).0);
    let e = evidence(&root, &m);
    assert_eq!(
        e["tasks"]["build"]["state"], "verified",
        "build output in build/ does not change the fingerprint: {e}"
    );
    assert_eq!(e["tasks"]["test"]["state"], "not_run");
    assert_eq!(
        e["verdict"], "not_verified",
        "a configured test that never ran is not verified"
    );

    // Editing the code makes the earlier result stale.
    fs::write(m.join("src.c"), "bad\n").unwrap();
    let e = evidence(&root, &m);
    assert_eq!(
        (e["verdict"].as_str(), e["tasks"]["build"]["state"].as_str()),
        (Some("not_verified"), Some("stale"))
    );

    // A failure on the current code is reported as failed, not stale.
    assert!(eng(&root, &m, &["run", "build"]).0);
    assert!(!eng(&root, &m, &["run", "test"]).0);
    let e = evidence(&root, &m);
    assert_eq!(
        (
            e["tasks"]["build"]["state"].as_str(),
            e["tasks"]["test"]["state"].as_str(),
            e["verdict"].as_str()
        ),
        (Some("verified"), Some("failed"), Some("failed"))
    );

    // Reverting to the verified content matches the earlier fingerprint again.
    fs::write(m.join("src.c"), "ok\n").unwrap();
    assert!(eng(&root, &m, &["run", "test"]).0);
    assert_eq!(evidence(&root, &m)["verdict"], "verified");
    let _ = fs::remove_dir_all(root);
}

fn exit_code(home: &Path, cwd: &Path, args: &[&str]) -> Option<i32> {
    Command::new(env!("CARGO_BIN_EXE_eng"))
        .env("HOME", home)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap()
        .status
        .code()
}

#[test]
fn test_counts_only_after_a_build_of_the_same_code_and_exit_69_is_blocked() {
    let root: PathBuf =
        std::env::temp_dir().join(format!("eng-m2r-{}", uuid::Uuid::new_v4().simple()));
    let m = root.join("mod");
    fs::create_dir_all(m.join(".pi")).unwrap();
    fs::write(
        m.join(".pi/engineering.json"),
        r#"{"tasks":{
            "build":[["sh","-c","mkdir -p build && cp src.c build/bin"]],
            "test":[["sh","-c","grep -q ok build/bin"]],
            "probe":[["sh","-c","exit 69"]]},
          "requires":{"test":["build"]}}"#,
    )
    .unwrap();
    fs::write(m.join("src.c"), "ok\n").unwrap();
    git(&m, &["init", "-q"]);
    git(&m, &["add", "-A"]);
    git(&m, &["commit", "-qm", "init"]);
    assert!(eng(&root, &m, &["trust"]).0);
    let state = |task: &str| -> (String, Value) {
        let e = evidence(&root, &m);
        (
            e["tasks"][task]["state"].as_str().unwrap().to_owned(),
            e["tasks"][task]["unmet"].clone(),
        )
    };

    // A test with no build behind it is not evidence, whatever it reports.
    assert_ne!(exit_code(&root, &m, &["run", "test"]), Some(0));
    assert_eq!(
        state("test"),
        ("unmet".to_owned(), serde_json::json!(["build"]))
    );
    // The build that came after the test run does not cover it either.
    assert_eq!(exit_code(&root, &m, &["run", "build"]), Some(0));
    assert_eq!(state("test").0, "unmet");
    assert_eq!(evidence(&root, &m)["verdict"], "not_verified");
    // Test after build, same code: verified.
    assert_eq!(exit_code(&root, &m, &["run", "test"]), Some(0));
    assert_eq!(state("test").0, "verified");
    assert_eq!(evidence(&root, &m)["verdict"], "verified");

    // The false-assurance case: the source changes and only the test is re-run. It
    // passes against the OLD build output, so it must not count.
    fs::write(m.join("src.c"), "ok again\n").unwrap();
    assert_eq!(exit_code(&root, &m, &["run", "test"]), Some(0));
    assert_eq!(state("test").0, "unmet");
    assert_eq!(state("build").0, "stale");
    assert_eq!(evidence(&root, &m)["verdict"], "not_verified");
    // Build then test on the new code: verified again.
    assert_eq!(exit_code(&root, &m, &["run", "build"]), Some(0));
    assert_eq!(exit_code(&root, &m, &["run", "test"]), Some(0));
    assert_eq!(evidence(&root, &m)["verdict"], "verified");

    // Exit code 69: a prerequisite is unavailable (e.g. the test device). Not a code failure.
    assert_eq!(exit_code(&root, &m, &["run", "probe"]), Some(69));
    let e = evidence(&root, &m);
    assert_eq!(
        (e["tasks"]["probe"]["state"].as_str(), e["verdict"].as_str()),
        (Some("blocked"), Some("blocked")),
        "{e}"
    );
    let _ = fs::remove_dir_all(root);
}
