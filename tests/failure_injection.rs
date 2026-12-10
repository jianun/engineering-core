//! Failure injection: processes die at the worst moments. Asserts that nothing is
//! reported as success, nothing runs twice, and unresolved work blocks reuse.
//! Linux only (uses the real runner scripts, setsid and flock).
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};

struct Sandbox {
    root: PathBuf,
    marker: String,
}
impl Sandbox {
    fn new() -> Self {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let root = std::env::temp_dir().join(format!("eng-fi-{id}"));
        fs::create_dir_all(&root).unwrap();
        Self {
            root: root.canonicalize().unwrap(),
            marker: format!("eng-fi-{id}"),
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
            "eng {args:?}:\n{}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }
    fn state(&self, id: &str) -> Value {
        let p = self
            .root
            .join(".local/state/engineering-core/native-runs")
            .join(id)
            .join("state.json");
        serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
    }
    fn status(&self, cwd: &Path, id: &str) -> Value {
        serde_json::from_str(self.ok(cwd, &["status", id]).lines().next().unwrap()).unwrap()
    }
    fn wait_until(&self, what: &str, secs: u64, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(secs);
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(100));
        }
    }
    /// A project whose `slow` task runs a uniquely marked sleep and `mark` creates a file.
    fn project(&self, rel: &str, extra: &str) -> PathBuf {
        let m = self.root.join(rel);
        fs::create_dir_all(m.join(".pi")).unwrap();
        let cfg = format!(
            r#"{{{extra}"tasks":{{"slow":[["bash","-c","sleep 60; true {mk}"]],"medium":[["bash","-c","sleep 24; true {mk}"]],"mark":[["touch","{m}/ran-{mk}"]]}}}}"#,
            mk = self.marker,
            m = m.display()
        );
        fs::write(m.join(".pi/engineering.json"), cfg).unwrap();
        m
    }
    /// Register `phx` over `ws` with a host runner started by the attach helper.
    fn attach(&self, ws: &Path) -> PathBuf {
        let w = ws.display().to_string();
        self.ok(
            ws,
            &[
                "env",
                "attach",
                "phx",
                "--no-docker",
                "--host-root",
                &w,
                "--runtime-root",
                &w,
                "--no-wait",
            ],
        );
        let mailbox = ws.join(".eng-mailbox/phx");
        let o = Command::new("bash")
            .arg(mailbox.join("bin/eng-attach.sh"))
            .arg(&mailbox)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        self.ok(ws, &["env", "attach", "phx", "--verify"]);
        mailbox
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        // Kill anything this test left running (marked sleeps, runners in this sandbox).
        let _ = Command::new("pkill")
            .args(["-9", "-f", &self.marker])
            .status();
        let _ = Command::new("pkill")
            .args(["-9", "-f", &self.root.display().to_string()])
            .status();
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn kill9(pid: i64) {
    assert!(Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap()
        .success());
}
fn alive(marker: &str) -> bool {
    Command::new("pgrep")
        .args(["-f", marker])
        .output()
        .unwrap()
        .status
        .success()
}
fn runner_pid(mailbox: &Path) -> i64 {
    fs::read_to_string(mailbox.join("ready"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn killed_worker_leaves_a_blocking_abandoned_run() {
    let s = Sandbox::new();
    let m = s.project("p", "");
    s.ok(&m, &["trust"]);
    let started: Value = serde_json::from_str(&s.ok(&m, &["start", "slow"])).unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    s.wait_until("child spawn", 10, || s.state(&id)["child"]["pid"].is_u64());
    let worker = s.state(&id)["pid"].as_i64().unwrap();
    kill9(worker);
    s.wait_until("abandoned", 10, || {
        s.status(&m, &id)["status"] == "abandoned"
    });
    assert!(
        alive(&s.marker),
        "the command survives its worker (own process group)"
    );
    // Never success, never silently reused.
    let o = s.eng(&m, &["run", "mark"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("Unresolved run"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        !m.join(format!("ran-{}", s.marker)).exists(),
        "blocked task did not run"
    );
    let o = s.eng(&m, &["recover", &id]);
    assert!(
        !o.status.success(),
        "recovery must refuse while a spawned child is unconfirmed"
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("manual investigation"));
}

#[test]
fn runner_killed_during_a_job_is_uncertain_and_blocks() {
    let s = Sandbox::new();
    let ws = s.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let m = s.project("ws/m", r#""environment":"phx","#);
    let mailbox = s.attach(&ws);
    s.ok(&m, &["trust"]);
    let started: Value = serde_json::from_str(&s.ok(&m, &["start", "slow"])).unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    s.wait_until("runner claim", 15, || {
        mailbox.join(&id).join("claimed").exists()
    });
    s.wait_until("job process", 10, || alive(&s.marker));
    let t0 = Instant::now();
    kill9(runner_pid(&mailbox));
    s.wait_until("terminal state", 40, || {
        s.status(&m, &id)["status"] != "running"
    });
    let st = s.status(&m, &id);
    assert_eq!(
        (st["status"].as_str(), st["termination_reason"].as_str()),
        (Some("uncertain"), Some("runner_lost")),
        "{st}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(30),
        "detected long before the 900 s task timeout"
    );
    assert!(st["exit_code"].is_null());
    let o = s.eng(&m, &["run", "mark"]);
    assert!(!o.status.success());
    assert!(!m.join(format!("ran-{}", s.marker)).exists());
}

#[test]
fn runner_lost_before_start_executes_nothing_and_reattach_recovers() {
    let s = Sandbox::new();
    let ws = s.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let m = s.project("ws/m", r#""environment":"phx","#);
    let mailbox = s.attach(&ws);
    s.ok(&m, &["trust"]);
    // "Container restart": the runner dies while idle; its heartbeat is still fresh.
    kill9(runner_pid(&mailbox));
    let o = s.eng(&m, &["run", "mark"]);
    assert!(!o.status.success());
    let r: Value =
        serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).unwrap();
    assert_eq!(
        (r["status"].as_str(), r["termination_reason"].as_str()),
        (Some("failed"), Some("runner_lost")),
        "{r}"
    );
    let marker = m.join(format!("ran-{}", s.marker));
    assert!(!marker.exists(), "withdrawn request never ran");
    assert!(mailbox
        .join(r["id"].as_str().unwrap())
        .join("withdrawn")
        .exists());
    // Now the heartbeat is stale: preflight refuses before dispatching anything.
    let o = s.eng(&m, &["run", "mark"]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("is gone") || err.contains("not running"),
        "{err}"
    );
    // Neither failure blocks the environment: re-attaching from the shell fixes it.
    s.attach(&ws);
    s.ok(&m, &["run", "mark"]);
    assert!(marker.exists());
}

/// Send a signal to a process by pid.
fn signal(sig: &str, pid: i64) {
    assert!(Command::new("kill")
        .args([sig, &pid.to_string()])
        .status()
        .unwrap()
        .success());
}

/// The incident from a real AOSP build: the runner's heartbeat went quiet for longer than the
/// old 15 s limit while the runner was alive (starved by a heavy build), and the host gave up
/// on a job that then finished successfully.
#[test]
fn a_starved_runner_is_not_declared_lost_and_the_run_completes() {
    let s = Sandbox::new();
    let ws = s.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let m = s.project("ws/m", r#""environment":"phx","#);
    let mailbox = s.attach(&ws);
    s.ok(&m, &["trust"]);
    let started: Value = serde_json::from_str(&s.ok(&m, &["start", "medium"])).unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    s.wait_until("runner claim", 15, || {
        mailbox.join(&id).join("claimed").exists()
    });
    s.wait_until("job process", 10, || alive(&s.marker));
    // Freeze the runner: its heartbeat stops, but it keeps holding its lock.
    let runner = runner_pid(&mailbox);
    signal("-STOP", runner);
    let t0 = Instant::now();
    let mut checked = false;
    while t0.elapsed() < Duration::from_secs(18) {
        thread::sleep(Duration::from_millis(500));
        if !checked && t0.elapsed() > Duration::from_secs(8) {
            // Frozen for longer than the quiet limit: the environment is busy, not stale, and
            // the preflight check agrees (Pi and `eng env status` told the engineer to re-attach).
            checked = true;
            let env: Value =
                serde_json::from_str(&s.ok(&ws, &["env", "status", "phx", "--format", "json"]))
                    .unwrap();
            assert_eq!(
                (
                    env["data"]["state"].as_str(),
                    env["data"]["runner"]["lock"].as_str()
                ),
                (Some("busy"), Some("held")),
                "{env}"
            );
            s.ok(&m, &["doctor"]);
        }
        let st = s.status(&m, &id);
        assert_eq!(
            st["status"],
            "running",
            "declared lost after {:?}: {st}",
            t0.elapsed()
        );
    }
    signal("-CONT", runner);
    s.wait_until("the run to finish", 40, || {
        s.status(&m, &id)["status"] != "running"
    });
    let st = s.status(&m, &id);
    assert_eq!(
        (st["status"].as_str(), st["exit_code"].as_i64()),
        (Some("passed"), Some(0)),
        "{st}"
    );
    let log = fs::read_to_string(st["log"].as_str().unwrap()).unwrap();
    assert!(
        log.contains("heartbeat is quiet") && log.contains("runner is alive"),
        "{log}"
    );
    s.ok(&m, &["run", "mark"]);
}

/// A run `eng` gave up on (uncertain / runner_lost) whose job did finish: craft the record and
/// the runner's mailbox folder the way a real incident leaves them.
struct Incident {
    id: String,
    job: PathBuf,
    module: PathBuf,
}
impl Sandbox {
    fn incident(&self, n: u32, generation: &str, report: &str) -> Incident {
        let ws = self.root.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let w = ws.display().to_string();
        if !ws.join(".eng-mailbox/phx").exists() {
            self.ok(
                &ws,
                &[
                    "env",
                    "register",
                    "phx",
                    "--host-root",
                    &w,
                    "--runtime-root",
                    &w,
                ],
            );
        }
        let module = self.project("ws/m", r#""environment":"phx","#);
        let id = format!("{n:032x}");
        let channel = ws.join(".eng-mailbox/phx").canonicalize().unwrap();
        let job = channel.join(&id);
        fs::create_dir_all(&job).unwrap();
        fs::write(
            job.join("build.log"),
            "line one\nbuild completed successfully\n",
        )
        .unwrap();
        fs::write(
            job.join("manifest.json"),
            serde_json::json!({"protocol": 2, "run_id": id, "generation": generation}).to_string(),
        )
        .unwrap();
        if !report.is_empty() {
            fs::write(job.join("result.json"), report.replace("RUN", &id)).unwrap();
        }
        let run = self
            .root
            .join(".local/state/engineering-core/native-runs")
            .join(&id);
        fs::create_dir_all(&run).unwrap();
        fs::write(
            run.join("output.log"),
            "host log: partial\n[eng] runner lost while the job was running\n",
        )
        .unwrap();
        let canon = module.canonicalize().unwrap();
        fs::write(
            run.join("state.json"),
            serde_json::json!({"id": id, "task": "mark", "project": canon, "build": canon.join("build"),
                "status": "uncertain", "termination_reason": "runner_lost", "exit_code": null,
                "channel": channel, "environment": "phx", "resource_id": "host:host:x",
                "created": 1796739330u64, "created_ns": 1_796_739_330_000_000_000u64 + n as u64,
                "log": run.join("output.log"), "pid": 1, "identity": null,
                "child": {"tmux_dispatch_intent": true}, "error": "runner lost during the job"})
            .to_string(),
        )
        .unwrap();
        Incident { id, job, module }
    }
}
const GOOD: &str = r#"{"protocol":2,"run_id":"RUN","generation":"g1","termination":"exited","exit_code":0,"message":""}"#;

#[test]
fn a_late_result_for_the_same_run_and_generation_is_adopted() {
    let s = Sandbox::new();
    let i = s.incident(1, "g1", GOOD);
    s.ok(&i.module, &["trust"]);
    // `eng recover` adopts the runner's own report instead of refusing.
    let rec: Value =
        serde_json::from_str(s.ok(&i.module, &["recover", &i.id]).lines().next().unwrap()).unwrap();
    assert_eq!(
        (
            rec["status"].as_str(),
            rec["exit_code"].as_i64(),
            rec["termination_reason"].as_str(),
            rec["late_result"].as_bool()
        ),
        (Some("passed"), Some(0), Some("exited"), Some(true)),
        "{rec}"
    );
    let log = fs::read_to_string(rec["log"].as_str().unwrap()).unwrap();
    assert!(
        log.contains("build completed successfully") && log.contains("late result adopted"),
        "{log}"
    );
    // A real failure that arrived late stays a failure.
    let j = s.incident(2, "g1", r#"{"protocol":2,"run_id":"RUN","generation":"g1","termination":"exited","exit_code":3,"message":""}"#);
    let st = s.status(&j.module, &j.id);
    assert_eq!(
        (st["status"].as_str(), st["exit_code"].as_i64()),
        (Some("failed"), Some(3)),
        "status alone adopts it: {st}"
    );
}

#[test]
fn a_report_that_does_not_match_is_never_adopted() {
    let s = Sandbox::new();
    let cases = [
        (
            10u32,
            "wrong generation",
            r#"{"protocol":2,"run_id":"RUN","generation":"other","termination":"exited","exit_code":0,"message":""}"#,
        ),
        (
            11,
            "another run",
            r#"{"protocol":2,"run_id":"ffffffffffffffffffffffffffffffff","generation":"g1","termination":"exited","exit_code":0,"message":""}"#,
        ),
        (
            12,
            "orphaned processes",
            r#"{"protocol":2,"run_id":"RUN","generation":"g1","termination":"orphaned","exit_code":0,"message":"x"}"#,
        ),
        (13, "garbage", "not json"),
    ];
    for (n, what, report) in cases {
        let i = s.incident(n, "g1", report);
        let o = s.eng(&i.module, &["recover", &i.id]);
        assert!(!o.status.success(), "{what}: must stay unresolved");
        assert_eq!(s.status(&i.module, &i.id)["status"], "uncertain", "{what}");
    }
}

#[test]
fn an_unresolved_run_blocks_until_its_result_arrives() {
    let s = Sandbox::new();
    let i = s.incident(20, "g1", "");
    s.ok(&i.module, &["trust"]);
    // No report yet: the environment is blocked.
    let err = String::from_utf8_lossy(&s.eng(&i.module, &["run", "mark"]).stderr).into_owned();
    assert!(err.contains("Unresolved run"), "{err}");
    // The runner reports; the next run adopts it and is no longer blocked (it then stops at the
    // missing runner, which is a different, honest error).
    fs::write(i.job.join("result.json"), GOOD.replace("RUN", &i.id)).unwrap();
    let err = String::from_utf8_lossy(&s.eng(&i.module, &["run", "mark"]).stderr).into_owned();
    assert!(!err.contains("Unresolved run"), "{err}");
    assert_eq!(s.status(&i.module, &i.id)["status"], "passed");
}
