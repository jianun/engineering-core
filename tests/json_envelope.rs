//! Versioned JSON envelope for `--format json`; legacy output without it is unchanged.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn eng(home: &Path, cwd: &Path, args: &[&str]) -> (i32, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_eng"))
        .env("HOME", home)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into_owned(),
    )
}
fn envelope(out: &str) -> Value {
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one JSON object on stdout: {out}");
    let v: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(v["schema_version"], 1, "{v}");
    assert!(v["diagnostics"].is_array(), "{v}");
    v
}

#[test]
fn format_json_uses_the_envelope_everywhere() {
    let home = std::env::temp_dir().join(format!("eng-env-{}", uuid::Uuid::new_v4().simple()));
    let m = home.join("p");
    fs::create_dir_all(m.join(".pi")).unwrap();
    fs::write(
        m.join(".pi/engineering.json"),
        r#"{"tasks":{"build":[["sh","-c","echo one; echo two"]],"slow":[["sleep","2"]]}}"#,
    )
    .unwrap();

    // Errors: ok=false, stable code, exit status unchanged (2).
    let (code, out) = eng(&home, &m, &["plan", "build", "--format", "json"]);
    let v = envelope(&out);
    assert_eq!(
        (
            code,
            v["ok"].as_bool(),
            v["diagnostics"][0]["code"].as_str()
        ),
        (2, Some(false), Some("E_UNTRUSTED")),
        "{v}"
    );
    let (_, out) = eng(&home, &m, &["status", "latest", "--format", "json"]);
    assert_eq!(envelope(&out)["diagnostics"][0]["code"], "E_UNKNOWN_ID");

    let (code, out) = eng(&home, &m, &["trust", "--format", "json"]);
    assert_eq!(
        (code, envelope(&out)["data"]["trusted"].as_bool()),
        (0, Some(true))
    );
    let (code, out) = eng(&home, &m, &["validate", "--format", "json"]);
    let v = envelope(&out);
    assert_eq!(
        (code, v["ok"].as_bool(), v["data"]["valid"].as_bool()),
        (0, Some(true), Some(true))
    );

    // Run results: the log tail is data, not extra stdout lines.
    let (code, out) = eng(
        &home,
        &m,
        &["run", "build", "--tail", "5", "--format", "json"],
    );
    let v = envelope(&out);
    assert_eq!((code, v["data"]["status"].as_str()), (0, Some("passed")));
    assert_eq!(
        v["data"]["log_tail"].as_array().unwrap().last().unwrap(),
        "two"
    );
    for args in [
        &["list", "--format", "json"][..],
        &["evidence", "--format", "json"],
        &["context", "--format", "json"],
        &["preview", "build", "--format", "json"],
    ] {
        let (code, out) = eng(&home, &m, args);
        assert_eq!(
            (code, envelope(&out)["ok"].as_bool()),
            (0, Some(true)),
            "{args:?}"
        );
    }
    // A client wait deadline is pending, not failure: exit 3 and data.pending.
    let (_, out) = eng(&home, &m, &["start", "slow"]);
    let id = serde_json::from_str::<Value>(out.lines().next().unwrap()).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (code, out) = eng(
        &home,
        &m,
        &["wait", &id, "--timeout", "0", "--format", "json"],
    );
    let v = envelope(&out);
    assert_eq!(
        (code, v["data"]["pending"].as_bool()),
        (3, Some(true)),
        "{v}"
    );
    eng(&home, &m, &["wait", &id, "--timeout", "30"]);

    // Ambiguous prefixes are reported as such.
    let (_, out) = eng(&home, &m, &["status", "0000000000", "--format", "json"]);
    assert_eq!(envelope(&out)["diagnostics"][0]["code"], "E_UNKNOWN_ID");

    // Without --format json, piped output keeps the legacy shape (bare record + log lines).
    let (_, out) = eng(&home, &m, &["status", "latest", "--tail", "2"]);
    let first: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert!(first.get("schema_version").is_none() && first["id"].is_string());
    assert!(out.lines().count() > 1);
    let _ = fs::remove_dir_all(home);
}
