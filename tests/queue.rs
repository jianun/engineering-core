//! Build queue: a busy environment is waited for in FIFO order instead of failing.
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
}
impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("eng-q-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&root).unwrap();
        Self {
            root: root.canonicalize().unwrap(),
        }
    }
    fn eng(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_eng"))
            .env("HOME", &self.root)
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
    fn start(&self, m: &Path, task: &str, extra: &[&str]) -> String {
        let mut a = vec!["start", task];
        a.extend(extra);
        let v: Value = serde_json::from_str(self.ok(m, &a).lines().next().unwrap()).unwrap();
        v["id"].as_str().unwrap().to_owned()
    }
    fn status(&self, m: &Path, id: &str) -> Value {
        serde_json::from_str(self.ok(m, &["status", id]).lines().next().unwrap()).unwrap()
    }
    fn until(&self, what: &str, secs: u64, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(secs);
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(50));
        }
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = Command::new("pkill")
            .args(["-9", "-f", &self.root.display().to_string()])
            .status();
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A module with a slow task and tasks that record their start order.
fn project(s: &Sandbox, hold: u32) -> PathBuf {
    let m = s.root.join("p");
    fs::create_dir_all(m.join(".pi")).unwrap();
    let order = m.join("order");
    let rec = |n: &str| format!(r#"["sh","-c","echo {n} >> {}"]"#, order.display());
    let cfg = format!(
        r#"{{"tasks":{{"slow":[["sleep","{hold}"]],"t1":[{}],"t2":[{}],"t3":[{}],"mark":[["touch","{}/marker"]]}}}}"#,
        rec("t1"),
        rec("t2"),
        rec("t3"),
        m.display()
    );
    fs::write(m.join(".pi/engineering.json"), cfg).unwrap();
    m
}

#[test]
fn queued_runs_start_in_order_and_foreground_run_still_fails_fast() {
    let s = Sandbox::new();
    let m = project(&s, 3);
    s.ok(&m, &["trust"]);
    let slow = s.start(&m, "slow", &[]);
    s.until("slow running", 10, || {
        s.status(&m, &slow)["status"] == "running"
    });
    let ids: Vec<String> = ["t1", "t2", "t3"]
        .iter()
        .map(|t| s.start(&m, t, &[]))
        .collect();
    // All three workers must have published their queue state (a later run can see an
    // earlier one in the queue before that run's own worker has written its record).
    s.until("all queued", 15, || {
        ids.iter()
            .all(|id| s.status(&m, id)["queue"]["position"].is_u64())
            && s.status(&m, &ids[2])["queue"]["position"] == 3
    });
    // Queue information: position and who is being waited for.
    let q = s.status(&m, &ids[0]);
    assert_eq!(
        (q["status"].as_str(), q["queue"]["position"].as_u64()),
        (Some("queued"), Some(1)),
        "{q}"
    );
    assert_eq!(q["queue"]["blocked_by"][0], slow.as_str());
    assert_eq!(s.status(&m, &ids[1])["queue"]["ahead"][0], ids[0].as_str());
    assert_eq!(
        s.status(&m, &ids[2])["queue"]["ahead"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // `list --running` includes queued runs (Pi watches them).
    let running: Value = serde_json::from_str(&s.ok(&m, &["list", "--running"])).unwrap();
    assert_eq!(running.as_array().unwrap().len(), 4);
    // A foreground run does not queue (and does not jump the queue).
    let o = s.eng(&m, &["run", "mark"]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("busy"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!m.join("marker").exists());
    // Everything completes, in submission order.
    for id in std::iter::once(&slow).chain(ids.iter()) {
        let o = s.eng(&m, &["wait", id, "--timeout", "60"]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    }
    assert_eq!(fs::read_to_string(m.join("order")).unwrap(), "t1\nt2\nt3\n");
    let done = s.status(&m, &ids[2]);
    assert_eq!(done["status"], "passed");
    assert!(
        done["queue"].is_null() && done["waiting"] == false,
        "{done}"
    );
    // `run --queue` waits for its turn instead of failing.
    let slow2 = s.start(&m, "slow", &[]);
    s.until("slow2 running", 10, || {
        s.status(&m, &slow2)["status"] == "running"
    });
    s.ok(&m, &["run", "t1", "--queue"]);
    assert_eq!(
        fs::read_to_string(m.join("order")).unwrap(),
        "t1\nt2\nt3\nt1\n"
    );
}

#[test]
fn cancel_and_timeout_while_queued_start_nothing() {
    let s = Sandbox::new();
    let m = project(&s, 4);
    s.ok(&m, &["trust"]);
    let slow = s.start(&m, "slow", &[]);
    s.until("slow running", 10, || {
        s.status(&m, &slow)["status"] == "running"
    });
    let waiting = s.start(&m, "t1", &[]);
    let shortq = s.start(&m, "t2", &["--queue-timeout", "1"]);
    s.until("both queued", 10, || {
        s.status(&m, &waiting)["queue"].is_object() && s.status(&m, &shortq)["queue"].is_object()
    });
    // Cancel a queued run.
    s.ok(&m, &["cancel", &waiting]);
    let o = s.eng(&m, &["wait", &waiting, "--timeout", "20"]);
    assert_eq!(o.status.code(), Some(130));
    let c = s.status(&m, &waiting);
    assert_eq!(
        (c["status"].as_str(), c["termination_reason"].as_str()),
        (Some("cancelled"), Some("cancelled")),
        "{c}"
    );
    // Queue timeout: failed, never started.
    let o = s.eng(&m, &["wait", &shortq, "--timeout", "20"]);
    assert!(!o.status.success());
    let t = s.status(&m, &shortq);
    assert_eq!(
        (t["status"].as_str(), t["termination_reason"].as_str()),
        (Some("failed"), Some("queue_timeout")),
        "{t}"
    );
    assert!(t["error"].as_str().unwrap().contains("busy"));
    assert!(!m.join("order").exists(), "neither queued task ran");
    // The task that was running is unaffected.
    assert!(s
        .eng(&m, &["wait", &slow, "--timeout", "30"])
        .status
        .success());
}

#[test]
fn approval_is_rechecked_when_the_queued_run_starts() {
    let s = Sandbox::new();
    let m = project(&s, 3);
    s.ok(&m, &["trust"]);
    let slow = s.start(&m, "slow", &[]);
    s.until("slow running", 10, || {
        s.status(&m, &slow)["status"] == "running"
    });
    let queued = s.start(&m, "mark", &[]);
    s.until("mark queued", 10, || {
        s.status(&m, &queued)["queue"].is_object()
    });
    // The configuration changes while the run waits: the old approval no longer holds.
    let cfg = m.join(".pi/engineering.json");
    let mut v: Value = serde_json::from_slice(&fs::read(&cfg).unwrap()).unwrap();
    v["tasks"]["mark"] = serde_json::json!([["sh", "-c", "touch changed-marker"]]);
    fs::write(&cfg, serde_json::to_vec(&v).unwrap()).unwrap();
    let o = s.eng(&m, &["wait", &queued, "--timeout", "30"]);
    assert!(!o.status.success());
    let r = s.status(&m, &queued);
    assert_eq!(r["status"], "failed", "{r}");
    assert!(r["error"].as_str().unwrap().contains("not trusted"), "{r}");
    assert!(
        !m.join("marker").exists() && !m.join("changed-marker").exists(),
        "nothing ran"
    );
}

#[test]
fn dead_waiting_worker_does_not_block_the_environment() {
    let s = Sandbox::new();
    let m = project(&s, 3);
    s.ok(&m, &["trust"]);
    let slow = s.start(&m, "slow", &[]);
    s.until("slow running", 10, || {
        s.status(&m, &slow)["status"] == "running"
    });
    let waiting = s.start(&m, "t1", &[]);
    s.until("t1 waiting", 10, || {
        s.status(&m, &waiting)["waiting"] == true
    });
    let st: Value = serde_json::from_slice(
        &fs::read(
            s.root
                .join(".local/state/engineering-core/native-runs")
                .join(&waiting)
                .join("state.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let pid = st["pid"].as_i64().unwrap().to_string();
    assert!(Command::new("kill")
        .args(["-9", &pid])
        .status()
        .unwrap()
        .success());
    s.until("abandoned", 10, || {
        s.status(&m, &waiting)["status"] == "abandoned"
    });
    // It never started anything: it neither blocks nor needs investigation.
    assert!(s
        .eng(&m, &["wait", &slow, "--timeout", "30"])
        .status
        .success());
    s.ok(&m, &["run", "t2"]);
    assert_eq!(fs::read_to_string(m.join("order")).unwrap(), "t2\n");
    let rec: Value =
        serde_json::from_str(s.ok(&m, &["recover", &waiting]).lines().next().unwrap()).unwrap();
    assert_eq!(rec["status"], "recovered");
}
