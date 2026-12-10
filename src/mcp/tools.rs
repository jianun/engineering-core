//! The tools of the MCP server. Each runs `eng ... --format json` as a subprocess with a
//! deadline and returns the envelope's data; failures carry the CLI's stable error code and
//! guidance on what the agent can and cannot do about it.
use super::Options;
use serde_json::{json, Value};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

/// Longest tool result in characters (log tails are trimmed first).
const MAX_TEXT: usize = 20_000;
/// Longest wait of one call; MCP clients time out tool calls, so agents poll in slices.
const MAX_WAIT: u64 = 55;
const DEFAULT_DEADLINE: Duration = Duration::from_secs(120);

#[derive(Debug)]
struct Fail {
    code: String,
    message: String,
}
impl Fail {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::new("E_INVALID_ARGUMENT", message)
    }
    /// What the agent can do about it (and what only the engineer can).
    fn hint(&self) -> &'static str {
        match self.code.as_str() {
            "E_UNTRUSTED" => "The engineer must review `eng preview TASK` and run `eng trust`; you cannot do that. Report it and wait.",
            "E_ENV_UNAVAILABLE" => "The environment or its runner is not usable. Ask the engineer to run `eng env attach NAME` in the container terminal. Do not restart Docker or retry in a loop.",
            "E_UNRESOLVED_RUN" => "An earlier run is unresolved. Do not retry; ask the engineer to check `eng status ID` / `eng recover ID`.",
            "E_BUSY" => "The environment is busy. task_start queues behind the running task.",
            "E_NO_CONFIG" => "This project has no .pi/engineering.json. Offer engineering_init.",
            "E_NO_TASK" => "No such task is configured; see project_context.",
            "E_UNKNOWN_ID" | "E_AMBIGUOUS_ID" => "Use a full run ID, a unique 8+ character prefix, or `latest` (see task_list).",
            "E_CONFIG" => "The configuration is invalid. Ask the engineer to fix it (`eng validate`). Do not fall back to raw build commands.",
            _ => "",
        }
    }
}

struct Def {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    properties: Value,
    required: &'static [&'static str],
    /// Cannot start, cancel or write anything; the only tools offered in read-only mode.
    read_only: bool,
}

fn run_id_schema() -> Value {
    json!({"type": "string", "pattern": "^([0-9a-f]{8,32}|latest)$",
           "description": "Run ID, a unique prefix of at least 8 hex characters, or \"latest\""})
}
fn task_schema() -> Value {
    json!({"type": "string", "pattern": "^[a-z][a-z0-9_-]{0,31}$", "description": "A configured task name, for example build, test or coverage"})
}

fn defs() -> Vec<Def> {
    let wait_len = json!({"type": "integer", "minimum": 1, "maximum": MAX_WAIT});
    vec![
        Def { name: "project_context", title: "Project context", read_only: true, required: &[],
            description: "Resolve the engineering project of the working directory: roots, environment, configured tasks and trust state.",
            properties: json!({}) },
        Def { name: "environment_status", title: "Environment status", read_only: true, required: &[],
            description: "Readiness of the project's environment and runner (ready, busy, stale, stopped). Read-only: never starts or stops anything.",
            properties: json!({}) },
        Def { name: "workflow_status", title: "Verification status", read_only: true, required: &[],
            description: "Which configured build/test results cover the CURRENT code (any edit makes a result stale), with the overall verdict. Use before reporting verification.",
            properties: json!({}) },
        Def { name: "task_list", title: "Task history", read_only: true, required: &[],
            description: "Recent runs of this project, newest first.",
            properties: json!({"limit": {"type": "integer", "minimum": 1, "maximum": 50},
                               "status": {"type": "string", "enum": ["running", "failed", "passed"]}}) },
        Def { name: "task_status", title: "Task status", read_only: true, required: &["run_id"],
            description: "State of a run with the last 20 log lines (status, exit code, termination reason, queue position).",
            properties: json!({"run_id": run_id_schema()}) },
        Def { name: "task_log", title: "Task log", read_only: true, required: &["run_id"],
            description: "State of a run with the last log lines.",
            properties: json!({"run_id": run_id_schema(), "lines": {"type": "integer", "minimum": 1, "maximum": 500}}) },
        Def { name: "task_wait", title: "Wait for a task", read_only: true, required: &["run_id"],
            description: "Wait up to timeout_seconds (default 30, at most 55) for a run to finish. `pending: true` means it is still running: call again. A finished run includes the end of its log.",
            properties: json!({"run_id": run_id_schema(), "timeout_seconds": wait_len.clone()}) },
        Def { name: "task_plan", title: "Plan of a task", read_only: true, required: &["task"],
            description: "The exact commands, working directory, environment and approval digest a task would run with. Read-only. Fails with E_UNTRUSTED until the engineer has approved the configuration with `eng trust`.",
            properties: json!({"task": task_schema()}) },
        Def { name: "task_start", title: "Start a task", read_only: false, required: &["task"],
            description: "Start a configured task (build, test, coverage, ...) in the background and return its run ID at once. The configuration must have been approved by the engineer (`eng trust`). If the environment is busy the run waits in a queue. Follow with task_wait.",
            properties: json!({"task": task_schema()}) },
        Def { name: "task_run", title: "Run a task and wait", read_only: false, required: &["task"],
            description: "Start a configured task and wait up to timeout_seconds (default and maximum 55) for it. For quick tasks; if it is still running you get the run ID and `pending: true`: continue with task_wait.",
            properties: json!({"task": task_schema(), "timeout_seconds": wait_len}) },
        Def { name: "task_cancel", title: "Cancel a run", read_only: false, required: &["run_id"],
            description: "Request cancellation of a run. Termination is confirmed by the runner; an unconfirmed one keeps blocking the environment.",
            properties: json!({"run_id": run_id_schema()}) },
        Def { name: "engineering_init", title: "Initialize engineering configuration", read_only: false, required: &[],
            description: "Propose (write=false, the default) or write (write=true) a minimal .pi/engineering.json for the project, discovering the build system and a registered environment. The engineer must still review it (`eng preview TASK`) and run `eng trust`. Give build/test/coverage as a script path or a command line.",
            properties: json!({
                "build_script": {"type": "string"}, "build_cmd": {"type": "string"},
                "test_script": {"type": "string"}, "test_cmd": {"type": "string"},
                "coverage_script": {"type": "string"}, "coverage_cmd": {"type": "string"},
                "environment": {"type": "string", "pattern": "^[a-z][a-z0-9_-]{0,31}$"},
                "timeout_seconds": {"type": "integer", "minimum": 1},
                "write": {"type": "boolean"}}) },
    ]
}

/// Tool definitions as MCP expects them.
pub fn list(read_only: bool) -> Vec<Value> {
    defs()
        .into_iter()
        .filter(|d| !read_only || d.read_only)
        .map(|d| {
            let mut props = d.properties.as_object().cloned().unwrap_or_default();
            props.insert(
                "project_dir".into(),
                json!({"type": "string", "description": "Absolute path of the project directory; default: the server's working directory"}),
            );
            json!({
                "name": d.name,
                "title": d.title,
                "description": d.description,
                "inputSchema": {"type": "object", "properties": props, "required": d.required},
                "annotations": {"title": d.title, "readOnlyHint": d.read_only,
                                "destructiveHint": false, "openWorldHint": false},
            })
        })
        .collect()
}

// ---------------------------------------------------------------- running eng

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Run this binary as `eng --project P ARGS...`, killing it at the deadline.
fn eng(project: &Path, args: &[&str], deadline: Duration) -> Result<Run, Fail> {
    let exe = std::env::current_exe()
        .map_err(|e| Fail::new("E_FAILED", format!("cannot locate eng: {e}")))?;
    let mut child = Command::new(exe)
        .arg("--project")
        .arg(project)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Fail::new("E_FAILED", format!("cannot start eng: {e}")))?;
    let drain = |mut r: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        return Err(Fail::new("E_FAILED", "cannot capture the output of eng"));
    };
    let out = drain(Box::new(stdout));
    let err = drain(Box::new(stderr));
    let end = Instant::now() + deadline;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() >= end => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Fail::new(
                    "E_TIMEOUT",
                    format!("eng did not finish within {}s", deadline.as_secs()),
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                return Err(Fail::new(
                    "E_FAILED",
                    format!("waiting for eng failed: {e}"),
                ))
            }
        }
    };
    Ok(Run {
        code,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// The data of the `--format json` envelope on stdout, or the failure it describes.
fn data(run: &Run) -> Result<Value, Fail> {
    let first = run.stdout.lines().next().unwrap_or("");
    match serde_json::from_str::<Value>(first) {
        Ok(v) if v.get("schema_version").is_some() => {
            if v["ok"] == true {
                Ok(v["data"].clone())
            } else {
                let d = &v["diagnostics"][0];
                Err(Fail::new(
                    d["code"].as_str().unwrap_or("E_FAILED"),
                    d["message"].as_str().unwrap_or("failed"),
                ))
            }
        }
        _ => {
            let text = if run.stderr.trim().is_empty() {
                &run.stdout
            } else {
                &run.stderr
            };
            Err(Fail::new(
                "E_FAILED",
                text.trim().chars().take(1500).collect::<String>(),
            ))
        }
    }
}

fn json_call(project: &Path, args: &[&str], deadline: Duration) -> Result<Value, Fail> {
    let mut a = args.to_vec();
    a.extend(["--format", "json"]);
    data(&eng(project, &a, deadline)?)
}

// ---------------------------------------------------------------- arguments

fn project_dir(args: &Value, opts: &Options) -> Result<PathBuf, Fail> {
    let Some(p) = args["project_dir"].as_str() else {
        return Ok(opts.project.clone());
    };
    let path = Path::new(p);
    if !path.is_absolute() {
        return Err(Fail::invalid("project_dir must be an absolute path"));
    }
    path.canonicalize()
        .ok()
        .filter(|c| c.is_dir())
        .ok_or_else(|| Fail::invalid(format!("project_dir {p} is not a directory")))
}

fn valid_run_id(s: &str) -> bool {
    s == "latest"
        || ((8..=32).contains(&s.len())
            && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}
fn run_id(args: &Value) -> Result<String, Fail> {
    match args["run_id"].as_str() {
        Some(s) if valid_run_id(s) => Ok(s.to_owned()),
        _ => Err(Fail::invalid("run_id must be a full run ID, a unique prefix of at least 8 lowercase hex characters, or \"latest\"")),
    }
}
fn task_name(args: &Value) -> Result<String, Fail> {
    match args["task"].as_str() {
        Some(s)
            if !s.is_empty()
                && s.len() <= 32
                && s.as_bytes()[0].is_ascii_lowercase()
                && s.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'
                }) =>
        {
            Ok(s.to_owned())
        }
        _ => Err(Fail::invalid(
            "task must be a configured task name such as build, test or coverage",
        )),
    }
}
fn int(args: &Value, key: &str, min: u64, max: u64, default: u64) -> Result<u64, Fail> {
    match &args[key] {
        Value::Null => Ok(default),
        v => v
            .as_u64()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| {
                Fail::invalid(format!("{key} must be an integer between {min} and {max}"))
            }),
    }
}
/// A free-text option for `eng init`: one line, no NUL, bounded.
fn text_arg(args: &Value, key: &str) -> Result<Option<String>, Fail> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::String(s) if !s.is_empty() && s.len() <= 500 && !s.contains(['\0', '\n']) => {
            Ok(Some(s.clone()))
        }
        _ => Err(Fail::invalid(format!(
            "{key} must be a single-line string of at most 500 characters"
        ))),
    }
}

// ---------------------------------------------------------------- tools

fn start(project: &Path, task: &str) -> Result<Value, Fail> {
    // Plan first: it fails fast and clearly when the configuration is not approved, and its
    // digest binds the run to exactly what the engineer approved.
    let plan = json_call(project, &["plan", task], DEFAULT_DEADLINE)?;
    let digest = plan["digest"]
        .as_str()
        .filter(|d| d.len() == 64)
        .ok_or_else(|| Fail::new("E_FAILED", "plan without a digest"))?;
    let run = json_call(
        project,
        &["start", task, "--expected-digest", digest],
        DEFAULT_DEADLINE,
    )?;
    Ok(
        json!({"run": run, "plan": {"task": task, "cwd": plan["cwd"], "argv": plan["argv"],
        "environment": plan["environment"], "digest": digest}}),
    )
}

fn wait(project: &Path, id: &str, seconds: u64) -> Result<Value, Fail> {
    let t = seconds.to_string();
    json_call(
        project,
        &["wait", id, "--tail", "60", "--timeout", &t],
        Duration::from_secs(seconds + 20),
    )
}

fn init(project: &Path, args: &Value) -> Result<Value, Fail> {
    let mut a: Vec<String> = vec!["init".into()];
    for (key, flag) in [
        ("build_script", "--build-script"),
        ("build_cmd", "--build-cmd"),
        ("test_script", "--test-script"),
        ("test_cmd", "--test-cmd"),
        ("coverage_script", "--coverage-script"),
        ("coverage_cmd", "--coverage-cmd"),
        ("environment", "--environment"),
    ] {
        if let Some(v) = text_arg(args, key)? {
            a.extend([flag.to_owned(), v]);
        }
    }
    if let Some(t) = args.get("timeout_seconds").filter(|v| !v.is_null()) {
        let n = t
            .as_u64()
            .filter(|n| *n >= 1)
            .ok_or_else(|| Fail::invalid("timeout_seconds must be a positive integer"))?;
        a.extend(["--timeout".to_owned(), n.to_string()]);
    }
    let write = args["write"].as_bool().unwrap_or(false);
    a.push(if write {
        "--yes".to_owned()
    } else {
        "--dry-run".to_owned()
    });
    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
    let run = eng(project, &refs, DEFAULT_DEADLINE)?;
    if run.code != Some(0) {
        let text = if run.stderr.trim().is_empty() {
            &run.stdout
        } else {
            &run.stderr
        };
        return Err(Fail::new(
            "E_FAILED",
            text.trim().chars().take(1500).collect::<String>(),
        ));
    }
    Ok(json!({"written": write, "output": run.stdout.trim(),
        "next": "The engineer must review `eng preview build` and run `eng trust` before tasks can run."}))
}

fn dispatch(name: &str, args: &Value, opts: &Options) -> Result<Value, Fail> {
    let project = project_dir(args, opts)?;
    let p = project.as_path();
    match name {
        "project_context" => json_call(p, &["context"], DEFAULT_DEADLINE),
        "environment_status" => json_call(p, &["env", "status"], DEFAULT_DEADLINE),
        "workflow_status" => json_call(p, &["evidence"], DEFAULT_DEADLINE),
        "task_list" => {
            let limit = int(args, "limit", 1, 50, 10)?.to_string();
            let mut a = vec!["list", "--limit", &limit];
            match args["status"].as_str() {
                None => {}
                Some("running") => a.push("--running"),
                Some("failed") => a.push("--failed"),
                Some("passed") => a.push("--passed"),
                Some(_) => return Err(Fail::invalid("status must be running, failed or passed")),
            }
            json_call(p, &a, DEFAULT_DEADLINE)
        }
        "task_status" => json_call(
            p,
            &["status", &run_id(args)?, "--tail", "20"],
            DEFAULT_DEADLINE,
        ),
        "task_log" => {
            let lines = int(args, "lines", 1, 500, 80)?.to_string();
            json_call(
                p,
                &["log", &run_id(args)?, "--tail", &lines],
                DEFAULT_DEADLINE,
            )
        }
        "task_wait" => wait(
            p,
            &run_id(args)?,
            int(args, "timeout_seconds", 1, MAX_WAIT, 30)?,
        ),
        "task_plan" => json_call(p, &["plan", &task_name(args)?], DEFAULT_DEADLINE),
        "task_start" => start(p, &task_name(args)?),
        "task_run" => {
            let seconds = int(args, "timeout_seconds", 1, MAX_WAIT, MAX_WAIT)?;
            let started = start(p, &task_name(args)?)?;
            let id = started["run"]["id"].as_str().unwrap_or("").to_owned();
            let result = wait(p, &id, seconds)?;
            Ok(json!({"run_id": id, "plan": started["plan"], "result": result}))
        }
        "task_cancel" => json_call(p, &["cancel", &run_id(args)?], DEFAULT_DEADLINE),
        "engineering_init" => init(p, args),
        _ => Err(Fail::new("E_FAILED", "unreachable")),
    }
}

// ---------------------------------------------------------------- results

/// Render `value` as text of at most MAX_TEXT characters: oldest log lines go first.
fn render(mut value: Value) -> String {
    fn shrink(v: &mut Value) -> bool {
        match v {
            Value::Object(m) => {
                if let Some(Value::Array(lines)) = m.get_mut("log_tail") {
                    if lines.len() > 1 {
                        let drop = (lines.len() / 5).max(1);
                        lines.drain(..drop);
                        m.insert("log_tail_trimmed".into(), json!(true));
                        return true;
                    }
                }
                m.values_mut().any(shrink)
            }
            Value::Array(a) => a.iter_mut().any(shrink),
            _ => false,
        }
    }
    let mut text = serde_json::to_string_pretty(&value).unwrap_or_default();
    while text.chars().count() > MAX_TEXT && shrink(&mut value) {
        text = serde_json::to_string_pretty(&value).unwrap_or_default();
    }
    if text.chars().count() > MAX_TEXT {
        text = text.chars().take(MAX_TEXT).collect::<String>() + "\n... (truncated)";
    }
    text
}

fn content(text: String, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

/// Run tool `name`; `None` when there is no such tool (or it is hidden in read-only mode).
pub fn call(name: &str, args: &Value, opts: &Options) -> Option<Value> {
    let def = defs().into_iter().find(|d| d.name == name)?;
    if opts.read_only && !def.read_only {
        return None;
    }
    Some(match dispatch(name, args, opts) {
        Ok(v) => content(render(v), false),
        Err(f) => {
            let hint = f.hint();
            content(
                format!(
                    "{}: {}{}{}",
                    f.code,
                    f.message,
                    if hint.is_empty() { "" } else { "\n" },
                    hint
                ),
                true,
            )
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_validated() {
        assert!(
            valid_run_id("latest") && valid_run_id("0123abcd") && valid_run_id(&"a".repeat(32))
        );
        for bad in [
            "",
            "ABCDEF12",
            "0123abc",
            "latest;rm",
            "../x",
            &"a".repeat(33),
            "0123abcg",
        ] {
            assert!(!valid_run_id(bad), "{bad:?}");
        }
        assert_eq!(task_name(&json!({"task": "build"})).unwrap(), "build");
        for bad in [
            json!({}),
            json!({"task": ""}),
            json!({"task": "Build"}),
            json!({"task": "a b"}),
            json!({"task": "1x"}),
            json!({"task": "-x"}),
        ] {
            assert!(task_name(&bad).is_err(), "{bad}");
        }
        assert_eq!(int(&json!({}), "n", 1, 5, 3).unwrap(), 3);
        assert!(int(&json!({"n": 0}), "n", 1, 5, 3).is_err());
        assert!(int(&json!({"n": 6}), "n", 1, 5, 3).is_err());
        assert!(int(&json!({"n": "2"}), "n", 1, 5, 3).is_err());
        assert!(text_arg(&json!({"x": "a\nb"}), "x").is_err());
        assert!(text_arg(&json!({"x": "ok"}), "x").unwrap().is_some());
    }

    #[test]
    fn long_results_lose_the_oldest_log_lines_first() {
        let lines: Vec<String> = (0..5000).map(|i| format!("line {i} of the log")).collect();
        let text = render(json!({"status": "failed", "log_tail": lines}));
        assert!(text.chars().count() <= MAX_TEXT, "{}", text.len());
        assert!(
            text.contains("line 4999 of the log"),
            "the newest lines survive"
        );
        assert!(!text.contains("line 0 of the log"));
        assert!(text.contains("log_tail_trimmed"));
    }

    #[test]
    fn read_only_mode_hides_the_tools_that_change_things() {
        let names = |ro| {
            list(ro)
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let all = names(false);
        let ro = names(true);
        for hidden in ["task_start", "task_run", "task_cancel", "engineering_init"] {
            assert!(
                all.contains(&hidden.to_owned()) && !ro.contains(&hidden.to_owned()),
                "{hidden}"
            );
        }
        assert!(ro.contains(&"task_wait".to_owned()) && ro.contains(&"workflow_status".to_owned()));
    }
}
