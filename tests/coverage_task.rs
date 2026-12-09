//! Build, test and coverage as the standard trio: coverage runs after the tests, is reported
//! next to the verdict and never changes it.
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

fn eng(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_eng"))
        .env("HOME", home)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap()
}
fn code(home: &Path, cwd: &Path, args: &[&str]) -> Option<i32> {
    eng(home, cwd, args).status.code()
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
fn coverage_runs_after_tests_and_is_reported_next_to_the_verdict() {
    let root: PathBuf =
        std::env::temp_dir().join(format!("eng-cov-{}", uuid::Uuid::new_v4().simple()));
    let m = root.join("mod");
    fs::create_dir_all(m.join(".pi")).unwrap();
    // `.pi/` is outside the fingerprint, so a flag file there changes the outcome only.
    fs::write(
        m.join(".pi/engineering.json"),
        r#"{"tasks":{
            "build":[["sh","-c","mkdir -p build && cp src.c build/bin"]],
            "test":[["sh","-c","grep -q ok build/bin"]],
            "coverage":[["sh","-c","test ! -e .pi/no-cov && echo coverage report generated"]]},
          "requires":{"test":["build"],"coverage":["test"]}}"#,
    )
    .unwrap();
    fs::write(m.join("src.c"), "ok\n").unwrap();
    git(&m, &["init", "-q"]);
    git(&m, &["add", "-A"]);
    git(&m, &["commit", "-qm", "init"]);
    assert_eq!(code(&root, &m, &["trust"]), Some(0));
    let evidence = || -> Value {
        let o = eng(&root, &m, &["evidence", "--format", "json"]);
        serde_json::from_slice::<Value>(&o.stdout).unwrap()["data"].clone()
    };
    let state = |e: &Value, t: &str| e["tasks"][t]["state"].as_str().unwrap().to_owned();

    // Coverage before any test: it ran, but it does not count.
    assert_eq!(code(&root, &m, &["run", "coverage"]), Some(0));
    let e = evidence();
    assert_eq!(state(&e, "coverage"), "unmet");
    assert_eq!(e["tasks"]["coverage"]["unmet"], serde_json::json!(["test"]));
    assert_eq!(e["tasks"]["coverage"]["report_only"], true);
    assert_eq!(e["verdict"], "not_verified");

    // Build, test: verified. The coverage run from before still does not count (it came first).
    assert_eq!(code(&root, &m, &["run", "build"]), Some(0));
    assert_eq!(code(&root, &m, &["run", "test"]), Some(0));
    let e = evidence();
    assert_eq!(
        (e["verdict"].as_str(), state(&e, "coverage").as_str()),
        (Some("verified"), "unmet")
    );

    // Coverage after the tests, on the same code: verified, and the verdict is unchanged.
    assert_eq!(
        code(&root, &m, &["run", "coverage", "--tail", "5"]),
        Some(0)
    );
    let e = evidence();
    assert_eq!(
        (e["verdict"].as_str(), state(&e, "coverage").as_str()),
        (Some("verified"), "verified")
    );

    // A failing coverage run is shown as failed but does not take the verdict away.
    fs::write(m.join(".pi/no-cov"), "").unwrap();
    assert_eq!(code(&root, &m, &["run", "coverage"]), Some(1));
    let e = evidence();
    assert_eq!(
        (e["verdict"].as_str(), state(&e, "coverage").as_str()),
        (Some("verified"), "failed")
    );

    // After an edit everything is stale, coverage included, until build and test ran again.
    fs::remove_file(m.join(".pi/no-cov")).unwrap();
    fs::write(m.join("src.c"), "ok again\n").unwrap();
    let e = evidence();
    assert_eq!(
        (e["verdict"].as_str(), state(&e, "coverage").as_str()),
        (Some("not_verified"), "stale")
    );
    assert_eq!(code(&root, &m, &["run", "coverage"]), Some(0));
    assert_eq!(
        state(&evidence(), "coverage"),
        "unmet",
        "tests of the new code have not run yet"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn init_writes_the_build_test_coverage_chain() {
    let root: PathBuf =
        std::env::temp_dir().join(format!("eng-covi-{}", uuid::Uuid::new_v4().simple()));
    let m = root.join("mod");
    fs::create_dir_all(&m).unwrap();
    fs::write(m.join("cov.sh"), "#!/bin/sh\necho report\n").unwrap();
    let init = |dir: &Path, extra: &[&str]| -> Output {
        let mut a = vec!["init", "--yes", "--no-agents"];
        a.extend(extra);
        eng(&root, dir, &a)
    };
    let cfg = |dir: &Path| -> Value {
        serde_json::from_slice(&fs::read(dir.join(".pi/engineering.json")).unwrap()).unwrap()
    };

    let o = init(
        &m,
        &[
            "--build-cmd",
            "make",
            "--test-cmd",
            "make check",
            "--coverage-script",
            "cov.sh",
        ],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let c = cfg(&m);
    assert_eq!(
        c["requires"],
        serde_json::json!({"test": ["build"], "coverage": ["test"]})
    );
    // cov.sh is not executable, so it is run with bash.
    assert_eq!(
        c["tasks"]["coverage"][0],
        serde_json::json!(["bash", "cov.sh"])
    );
    assert!(String::from_utf8_lossy(&o.stdout).contains("never changes it"));

    // A coverage command works the same way; without a test task there is nothing to require.
    let m2 = root.join("mod2");
    fs::create_dir_all(&m2).unwrap();
    let o = init(
        &m2,
        &["--build-cmd", "make", "--coverage-cmd", "make coverage"],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let c = cfg(&m2);
    assert_eq!(
        c["tasks"]["coverage"],
        serde_json::json!([["make", "coverage"]])
    );
    assert!(c.get("requires").is_none(), "{c}");

    // The two forms exclude each other.
    let m3 = root.join("mod3");
    fs::create_dir_all(&m3).unwrap();
    let o = init(
        &m3,
        &[
            "--build-cmd",
            "make",
            "--coverage-cmd",
            "x",
            "--coverage-script",
            "cov.sh",
        ],
    );
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("mutually exclusive"));
    let _ = fs::remove_dir_all(root);
}
