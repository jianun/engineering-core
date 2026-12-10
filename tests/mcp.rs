//! `eng mcp`: protocol behavior and the tools, driven by a small MCP client over real pipes.
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(90);

struct Client {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Result<Value, String>>,
    next: u64,
    backlog: Vec<Value>,
}

impl Client {
    fn start(home: &Path, cwd: &Path, extra: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_eng"))
            .arg("mcp")
            .args(extra)
            .env("HOME", home)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                // Every line on stdout must be one JSON message; anything else is a protocol bug.
                let _ = tx.send(serde_json::from_str::<Value>(&line).map_err(|_| line));
            }
        });
        Self {
            child,
            stdin,
            rx,
            next: 1,
            backlog: Vec::new(),
        }
    }
    fn send_raw(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
    }
    fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next;
        self.next += 1;
        self.send_raw(
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        );
        id
    }
    fn recv(&mut self) -> Value {
        if !self.backlog.is_empty() {
            return self.backlog.remove(0);
        }
        self.rx
            .recv_timeout(TIMEOUT)
            .expect("no message")
            .unwrap_or_else(|l| panic!("non-JSON on stdout: {l:?}"))
    }
    /// The response with this id (others are kept for later).
    fn response(&mut self, id: u64) -> Value {
        if let Some(i) = self.backlog.iter().position(|m| m["id"] == id) {
            return self.backlog.remove(i);
        }
        loop {
            let m = self
                .rx
                .recv_timeout(TIMEOUT)
                .expect("no response")
                .unwrap_or_else(|l| panic!("non-JSON on stdout: {l:?}"));
            if m["id"] == id {
                return m;
            }
            self.backlog.push(m);
        }
    }
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        self.response(id)
    }
    fn initialize(&mut self) -> Value {
        let r = self.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}));
        self.send_raw(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        r["result"].clone()
    }
    /// Call a tool: (is_error, text).
    fn tool(&mut self, name: &str, args: Value) -> (bool, String) {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        assert!(r.get("error").is_none(), "{name}: protocol error {r}");
        (
            r["result"]["isError"] == true,
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    }
    /// A successful tool call whose text is JSON.
    fn ok(&mut self, name: &str, args: Value) -> Value {
        let (err, text) = self.tool(name, args);
        assert!(!err, "{name} failed: {text}");
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}: not JSON ({e}): {text}"))
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

/// A temporary HOME for one test; leftover workers are stopped and the directory removed.
struct Sandbox(PathBuf);
impl std::ops::Deref for Sandbox {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = Command::new("pkill")
            .args(["-9", "-f", &self.0.display().to_string()])
            .status();
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn sandbox() -> Sandbox {
    let d = std::env::temp_dir().join(format!("eng-mcp-{}", uuid::Uuid::new_v4().simple()));
    fs::create_dir_all(&d).unwrap();
    Sandbox(d.canonicalize().unwrap())
}
fn eng(home: &Path, cwd: &Path, args: &[&str]) -> bool {
    Command::new(env!("CARGO_BIN_EXE_eng"))
        .env("HOME", home)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap()
        .status
        .success()
}
/// A committed Git project with a few tasks.
fn project(home: &Path, name: &str) -> PathBuf {
    let m = home.join(name);
    fs::create_dir_all(m.join(".pi")).unwrap();
    fs::write(
        m.join(".pi/engineering.json"),
        r#"{"tasks":{"build":[["sh","-c","echo hi"]],"fail":[["sh","-c","echo boom; exit 3"]],
            "slow":[["sleep","8"]],
            "noisy":[["sh","-c","yes xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx | head -500"]]}}"#,
    )
    .unwrap();
    fs::write(m.join("a.txt"), "a\n").unwrap();
    for a in [
        vec!["init", "-q"],
        vec!["add", "-A"],
        vec![
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-qm",
            "i",
        ],
    ] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&m)
            .args(&a)
            .output()
            .unwrap()
            .status
            .success());
    }
    m
}

#[test]
fn handshake_and_protocol_errors() {
    let home = sandbox();
    let m = project(&home, "p");
    let mut c = Client::start(&home, &m, &[]);
    let init = c.initialize();
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert_eq!(
        (
            init["serverInfo"]["name"].as_str(),
            init["capabilities"]["tools"]["listChanged"].as_bool()
        ),
        (Some("eng"), Some(false))
    );
    let instructions = init["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("Engineering Core project:")
            && instructions.contains("task_run")
            && instructions.contains("Never run `eng trust`"),
        "{instructions}"
    );

    // The notification above got no answer: the next message is the ping's.
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
    // Version negotiation: echo what we speak, otherwise offer our newest.
    let mut older = Client::start(&home, &m, &[]);
    assert_eq!(
        older.request("initialize", json!({"protocolVersion": "2024-11-05"}))["result"]
            ["protocolVersion"],
        "2024-11-05"
    );
    let mut future = Client::start(&home, &m, &[]);
    assert_eq!(
        future.request("initialize", json!({"protocolVersion": "1999-01-01"}))["result"]
            ["protocolVersion"],
        "2025-06-18"
    );

    // Errors are protocol errors with the standard codes.
    c.send_raw("{this is not json");
    let r = c.recv();
    assert_eq!(
        (r["error"]["code"].as_i64(), r["id"].clone()),
        (Some(-32700), Value::Null)
    );
    assert_eq!(
        c.request("no/such/method", json!({}))["error"]["code"],
        -32601
    );
    assert_eq!(c.request("tools/call", json!({}))["error"]["code"], -32602);
    assert_eq!(
        c.request("tools/call", json!({"name": "nope"}))["error"]["code"],
        -32602
    );
    // Some clients ask for what we do not advertise: answer with empty lists.
    assert_eq!(
        c.request("resources/list", json!({}))["result"]["resources"],
        json!([])
    );
    assert_eq!(
        c.request("prompts/list", json!({}))["result"]["prompts"],
        json!([])
    );
    // A batch is answered as one array.
    c.send_raw(r#"[{"jsonrpc":"2.0","id":901,"method":"ping"},{"jsonrpc":"2.0","method":"notifications/x"},{"jsonrpc":"2.0","id":902,"method":"ping"}]"#);
    let batch = c.recv();
    assert_eq!(
        batch
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![901, 902]
    );
}

const READ_ONLY: [&str; 8] = [
    "project_context",
    "environment_status",
    "workflow_status",
    "task_list",
    "task_status",
    "task_log",
    "task_wait",
    "task_plan",
];
const WRITING: [&str; 4] = ["task_start", "task_run", "task_cancel", "engineering_init"];

#[test]
fn every_tool_is_described_and_read_only_mode_hides_the_writers() {
    let home = sandbox();
    let m = project(&home, "p");
    let mut c = Client::start(&home, &m, &[]);
    c.initialize();
    let listed = c.request("tools/list", json!({}))["result"]["tools"].clone();
    let tools = listed.as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in READ_ONLY.iter().chain(WRITING.iter()) {
        assert!(names.contains(n), "{n} missing from {names:?}");
    }
    assert_eq!(names.len(), 12);
    for t in tools {
        let n = t["name"].as_str().unwrap();
        assert_eq!(t["inputSchema"]["type"], "object", "{n}");
        assert!(
            t["inputSchema"]["properties"]["project_dir"].is_object(),
            "{n}: every tool takes project_dir"
        );
        assert!(!t["description"].as_str().unwrap().is_empty());
        assert_eq!(
            t["annotations"]["readOnlyHint"].as_bool(),
            Some(READ_ONLY.contains(&n)),
            "{n}"
        );
        assert_eq!(t["annotations"]["destructiveHint"], false);
    }
    // `eng mcp --list-tools` prints the same definitions (for documentation and adapters).
    let out = Command::new(env!("CARGO_BIN_EXE_eng"))
        .args(["mcp", "--list-tools"])
        .env("HOME", home.as_path())
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["tools"],
        listed
    );

    // Read-only mode: the tools that start, cancel or write do not exist.
    let mut ro = Client::start(&home, &m, &["--read-only"]);
    ro.initialize();
    let ro_names: Vec<String> = ro.request("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ro_names.len(), 8);
    for w in WRITING {
        assert!(!ro_names.contains(&w.to_owned()), "{w}");
        assert_eq!(
            ro.request(
                "tools/call",
                json!({"name": w, "arguments": {"task": "build"}})
            )["error"]["code"],
            -32602,
            "{w}"
        );
    }
    assert_eq!(
        ro.ok("project_context", json!({}))["tasks"],
        json!(["build", "fail", "noisy", "slow"])
    );
}

#[test]
fn a_task_flow_from_untrusted_to_verified() {
    let home = sandbox();
    let m = project(&home, "p");
    let mut c = Client::start(&home, &m, &[]);
    c.initialize();

    let ctx = c.ok("project_context", json!({}));
    assert_eq!(
        (ctx["trusted"].as_bool(), ctx["module"].as_str()),
        (Some(false), Some(m.to_str().unwrap()))
    );
    // Nothing runs until the engineer approves the configuration; the error says so.
    let (err, text) = c.tool("task_start", json!({"task": "build"}));
    assert!(
        err && text.starts_with("E_UNTRUSTED") && text.contains("run `eng trust`"),
        "{text}"
    );
    assert!(c.tool("task_plan", json!({"task": "build"})).0);
    assert!(eng(&home, &m, &["trust"]));

    let plan = c.ok("task_plan", json!({"task": "build"}));
    assert_eq!(plan["digest"].as_str().unwrap().len(), 64);
    assert_eq!(plan["argv"], json!([["sh", "-c", "echo hi"]]));
    // A short task: start and wait in one call.
    let run = c.ok("task_run", json!({"task": "build", "timeout_seconds": 30}));
    assert_eq!(run["result"]["status"], "passed", "{run}");
    assert!(run["result"]["log_tail"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l == "hi"));
    assert_eq!(
        run["plan"]["digest"], plan["digest"],
        "the run is bound to the approved digest"
    );
    assert_eq!(c.ok("workflow_status", json!({}))["verdict"], "verified");

    // A failing task keeps its real exit code and log.
    let fail = c.ok("task_run", json!({"task": "fail"}));
    assert_eq!(
        (
            fail["result"]["status"].as_str(),
            fail["result"]["exit_code"].as_i64()
        ),
        (Some("failed"), Some(3))
    );
    assert!(fail["result"]["log_tail"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l == "boom"));

    // A long task: start, observe, wait with a short slice, cancel, see it cancelled.
    let started = c.ok("task_start", json!({"task": "slow"}));
    let id = started["run"]["id"].as_str().unwrap().to_owned();
    let status = c.ok("task_status", json!({"run_id": &id[..8]}));
    assert!(
        ["queued", "running"].contains(&status["status"].as_str().unwrap()),
        "{status}"
    );
    let listed = c.ok("task_list", json!({"status": "running"}));
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == id.as_str()));
    let pending = c.ok("task_wait", json!({"run_id": id, "timeout_seconds": 1}));
    assert_eq!(pending["pending"], true, "{pending}");
    c.ok("task_cancel", json!({"run_id": id}));
    let done = c.ok("task_wait", json!({"run_id": id, "timeout_seconds": 30}));
    assert_eq!(done["status"], "cancelled", "{done}");
    let tail = c.ok("task_log", json!({"run_id": id, "lines": 2}));
    assert!(
        tail["log_tail"].as_array().map_or(0, Vec::len) <= 2,
        "{tail}"
    );

    // Long output is bounded; the newest lines survive.
    c.ok("task_run", json!({"task": "noisy"}));
    let (err, text) = c.tool("task_log", json!({"run_id": "latest", "lines": 500}));
    assert!(!err && text.chars().count() <= 20_050, "{}", text.len());
    assert!(
        text.contains("log_tail_trimmed"),
        "trimmed: {}",
        &text[text.len().saturating_sub(200)..]
    );

    // Bad arguments are tool errors with a reason, not protocol errors.
    for (tool, args, needle) in [
        (
            "task_wait",
            json!({"run_id": id, "timeout_seconds": 99}),
            "between 1 and 55",
        ),
        ("task_wait", json!({"run_id": "xyz"}), "run_id must be"),
        (
            "task_start",
            json!({"task": "Build"}),
            "configured task name",
        ),
        ("task_list", json!({"limit": 0}), "between 1 and 50"),
        (
            "task_list",
            json!({"status": "bogus"}),
            "running, failed or passed",
        ),
        (
            "project_context",
            json!({"project_dir": "relative/path"}),
            "absolute",
        ),
        (
            "project_context",
            json!({"project_dir": "/no/such/directory"}),
            "not a directory",
        ),
    ] {
        let (err, text) = c.tool(tool, args);
        assert!(err && text.contains(needle), "{tool}: {text}");
    }
    // project_dir selects another project.
    let other = project(&home, "other");
    assert_eq!(
        c.ok(
            "project_context",
            json!({"project_dir": other.to_str().unwrap()})
        )["module"],
        other.to_str().unwrap()
    );
}

#[test]
fn a_waiting_call_does_not_block_other_requests() {
    let home = sandbox();
    let m = project(&home, "p");
    assert!(eng(&home, &m, &["trust"]));
    let mut c = Client::start(&home, &m, &[]);
    c.initialize();
    let id = c.ok("task_start", json!({"task": "slow"}))["run"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // A 4 s wait is in flight; a ping and tools/list sent after it must be answered first.
    let wait = c.send(
        "tools/call",
        json!({"name": "task_wait", "arguments": {"run_id": id, "timeout_seconds": 4}}),
    );
    let ping = c.send("ping", json!({}));
    let list = c.send("tools/list", json!({}));
    let order: Vec<u64> = (0..3).map(|_| c.recv()["id"].as_u64().unwrap()).collect();
    assert_eq!(
        order.last(),
        Some(&wait),
        "the wait answers last: {order:?} (ping {ping}, list {list})"
    );
    c.ok("task_cancel", json!({"run_id": id}));
}

#[test]
fn engineering_init_proposes_before_it_writes() {
    let home = sandbox();
    let m = home.join("crate");
    fs::create_dir_all(&m).unwrap();
    fs::write(m.join("Cargo.toml"), "[package]\nname='x'\n").unwrap();
    let mut c = Client::start(&home, &m, &[]);
    c.initialize();
    let proposal = c.ok("engineering_init", json!({}));
    assert_eq!(proposal["written"], false);
    assert!(
        proposal["output"].as_str().unwrap().contains("cargo"),
        "{proposal}"
    );
    assert!(
        !m.join(".pi/engineering.json").exists(),
        "a proposal writes nothing"
    );
    let (err, text) = c.tool("engineering_init", json!({"build_cmd": "make\nrm -rf /"}));
    assert!(err && text.contains("single-line"), "{text}");
    let written = c.ok(
        "engineering_init",
        json!({"write": true, "timeout_seconds": 1200}),
    );
    assert_eq!(written["written"], true);
    assert!(m.join(".pi/engineering.json").is_file());
    assert!(written["next"].as_str().unwrap().contains("eng trust"));
    let ctx = c.ok("project_context", json!({}));
    assert_eq!(
        (ctx["trusted"].as_bool(), ctx["timeout_seconds"].as_u64()),
        (Some(false), Some(1200))
    );
}
