//! v1.4 workflow: setup, environment attach handshake, init discovery, shared
//! runner across two modules, selectors, and approval invalidation.
//! Uses a host-located persistent runner, so no Docker is required.
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

struct Sandbox {
    root: PathBuf,
}
impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("eng-v14-{}", uuid::Uuid::new_v4().simple()));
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
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let mailbox = self.root.join("ws/.eng-mailbox/phx");
        if mailbox.join("bin/engineering-runner.sh").exists() {
            let _ = Command::new("bash")
                .arg(mailbox.join("bin/engineering-runner.sh"))
                .arg("stop")
                .arg(&mailbox)
                .output();
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn setup_is_idempotent_and_preserves_user_files() {
    let s = Sandbox::new();
    let pi = s.root.join(".pi/agent");
    fs::create_dir_all(&pi).unwrap();
    fs::write(pi.join("AGENTS.md"), "# My rules\nkeep me\n").unwrap();
    s.ok(&s.root, &["setup"]);
    let cfg = s.root.join(".config/engineering-core");
    for f in [
        "scripts/engineering-runner.sh",
        "scripts/eng-attach.sh",
        "models.json",
        "routing.json",
        "install-manifest.json",
    ] {
        assert!(cfg.join(f).is_file(), "{f} missing");
    }
    assert!(pi.join("extensions/engineering-core.ts").is_file());
    let agents = fs::read_to_string(pi.join("AGENTS.md")).unwrap();
    assert!(
        agents.starts_with("# My rules\nkeep me\n"),
        "user text must be preserved byte-for-byte"
    );
    assert!(agents.contains("engineering-core:begin"));
    // Converges: second run changes nothing.
    let second = s.ok(&s.root, &["setup"]);
    // Only the action column counts; the dependency hints legitimately mention
    // `cargo install` when `eng` is not on PATH (as on CI).
    let actions: Vec<&str> = second
        .lines()
        .filter_map(|l| {
            l.strip_prefix("  ")
                .and_then(|l| l.split_whitespace().next())
        })
        .filter(|w| ["install", "append", "upgrade", "proposal", "current"].contains(w))
        .collect();
    assert_eq!(actions.len(), 7, "{second}");
    assert!(actions.iter().all(|a| *a == "current"), "{second}");
    assert_eq!(fs::read_to_string(pi.join("AGENTS.md")).unwrap(), agents);
    // A user-modified asset is never overwritten, even with --upgrade.
    fs::write(cfg.join("models.json"), "{\"mine\":true}").unwrap();
    let up = s.ok(&s.root, &["setup", "--upgrade"]);
    assert!(up.contains("proposal"), "{up}");
    assert_eq!(
        fs::read_to_string(cfg.join("models.json")).unwrap(),
        "{\"mine\":true}"
    );
    assert!(cfg.join("models.json.eng-new").is_file());
    // Dry run writes nothing.
    let fresh = Sandbox::new();
    fresh.ok(&fresh.root, &["setup", "--dry-run"]);
    assert!(!fresh.root.join(".config").exists());
}

#[test]
fn init_discovers_and_never_overwrites() {
    let s = Sandbox::new();
    let m = s.root.join("crate");
    fs::create_dir_all(m.join("src")).unwrap();
    fs::write(m.join("Cargo.toml"), "[package]\nname='x'\n").unwrap();
    s.ok(&m, &["init", "--no-agents"]);
    let cfg: Value =
        serde_json::from_slice(&fs::read(m.join(".pi/engineering.json")).unwrap()).unwrap();
    assert_eq!(cfg["tasks"]["build"][0][0], "cargo");
    assert!(cfg.get("environment").is_none());
    assert!(
        !s.eng(&m, &["init"]).status.success(),
        "existing configuration must not be overwritten"
    );
    // Ambiguous scripts without a TTY: refuse and list candidates.
    let a = s.root.join("aosp");
    fs::create_dir_all(&a).unwrap();
    fs::write(a.join("Android.bp"), "").unwrap();
    script(&a.join("one.sh"), "#!/bin/sh\n");
    script(&a.join("two.sh"), "#!/bin/sh\n");
    let o = s.eng(&a, &["init"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("two.sh"));
    let explain = s.ok(&m, &["config", "explain", "--format", "json"]);
    assert!(explain.contains("\"line\""), "{explain}");
}

fn wait_file(p: &Path, secs: u64) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !p.exists() {
        assert!(Instant::now() < end, "timeout waiting for {}", p.display());
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn shared_environment_serves_two_modules() {
    let s = Sandbox::new();
    let ws = s.root.join("ws");
    let (ma, mb) = (ws.join("mod-a"), ws.join("mod-b"));
    for m in [&ma, &mb] {
        fs::create_dir_all(m).unwrap();
        script(
            &m.join("build.sh"),
            "#!/bin/sh\npwd\necho \"mark=$SDK_MARK\"\n",
        );
    }
    // Host side: prepare the handshake (no Docker; runtime path equals host path).
    let ws_s = ws.to_str().unwrap();
    s.ok(
        &ws,
        &[
            "env",
            "attach",
            "phx",
            "--no-docker",
            "--host-root",
            ws_s,
            "--runtime-root",
            ws_s,
            "--no-wait",
        ],
    );
    let mailbox = ws.join(".eng-mailbox/phx");
    assert!(mailbox.join("challenge").is_file());
    // Before the handshake the profile is not published.
    assert!(!s.eng(&ws, &["env", "show", "phx"]).status.success());
    // "Initialized SDK shell": an exported variable must reach the tasks.
    let o = Command::new("bash")
        .arg(mailbox.join("bin/eng-attach.sh"))
        .arg(&mailbox)
        .env("SDK_MARK", "initialized-once")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    s.ok(&ws, &["env", "attach", "phx", "--verify"]);
    let st: Value =
        serde_json::from_str(&s.ok(&ws, &["env", "status", "phx", "--format", "json"])).unwrap();
    assert_eq!(
        (st["schema_version"].as_i64(), st["data"]["state"].as_str()),
        (Some(1), Some("ready")),
        "{st}"
    );

    // Both modules discover the single registered environment automatically.
    for m in [&ma, &mb] {
        s.ok(m, &["init", "--build-script", "build.sh", "--no-agents"]);
        let cfg: Value =
            serde_json::from_slice(&fs::read(m.join(".pi/engineering.json")).unwrap()).unwrap();
        assert_eq!(cfg["environment"], "phx");
        assert!(
            !s.eng(m, &["run", "build"]).status.success(),
            "untrusted plan must not run"
        );
        s.ok(m, &["trust"]);
    }
    for m in [&ma, &mb] {
        let out = s.ok(m, &["run", "build", "--tail", "20"]);
        assert!(
            out.contains(&format!("{}\n", m.display())),
            "runs in mapped workdir: {out}"
        );
        assert!(
            out.contains("mark=initialized-once"),
            "inherits SDK exports: {out}"
        );
    }
    // Contexts share one resource ID.
    let ca: Value = serde_json::from_str(&s.ok(&ma, &["context"])).unwrap();
    let cb: Value = serde_json::from_str(&s.ok(&mb, &["context"])).unwrap();
    assert_eq!(ca["resource_id"], cb["resource_id"]);
    assert_eq!(ca["environment_status"]["state"], "ready");

    // Selectors are scoped to the current project.
    let latest_a: Value =
        serde_json::from_str(s.ok(&ma, &["status", "latest"]).lines().next().unwrap()).unwrap();
    assert_eq!(latest_a["project"], Value::String(ma.display().to_string()));
    let id = latest_a["id"].as_str().unwrap();
    let by_prefix: Value =
        serde_json::from_str(s.ok(&ma, &["status", &id[..10]]).lines().next().unwrap()).unwrap();
    assert_eq!(by_prefix["id"], latest_a["id"]);
    assert!(
        !s.eng(&ma, &["status", "abc"]).status.success(),
        "short prefix rejected"
    );
    let list: Value = serde_json::from_str(&s.ok(&ma, &["list"])).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    let all: Value = serde_json::from_str(&s.ok(&ma, &["list", "--all"])).unwrap();
    assert_eq!(all.as_array().unwrap().len(), 2);

    // A long task in module A blocks module B: same environment resource.
    let cfg_a = ma.join(".pi/engineering.json");
    let mut cfg: Value = serde_json::from_slice(&fs::read(&cfg_a).unwrap()).unwrap();
    cfg["tasks"]["slow"] = serde_json::json!([["sleep", "3"]]);
    cfg["tasks"]["exit124"] = serde_json::json!([["bash", "-c", "echo partial; exit 124"]]);
    cfg["tasks"]["stream"] = serde_json::json!([[
        "bash",
        "-c",
        "for i in 1 2 3; do echo line$i; sleep 0.4; done"
    ]]);
    fs::write(&cfg_a, serde_json::to_vec(&cfg).unwrap()).unwrap();
    assert!(
        !s.eng(&ma, &["run", "build"]).status.success(),
        "config change invalidates approval"
    );
    s.ok(&ma, &["trust"]);
    let started: Value = serde_json::from_str(&s.ok(&ma, &["start", "slow"])).unwrap();
    let run_dir = s
        .root
        .join(".local/state/engineering-core/native-runs")
        .join(started["id"].as_str().unwrap());
    let end = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(run_dir.join("state.json"))
        .unwrap_or_default()
        .contains("\"running\"")
    {
        assert!(Instant::now() < end, "slow task never started");
        thread::sleep(Duration::from_millis(50));
    }
    let busy = s.eng(&mb, &["run", "build"]);
    assert!(!busy.status.success());
    assert!(
        String::from_utf8_lossy(&busy.stderr).contains("busy"),
        "{}",
        String::from_utf8_lossy(&busy.stderr)
    );
    let t0 = Instant::now();
    let waited = s.eng(&ma, &["wait", "latest", "--timeout", "30"]);
    let w: Value = serde_json::from_str(
        String::from_utf8_lossy(&waited.stdout)
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        w["task"], "slow",
        "latest must resolve to the newest run, even within the same second"
    );
    assert_eq!(w["status"], "passed");
    assert!(
        t0.elapsed() >= Duration::from_millis(500),
        "wait returned before the slow task finished"
    );
    assert!(waited.status.success());

    // Protocol v2: a program that really exits 124 is a failure with exit code 124,
    // not a "timeout" (the protocol-v1 ambiguity).
    let o = s.eng(&ma, &["run", "exit124"]);
    assert_eq!(o.status.code(), Some(124));
    let r: Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).unwrap();
    assert_eq!(
        (
            r["status"].as_str(),
            r["exit_code"].as_i64(),
            r["termination_reason"].as_str()
        ),
        (Some("failed"), Some(124), Some("exited")),
        "{r}"
    );
    let req = fs::read_to_string(
        mailbox
            .join(r["id"].as_str().unwrap())
            .join("manifest.json"),
    )
    .unwrap();
    assert!(req.contains("\"protocol\": 2"), "v2 negotiated: {req}");

    // start --follow streams the log while the task runs, then reports the outcome.
    let t0 = Instant::now();
    let o = s.eng(&ma, &["start", "stream", "--follow"]);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(
        o.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(text.contains("line1\nline2\nline3\n"), "{text}");
    assert!(
        t0.elapsed() >= Duration::from_millis(800),
        "follow returned before the task ended"
    );
    let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(
        (last["task"].as_str(), last["status"].as_str()),
        (Some("stream"), Some("passed"))
    );
    // log --follow on a finished run prints the tail and returns its exit status.
    let o = s.eng(&ma, &["log", "latest", "--follow", "--tail", "2"]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("line2\nline3\n"));

    // A runner restarted outside `eng env attach` (new generation) is refused.
    let state = s
        .root
        .join(".local/state/engineering-core/environments/phx.json");
    let saved = fs::read(&state).unwrap();
    let mut st: Value = serde_json::from_slice(&saved).unwrap();
    st["generation"] = serde_json::json!("1-1");
    fs::write(&state, serde_json::to_vec(&st).unwrap()).unwrap();
    let o = s.eng(&ma, &["run", "build"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("restarted outside"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    fs::write(&state, saved).unwrap();
    s.ok(&ma, &["run", "build"]);

    // Changing the shared profile invalidates every module's approval.
    let prof = s
        .root
        .join(".config/engineering-core/environments/phx.json");
    let mut p: Value = serde_json::from_slice(&fs::read(&prof).unwrap()).unwrap();
    p["resource_id"] = serde_json::json!("phx-aosp-build");
    fs::write(&prof, serde_json::to_vec(&p).unwrap()).unwrap();
    let denied = s.eng(&mb, &["plan", "build"]);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("not trusted"));

    // Stop affects only the runner.
    s.ok(&ws, &["env", "stop", "phx"]);
    let end = Instant::now() + Duration::from_secs(10);
    while mailbox.join("ready").exists() {
        assert!(Instant::now() < end, "runner did not stop");
        thread::sleep(Duration::from_millis(100));
    }
    wait_file(&mailbox.join("runner.log"), 1);
}
