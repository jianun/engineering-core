//! Native Unix task engine. Uncertain orphan work blocks reuse until inspected.
use crate::{
    context::{self, Context as Project},
    runtime, trust,
};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{DirBuilderExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
fn root() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").context("HOME missing")?)
            .join(".local/state/engineering-core/native-runs"),
    )
}
fn mkdir(p: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)?;
    Ok(())
}
fn dir(id: &str) -> Result<PathBuf> {
    if id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        bail!("Invalid run ID");
    }
    Ok(root()?.join(id))
}
fn save(p: &Path, s: &Value) -> Result<()> {
    let tmp = p.join(format!("state.{}", uuid::Uuid::new_v4().simple()));
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(&serde_json::to_vec(s)?)?;
    f.sync_all()?;
    fs::rename(tmp, p.join("state.json"))?;
    File::open(p)?.sync_all()?;
    Ok(())
}
fn raw(id: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(
        dir(id)?.join("state.json"),
    )?)?)
}
fn identity(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    if cfg!(target_os = "linux") {
        let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let mut f = s.rsplit_once(')')?.1.split_whitespace();
        if f.next()? == "Z" {
            return None;
        }
        Some(f.nth(18)?.to_owned())
    } else {
        let o = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "lstart="])
            .output()
            .ok()?;
        if !o.status.success() {
            return None;
        }
        Some(String::from_utf8(o.stdout).ok()?.trim().to_owned())
    }
}
fn active(s: &Value) -> bool {
    matches!(
        s["status"].as_str(),
        Some("queued" | "running" | "cancelling")
    )
}
fn state(id: &str) -> Result<Value> {
    let mut s = raw(id)?;
    if active(&s)
        && (s["identity"].as_str().is_none()
            || identity(s["pid"].as_u64().unwrap_or(0) as u32).as_deref() != s["identity"].as_str())
    {
        s["status"] = json!("abandoned");
    }
    Ok(s)
}
fn all() -> Result<Vec<Value>> {
    let r = root()?;
    mkdir(&r)?;
    let mut rows = Vec::new();
    for e in fs::read_dir(r)? {
        let e = e?;
        if e.path().join("state.json").is_file() {
            rows.push(state(&e.file_name().to_string_lossy())?);
        }
    }
    rows.sort_by_key(|s| {
        std::cmp::Reverse((
            s["created_ns"].as_u64().unwrap_or(
                s["created"]
                    .as_u64()
                    .unwrap_or(0)
                    .saturating_mul(1_000_000_000),
            ),
            s["id"].as_str().unwrap_or("").to_owned(),
        ))
    });
    Ok(rows)
}
/// Try to take the project, build-root and environment locks. `None`: another run holds one.
fn try_locks(c: &Project) -> Result<Option<Vec<File>>> {
    let base = root()?.parent().unwrap().join("locks");
    mkdir(&base)?;
    let shared = c
        .data
        .mailbox()
        .map(|(s, _)| PathBuf::from(s).canonicalize())
        .transpose()?;
    let mut keys: Vec<String> = vec![
        c.module.to_str().context("non UTF-8 path")?.to_owned(),
        c.build.to_str().context("non UTF-8 path")?.to_owned(),
    ];
    if let Some(ref k) = shared {
        keys.push(k.to_str().context("non UTF-8 path")?.to_owned());
    } // One registered environment is one contention domain, whatever the module or mailbox path.
    if let Some(r) = &c.resource_id {
        keys.push(format!("environment-resource:{r}"));
    }
    keys.sort();
    keys.dedup();
    let mut files = Vec::new();
    for k in keys {
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(base.join(context::digest(k.as_bytes())))?;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Ok(None);
        }
        files.push(f);
    }
    Ok(Some(files))
}

/// Default time a queued run waits for the environment before giving up.
const QUEUE_DEFAULT_SECS: u64 = 7200;
fn created_key(s: &Value) -> (u64, String) {
    crate::evidence::created_key(s)
}
/// Whether record `s` competes with `c` for the same project, build root or environment.
fn conflicts(c: &Project, s: &Value) -> bool {
    s["project"] == json!(c.module)
        || s["build"] == json!(c.build)
        || (!tmux_task_channel(c).is_null() && s["channel"] == tmux_task_channel(c))
        || (c.resource_id.is_some() && s["resource_id"] == json!(c.resource_id))
}
/// Unresolved (abandoned/uncertain) work in the same domain blocks reuse. A queued run
/// whose worker died while waiting never started anything and does not block.
fn unresolved(c: &Project, id: &str, rows: &[Value]) -> Result<()> {
    for s in rows {
        if s["id"] != id
            && conflicts(c, s)
            && (s["status"] == "abandoned" || s["status"] == "uncertain")
            && s["waiting"] != json!(true)
        {
            bail!("Unresolved run {}; inspect before reuse", s["id"]);
        }
    }
    Ok(())
}
/// Take the locks. With `queue`, a busy environment is waited for in FIFO order: a run
/// starts only when no older queued run competes with it. Without `queue`, a busy
/// environment fails at once. `Ok(None)`: cancelled while waiting; nothing was started.
fn acquire(c: &Project, p: &Path, id: &str, queue: Option<Duration>) -> Result<Option<Vec<File>>> {
    let began = Instant::now();
    let mut shown: Option<Value> = None;
    loop {
        let mut rows = all()?;
        // A run wrongly given up on may have finished since; adopt its result first.
        if rows
            .iter()
            .any(|s| s["status"] == "uncertain" && s["termination_reason"] == "runner_lost")
        {
            reconcile_pending(&rows);
            rows = all()?;
        }
        unresolved(c, id, &rows)?;
        let me = created_key(&raw(id)?);
        let ahead: Vec<Value> = rows
            .iter()
            .filter(|s| {
                s["id"] != id && s["status"] == "queued" && conflicts(c, s) && created_key(s) < me
            })
            .map(|s| s["id"].clone())
            .collect();
        if ahead.is_empty() {
            if let Some(files) = try_locks(c)? {
                return Ok(Some(files));
            }
        }
        let Some(limit) = queue else {
            if ahead.is_empty() {
                bail!("Project, build root or shared environment is busy");
            }
            bail!(
                "Shared environment is busy: {} queued run(s) are ahead",
                ahead.len()
            );
        };
        if cancelled(p) {
            return Ok(None);
        }
        if began.elapsed() >= limit {
            let mut s = raw(id)?;
            s["termination_reason"] = json!("queue_timeout");
            s["queue"] = Value::Null;
            s["waiting"] = json!(false);
            save(p, &s)?;
            bail!(
                "Queue timeout: shared environment still busy after {}s; nothing was started",
                limit.as_secs()
            );
        }
        let blocked_by: Vec<Value> = rows
            .iter()
            .filter(|s| {
                s["id"] != id
                    && matches!(s["status"].as_str(), Some("running" | "cancelling"))
                    && conflicts(c, s)
            })
            .map(|s| s["id"].clone())
            .collect();
        let q = json!({"position": ahead.len() + 1, "ahead": ahead, "blocked_by": blocked_by});
        if shown.as_ref() != Some(&q) {
            let mut s = raw(id)?;
            s["waiting"] = json!(true);
            s["queue"] = q.clone();
            save(p, &s)?;
            shown = Some(q);
        }
        thread::sleep(Duration::from_millis(250));
    }
}
// A signal handler only sets an atomic flag; cleanup runs in normal control flow.
static INTERRUPTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, std::sync::atomic::Ordering::Relaxed);
}
fn install_signals() -> Result<()> {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = interrupt as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            if libc::sigaction(sig, &sa, std::ptr::null_mut()) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
    }
    Ok(())
}
fn cancelled(p: &Path) -> bool {
    INTERRUPTED.load(std::sync::atomic::Ordering::Relaxed) || p.join("cancel").exists()
}
fn group_alive(pid: u32) -> bool {
    let r = unsafe { libc::kill(-(pid as i32), 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}
fn signal_group(pid: u32, sig: i32) {
    unsafe {
        libc::kill(-(pid as i32), sig);
    }
}
// Keep the direct child unreaped during escalation to reserve its PID.
fn stop(child: &mut std::process::Child) -> bool {
    let pid = child.id();
    signal_group(pid, libc::SIGTERM);
    thread::sleep(Duration::from_secs(2));
    signal_group(pid, libc::SIGKILL);
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        let _ = child.try_wait();
        if !group_alive(pid) {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    false
}
fn tmux_task_channel(c: &Project) -> Value {
    match c.data.mailbox() {
        Some((s, _)) => json!(fs::canonicalize(s).unwrap_or_else(|_| PathBuf::from(s))),
        _ => Value::Null,
    }
}
fn initial(c: &Project, name: &str, id: &str) -> Result<Value> {
    Ok(
        json!({"id":id,"task":name,"project":c.module,"build":c.build,"status":"queued","channel":tmux_task_channel(c),"environment":c.environment,"resource_id":c.resource_id,"digest":c.digest,"created":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs(),"created_ns":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos() as u64,"log":dir(id)?.join("output.log"),"pid":std::process::id(),"identity":identity(std::process::id())}),
    )
}
fn verify(c: &Project, expected: &str) -> Result<()> {
    trust::check(c)?;
    if c.digest != expected {
        bail!("Approved digest changed");
    }
    Ok(())
}
fn execute_inner(
    c0: &Project,
    name: &str,
    id: &str,
    expected: &str,
    queue: Option<Duration>,
) -> Result<i32> {
    let p = dir(id)?;
    let Some(_locks) = acquire(c0, &p, id, queue)? else {
        // Cancelled while queued: nothing was started.
        let mut s = raw(id)?;
        s["status"] = json!("cancelled");
        s["termination_reason"] = json!("cancelled");
        s["exit_code"] = Value::Null;
        s["queue"] = Value::Null;
        s["waiting"] = json!(false);
        save(&p, &s)?;
        return Ok(130);
    };
    // A queued run may have waited for hours: re-resolve everything and re-verify the
    // approval against the configuration, profile and scripts as they are now.
    let reloaded;
    let c = if queue.is_some() {
        reloaded = context::load(&c0.module)?;
        &reloaded
    } else {
        c0
    };
    verify(c, expected)?;
    unresolved(c, id, &all()?)?;
    let cmds = runtime::commands(c, name)?;
    let r = runtime::runtime(c)?;
    let docker = matches!(&c.data.runtime, crate::config::RuntimeConfig::Docker { .. });
    let mut s = raw(id)?;
    s["status"] = json!("running");
    s["queue"] = Value::Null;
    s["waiting"] = json!(false);
    // Source state this run verifies; later edits make its result stale.
    s["source_fingerprint"] = json!(crate::evidence::fingerprint(c));
    s["pid"] = json!(std::process::id());
    s["identity"] = json!(identity(std::process::id()));
    save(&p, &s)?;
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(p.join("output.log"))?;
    if c.data.mailbox().is_some() {
        // Preflight failures happen before dispatch: the run is failed, not uncertain.
        let ready = crate::tmux_task::preflight(c)?;
        s["child"] = json!({"tmux_dispatch_intent":true});
        save(&p, &s)?;
        let o = crate::tmux_task::execute(c, ready, &cmds, id, &mut log, || cancelled(&p))?;
        s["status"] = json!(o.status);
        s["exit_code"] = json!(o.exit_code);
        s["termination_reason"] = json!(o.reason);
        if let Some(m) = o.message {
            s["error"] = json!(m);
        }
        if o.status != "uncertain" {
            s["child"] = Value::Null;
        }
        save(&p, &s)?;
        return Ok(cli_code(&s));
    }
    let start = Instant::now();
    let budget = Duration::from_secs(c.data.timeout_seconds);
    let mut result = ("passed", 0);
    for argv in cmds {
        if cancelled(&p) {
            result = ("cancelled", 130);
            break;
        }
        let left = budget.saturating_sub(start.elapsed());
        if left.is_zero() {
            result = ("timeout", 124);
            break;
        }
        let mut a = r.wrap(&argv, left.as_secs().max(1))?;
        let remote = match &c.data.runtime {
            crate::config::RuntimeConfig::Docker { container, .. } => {
                Some(crate::docker_task::Remote::new(container)?)
            }
            _ => None,
        };
        if let Some(ref remote) = remote {
            a = remote.wrap(a);
            s["remote"] = json!({"container":remote.container,"path":remote.path});
        }
        writeln!(log, "$ {:?}", a)?;
        let mut cmd = Command::new(&a[0]);
        cmd.args(&a[1..])
            .current_dir(&c.module)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?)
            .process_group(0);
        s["child"] = json!({"starting":true});
        save(&p, &s)?;
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                s["child"] = Value::Null;
                save(&p, &s)?;
                return Err(e.into());
            }
        };
        s["child"] = json!({"pid":child.id(),"identity":identity(child.id())});
        if let Err(e) = save(&p, &s) {
            stop(&mut child);
            return Err(e);
        }
        loop {
            let cancelled = cancelled(&p);
            if cancelled
                || start.elapsed()
                    >= budget
                        + if docker {
                            Duration::from_secs(10)
                        } else {
                            Duration::ZERO
                        }
            {
                s["status"] = json!("cancelling");
                let _ = save(&p, &s);
                let remote_stopped = remote.as_ref().map(|r| r.cancel()).unwrap_or(true);
                let stopped = stop(&mut child);
                result = if !remote_stopped || !stopped {
                    ("uncertain", 2)
                } else if cancelled {
                    ("cancelled", 130)
                } else {
                    ("timeout", 124)
                };
                break;
            }
            if let Some(exit) = child.try_wait()? {
                if group_alive(child.id()) || remote.as_ref().is_some_and(|r| !r.confirmed()) {
                    result = ("uncertain", 2);
                } else if !exit.success() {
                    result = ("failed", exit.code().unwrap_or(1));
                }
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if result.0 != "passed" {
            break;
        }
        s["child"] = Value::Null;
        s["remote"] = Value::Null;
        save(&p, &s)?;
    }
    s["status"] = json!(result.0);
    // Only a program's own exit status is recorded as exit_code; 124/130/2 here are
    // controller outcomes and are carried by status + termination_reason instead.
    s["exit_code"] = if matches!(result.0, "passed" | "failed") {
        json!(result.1)
    } else {
        Value::Null
    };
    s["termination_reason"] = json!(match result.0 {
        "passed" | "failed" => "exited",
        "timeout" => "timeout",
        "cancelled" => "cancelled",
        _ => "unconfirmed",
    });
    if result.0 != "uncertain" {
        s["child"] = Value::Null;
    }
    save(&p, &s)?;
    Ok(cli_code(&s))
}
/// CLI exit status for a terminal record (transport contract, unchanged since 1.3):
/// passed 0, failed = program status, timeout 124, cancelled 130, otherwise 2.
fn cli_code(s: &Value) -> i32 {
    match s["status"].as_str() {
        Some("passed") => 0,
        Some("failed") => s["exit_code"]
            .as_i64()
            .map(|n| n.clamp(1, 255) as i32)
            .unwrap_or(1),
        Some("timeout") => 124,
        Some("cancelled") => 130,
        _ => 2,
    }
}
// Persist failure while the worker is still alive. A recorded child means
// termination is not proven, so retain a blocking uncertain state.
fn execute(
    c: &Project,
    name: &str,
    id: &str,
    expected: &str,
    queue: Option<Duration>,
) -> Result<i32> {
    let result = install_signals().and_then(|_| execute_inner(c, name, id, expected, queue));
    if let Err(ref error) = result {
        record_failure(id, error);
    }
    result
}
fn record_failure(id: &str, error: &anyhow::Error) {
    if let (Ok(p), Ok(mut s)) = (dir(id), raw(id)) {
        if active(&s) {
            s["status"] = json!(if s["child"].is_null() {
                "failed"
            } else {
                "uncertain"
            });
            s["exit_code"] = json!(2);
            s["queue"] = Value::Null;
            s["waiting"] = json!(false);
            s["error"] = json!(error.to_string());
            if let Err(e) = save(&p, &s) {
                eprintln!("Unable to persist failure: {e:#}");
            }
        }
    }
}
/// A run recorded `uncertain` because the runner's heartbeat went silent may in fact have
/// finished: the runner writes `result.json` into the job's mailbox folder when it does. If
/// that report is for this very run and carries the runner generation recorded in the job's
/// request, adopt it and complete the log from the runner's copy. Anything else (a report for
/// another run or generation, an unreadable one, or one that itself is uncertain) changes
/// nothing. Returns whether the record was resolved.
fn reconcile(id: &str) -> Result<bool> {
    let p = dir(id)?;
    let first = raw(id)?;
    if first["status"] != "uncertain" || first["termination_reason"] != "runner_lost" {
        return Ok(false);
    }
    let Some(channel) = first["channel"].as_str() else {
        return Ok(false);
    };
    let job = Path::new(channel).join(id);
    let (Ok(report), Ok(manifest)) = (
        fs::read_to_string(job.join("result.json")),
        fs::read(job.join("manifest.json")),
    ) else {
        return Ok(false);
    };
    let manifest: Value = serde_json::from_slice(&manifest).unwrap_or_default();
    let (Some(generation), true) = (manifest["generation"].as_str(), manifest["run_id"] == id)
    else {
        return Ok(false);
    };
    let outcome = crate::tmux_task::parse_v2(&report, id, generation, false);
    if outcome.status == "uncertain" {
        return Ok(false);
    }
    // Serialize with `eng recover` and other reconcilers; skip when someone else is at it.
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(p.join("recovery.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(false);
    }
    let mut s = raw(id)?;
    if s["status"] != "uncertain" {
        return Ok(false);
    }
    if let Ok(mut full) = fs::read(job.join("build.log")) {
        full.extend_from_slice(
            b"\n[eng] late result adopted: the runner's heartbeat was lost while the job ran, but the job finished and the runner reported its result (this log is the runner's copy)\n",
        );
        crate::util::atomic_write(&p.join("output.log"), &full, 0o600)?;
    }
    s["status"] = json!(outcome.status);
    s["exit_code"] = json!(outcome.exit_code);
    s["termination_reason"] = json!(outcome.reason);
    s["late_result"] = json!(true);
    s["error"] = json!("result adopted: the runner's heartbeat was lost while the job ran; the job finished and the runner reported it");
    s["child"] = Value::Null;
    save(&p, &s)?;
    Ok(true)
}
/// Resolve every `uncertain / runner_lost` run whose job has meanwhile reported a result.
fn reconcile_pending(rows: &[Value]) {
    for s in rows {
        if s["status"] == "uncertain" && s["termination_reason"] == "runner_lost" {
            if let Some(id) = s["id"].as_str() {
                let _ = reconcile(id);
            }
        }
    }
}
// Conservative recovery: only a remote acknowledgement or a record with no
// spawn intent can be resolved automatically. Never signal an unverified PID.
fn recover(id: &str) -> Result<Value> {
    let p = dir(id)?;
    let f = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(p.join("recovery.lock"))?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("Recovery busy");
    }
    let mut s = state(id)?;
    let stored = raw(id)?;
    if stored["status"] == "queued" && stored["waiting"] != json!(true) {
        bail!("Queued handshake requires manual investigation");
    }
    if s["status"] != "abandoned" && s["status"] != "uncertain" {
        bail!("Run is not recoverable");
    }
    // A live worker may still be persisting state. Do not race it.
    if identity(s["pid"].as_u64().unwrap_or(0) as u32).as_deref() == s["identity"].as_str()
        && s["identity"].is_string()
    {
        bail!("Worker still alive");
    }
    if !s["child"].is_null() || !s["remote"].is_null() {
        bail!("Unconfirmed process or remote work: retain blocking state; manual investigation required");
    }
    s["status"] = json!("recovered");
    s["exit_code"] = json!(2);
    s["recovery"] = json!("No recorded spawn intent");
    save(&p, &s)?;
    Ok(s)
}
/// Human-readable output when stdout is a terminal (JSON otherwise, or with --format json).
static HUMAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn human() -> bool {
    HUMAN.load(std::sync::atomic::Ordering::Relaxed)
}
fn clock(secs: u64) -> String {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        return secs.to_string();
    }
    format!(
        "{:02}-{:02} {:02}:{:02}:{:02}",
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}
fn span(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
    }
}
fn verdict(s: &Value) -> String {
    let code = s["exit_code"].as_i64();
    match s["status"].as_str().unwrap_or("?") {
        "passed" => "PASSED".into(),
        "failed" if code == Some(crate::evidence::EX_UNAVAILABLE) => {
            "BLOCKED (exit 69: a prerequisite is unavailable, e.g. the test device is offline; not a code failure)".into()
        }
        "failed" => format!("FAILED (exit {})", code.unwrap_or(1)),
        "running" => "RUNNING".into(),
        "queued" => match s["queue"]["position"].as_u64() {
            Some(n) => {
                let blocker = s["queue"]["ahead"][0]
                    .as_str()
                    .or(s["queue"]["blocked_by"][0].as_str())
                    .map(|i| format!(", waiting for run {}", &i[..i.len().min(8)]))
                    .unwrap_or_default();
                format!("QUEUED (position {n}{blocker})")
            }
            None => "QUEUED".into(),
        },
        "cancelling" => "CANCELLING".into(),
        "timeout" => "TIMED OUT".into(),
        "cancelled" => "CANCELLED".into(),
        "recovered" => "RECOVERED (not a success)".into(),
        "uncertain" if s["termination_reason"] == "runner_lost" => {
            "UNCERTAIN - the runner's heartbeat was lost; the job may still be running or may have finished. It resolves itself once the runner reports a result; check `eng env status`, then `eng status ID` (or `eng recover ID`)".into()
        }
        "uncertain" | "abandoned" => format!(
            "{} - termination not confirmed; new builds are blocked until checked (eng recover ID)",
            s["status"].as_str().unwrap_or("").to_uppercase()
        ),
        other => other.to_uppercase(),
    }
}
fn summary(s: &Value) -> String {
    let id = s["id"].as_str().unwrap_or("");
    let created = s["created"].as_u64().unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let updated = id_dir_mtime(id).unwrap_or(now);
    let timing = if active(s) {
        format!(
            "started {}, running for {}",
            clock(created),
            span(now.saturating_sub(created))
        )
    } else {
        format!(
            "started {}, took {}",
            clock(created),
            span(updated.saturating_sub(created))
        )
    };
    let env = s["environment"]
        .as_str()
        .map(|e| format!("  (environment {e})"))
        .unwrap_or_default();
    let mut out = format!(
        "{}  {}\n  run      {}  ({})\n  time     {}\n  project  {}{}\n  log      {}",
        s["task"].as_str().unwrap_or("?"),
        verdict(s),
        &id[..id.len().min(8)],
        id,
        timing,
        crate::util::tilde(Path::new(s["project"].as_str().unwrap_or(""))),
        env,
        s["log"].as_str().unwrap_or("")
    );
    if let Some(e) = s["error"].as_str() {
        out.push_str(&format!("\n  error    {e}"));
    }
    out
}
fn id_dir_mtime(id: &str) -> Option<u64> {
    fs::metadata(dir(id).ok()?.join("state.json"))
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}
fn tail_lines(s: &Value, tail: usize) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if tail == 0 {
        return Ok(out);
    }
    if let Some(p) = s["log"].as_str() {
        if let Ok(mut f) = File::open(p) {
            let n = f.metadata()?.len();
            f.seek(SeekFrom::Start(n.saturating_sub(65536)))?;
            let mut b = Vec::new();
            f.take(65536).read_to_end(&mut b)?;
            let text = String::from_utf8_lossy(&b);
            let lines: Vec<_> = text.lines().collect();
            out = lines[lines.len().saturating_sub(tail.min(500))..]
                .iter()
                .map(|l| l.to_string())
                .collect();
        }
    }
    Ok(out)
}
fn emit(s: &Value, tail: usize) -> Result<()> {
    if crate::util::envelope() {
        let mut data = s.clone();
        data["log_tail"] = json!(tail_lines(s, tail)?);
        return crate::util::print_json(&data);
    }
    if human() {
        println!("{}", summary(s));
        if tail > 0 {
            println!("  --- last {} log lines ---", tail.min(500));
        }
    } else {
        println!("{}", serde_json::to_string(s)?);
    }
    if tail > 0 {
        if let Some(p) = s["log"].as_str() {
            if let Ok(mut f) = File::open(p) {
                let n = f.metadata()?.len();
                f.seek(SeekFrom::Start(n.saturating_sub(65536)))?;
                let mut b = Vec::new();
                f.take(65536).read_to_end(&mut b)?;
                let text = String::from_utf8_lossy(&b);
                let lines: Vec<_> = text.lines().collect();
                for l in &lines[lines.len().saturating_sub(tail.min(500))..] {
                    println!("{l}");
                }
            }
        }
    }
    Ok(())
}
/// Stream a run's log from a byte offset until the run is terminal and the log is drained.
/// Ctrl-C ends the viewer only; the run continues. Exit status follows `cli_code`.
fn follow(id: &str, tail: usize) -> Result<i32> {
    let path = dir(id)?.join("output.log");
    let mut out = std::io::stdout().lock();
    // Start with the last `tail` lines of what exists so far.
    let mut offset = match fs::read(&path) {
        Ok(b) => {
            let text = String::from_utf8_lossy(&b);
            let lines: Vec<&str> = text.lines().collect();
            if tail > 0 {
                for l in &lines[lines.len().saturating_sub(tail)..] {
                    writeln!(out, "{l}")?;
                }
            }
            b.len() as u64
        }
        Err(_) => 0,
    };
    loop {
        // Read state before draining, so output written before termination is never lost.
        let s = state(id)?;
        if let Ok(mut f) = File::open(&path) {
            f.seek(SeekFrom::Start(offset))?;
            offset += std::io::copy(&mut f, &mut out)?;
            out.flush()?;
        }
        if !active(&s) {
            drop(out);
            if human() {
                eprintln!(
                    "--- {} {} ---",
                    s["task"].as_str().unwrap_or("?"),
                    verdict(&s)
                );
            } else {
                crate::util::print_json(&s)?;
            }
            return Ok(cli_code(&s));
        }
        thread::sleep(Duration::from_millis(250));
    }
}
/// How long a run may wait in the queue. `start` queues by default (the caller already
/// returned); `run` fails at once when busy unless `--queue` or `--queue-timeout N` is given.
fn queue_wait(action: &str, args: &[String]) -> Result<Option<Duration>> {
    if args.iter().any(|a| a == "--no-queue") {
        return Ok(None);
    }
    let explicit = opt(args, "--queue-timeout")
        .map(str::parse::<u64>)
        .transpose()?;
    let on = explicit.is_some()
        || args.iter().any(|a| a == "--queue")
        || matches!(action, "start" | "worker");
    Ok(on.then(|| Duration::from_secs(explicit.unwrap_or(QUEUE_DEFAULT_SECS))))
}
fn opt<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].as_str())
}
/// Verification evidence of the project at `project`: which configured tasks cover the
/// current code. Runs given up on as lost whose job reported meanwhile are resolved first.
pub fn evidence_value(project: &Path) -> Result<Value> {
    let c = context::load(project)?;
    let mut runs: Vec<Value> = all()?
        .into_iter()
        .filter(|s| s["project"] == json!(c.module))
        .collect();
    if runs
        .iter()
        .any(|s| s["status"] == "uncertain" && s["termination_reason"] == "runner_lost")
    {
        reconcile_pending(&runs);
        runs = all()?
            .into_iter()
            .filter(|s| s["project"] == json!(c.module))
            .collect();
    }
    Ok(crate::evidence::evaluate(&c, &runs))
}

/// `eng evidence [--format json]`: which configured task results cover the current code.
pub fn evidence(project: &Path, args: &[String]) -> Result<i32> {
    let e = evidence_value(project)?;
    if crate::util::json_format(args) || unsafe { libc::isatty(1) } != 1 {
        crate::util::print_json(&e)?;
    } else {
        println!(
            "Verification of the current code: {}",
            e["verdict"]
                .as_str()
                .unwrap_or("?")
                .to_uppercase()
                .replace('_', " ")
        );
        if let Some(t) = e["tasks"].as_object() {
            for (name, r) in t {
                let run = r["run_id"]
                    .as_str()
                    .map(|i| format!("  run {}", &i[..i.len().min(8)]))
                    .unwrap_or_default();
                let needs = r["unmet"]
                    .as_array()
                    .map(|u| {
                        let names: Vec<&str> = u.iter().filter_map(Value::as_str).collect();
                        format!("  (needs {} verified on this code first)", names.join(", "))
                    })
                    .unwrap_or_default();
                let report = if r["report_only"] == json!(true) {
                    "  [report only: not part of the verdict]"
                } else {
                    ""
                };
                println!(
                    "  {name:<10} {:<14}{run}{needs}{report}",
                    r["state"].as_str().unwrap_or("?").replace('_', " ")
                );
            }
        }
        println!("  ({})", e["note"].as_str().unwrap_or(""));
    }
    Ok(0)
}
/// Current project's module path, if the caller is inside a configured project.
fn scope(project: &Path) -> Option<Value> {
    context::locate(project).ok().map(|(_, m, _)| json!(m))
}
/// Resolve a full ID, `latest` (current project) or a unique lowercase hex prefix (>= 8).
fn select(project: &Path, sel: &str) -> Result<String> {
    if sel.len() == 32 {
        dir(sel)?;
        return Ok(sel.to_owned());
    }
    let scope = scope(project);
    let rows: Vec<Value> = all()?
        .into_iter()
        .filter(|s| scope.as_ref().is_none_or(|m| &s["project"] == m))
        .collect();
    if sel == "latest" {
        return rows
            .first()
            .and_then(|s| s["id"].as_str())
            .map(str::to_owned)
            .context("No runs for this project");
    }
    if sel.len() < 8
        || !sel
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        bail!("Invalid run selector {sel:?}: use a full ID, 'latest' or a lowercase hex prefix of at least 8 characters");
    }
    let hits: Vec<&str> = rows
        .iter()
        .filter_map(|s| s["id"].as_str())
        .filter(|id| id.starts_with(sel))
        .collect();
    match hits.len() {
        1 => Ok(hits[0].to_owned()),
        0 => bail!(
            "No run matches {sel}{}",
            if scope.is_some() {
                " in this project"
            } else {
                ""
            }
        ),
        _ => bail!("Ambiguous run prefix {sel}: {}", hits.join(", ")),
    }
}
pub fn dispatch(action: &str, project: &Path, args: &[String]) -> Result<i32> {
    // Machine clients (Pi, scripts) get JSON because their stdout is a pipe.
    HUMAN.store(
        action != "worker"
            && crate::util::opt(args, "--format") != Some("json")
            && unsafe { libc::isatty(1) } == 1,
        std::sync::atomic::Ordering::Relaxed,
    );
    let selected;
    let name = match action {
        "status" | "log" | "cancel" | "wait" | "recover" => {
            selected = select(
                project,
                args.first()
                    .map(String::as_str)
                    .filter(|a| !a.starts_with("--"))
                    .unwrap_or("latest"),
            )?;
            selected.as_str()
        }
        _ => args.first().map(String::as_str).unwrap_or(""),
    };
    let tail = opt(args, "--tail")
        .map(str::parse::<usize>)
        .transpose()?
        .unwrap_or(if action == "log" { 80 } else { 0 });
    match action {
        "recover" => {
            if reconcile(name)? {
                emit(&state(name)?, tail)?;
                return Ok(0);
            }
            emit(&recover(name)?, 0)?;
            Ok(0)
        }
        "list" => {
            let limit = opt(args, "--limit")
                .map(str::parse::<usize>)
                .transpose()?
                .unwrap_or(20);
            let scope = if args.iter().any(|a| a == "--all") {
                None
            } else {
                scope(project)
            };
            let wanted: Vec<&str> = [
                ("--running", &["running", "queued", "cancelling"][..]),
                ("--failed", &["failed"]),
                ("--passed", &["passed"]),
            ]
            .iter()
            .filter(|(f, _)| args.iter().any(|a| a == f))
            .flat_map(|x| x.1.iter().copied())
            .collect();
            let rows: Vec<Value> = all()?
                .into_iter()
                .filter(|s| scope.as_ref().is_none_or(|m| &s["project"] == m))
                .filter(|s| {
                    wanted.is_empty() || wanted.contains(&s["status"].as_str().unwrap_or(""))
                })
                .take(limit)
                .collect();
            if human() {
                if rows.is_empty() {
                    println!(
                        "No runs{}.",
                        if scope.is_some() {
                            " for this project (use --all for every project)"
                        } else {
                            ""
                        }
                    );
                }
                for (i, r) in rows.iter().enumerate() {
                    if i == 0 {
                        println!(
                            "{:<9} {:<10} {:<18} {:<15} PROJECT",
                            "RUN", "TASK", "STATUS", "STARTED"
                        );
                    }
                    let st = match r["status"].as_str().unwrap_or("?") {
                        "failed" => {
                            format!("failed (exit {})", r["exit_code"].as_i64().unwrap_or(1))
                        }
                        o => o.to_owned(),
                    };
                    println!(
                        "{:<9} {:<10} {:<18} {:<15} {}",
                        &r["id"].as_str().unwrap_or("")
                            [..8.min(r["id"].as_str().unwrap_or("").len())],
                        r["task"].as_str().unwrap_or("?"),
                        st,
                        clock(r["created"].as_u64().unwrap_or(0)),
                        Path::new(r["project"].as_str().unwrap_or(""))
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    );
                }
            } else {
                crate::util::print_json(&json!(rows))?;
            }
            Ok(0)
        }
        "log" if args.iter().any(|a| a == "--follow" || a == "-f") => follow(
            name,
            opt(args, "--tail")
                .map(str::parse::<usize>)
                .transpose()?
                .unwrap_or(20),
        ),
        "status" | "log" => {
            let _ = reconcile(name);
            emit(&state(name)?, tail)?;
            Ok(0)
        }
        "cancel" => {
            let s = state(name)?;
            if active(&s) {
                File::create(dir(name)?.join("cancel"))?;
            } else if s["status"] == "abandoned" || s["status"] == "uncertain" {
                bail!("Manual recovery required; no unverified PID will be signalled");
            }
            emit(&s, 0)?;
            Ok(0)
        }
        "wait" => {
            let _ = reconcile(name);
            let start = Instant::now();
            let timeout = opt(args, "--timeout").map(str::parse::<u64>).transpose()?;
            loop {
                let s = state(name)?;
                if !active(&s) {
                    emit(&s, tail)?;
                    return Ok(cli_code(&s));
                }
                if timeout.is_some_and(|t| start.elapsed().as_secs() >= t) {
                    // A client deadline is not a task outcome: report pending (exit 3).
                    let mut s = s;
                    s["pending"] = json!(true);
                    emit(&s, tail)?;
                    return Ok(3);
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        "run" | "start" | "worker" => {
            let queue = queue_wait(action, args)?;
            let c = context::load(project)?;
            let expected = opt(args, "--expected-digest").unwrap_or(&c.digest);
            verify(&c, expected)?;
            runtime::commands(&c, name)?;
            if action == "worker" {
                let id = opt(args, "--run-id").context("missing run ID")?;
                let p = dir(id)?;
                for _ in 0..100 {
                    if p.join("ready").exists() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                if !p.join("ready").exists() {
                    bail!("worker handshake failed");
                }
                let registered = raw(id)?;
                if registered["pid"] != json!(std::process::id())
                    || registered["task"] != name
                    || registered["project"] != json!(c.module)
                    || registered["status"] != "queued"
                {
                    bail!("worker registration mismatch");
                }
                return execute(&c, name, id, expected, queue);
            }
            let id = uuid::Uuid::new_v4().simple().to_string();
            let p = dir(&id)?;
            mkdir(&p)?;
            let mut s = initial(&c, name, &id)?;
            save(&p, &s)?;
            if action == "start" {
                let log = File::create(p.join("worker.log"))?;
                let mut cmd = Command::new(std::env::current_exe()?);
                cmd.arg("--project")
                    .arg(&c.module)
                    .args([
                        "worker",
                        name,
                        "--run-id",
                        &id,
                        "--expected-digest",
                        expected,
                    ])
                    .args(match queue {
                        Some(q) => vec!["--queue-timeout".to_owned(), q.as_secs().to_string()],
                        None => vec!["--no-queue".to_owned()],
                    })
                    .stdin(Stdio::null())
                    .stdout(log.try_clone()?)
                    .stderr(log)
                    .process_group(0);
                let child = match cmd.spawn() {
                    Ok(child) => child,
                    Err(e) => {
                        let e = anyhow::Error::from(e);
                        record_failure(&id, &e);
                        return Err(e);
                    }
                };
                s["pid"] = json!(child.id());
                s["identity"] = json!(identity(child.id()));
                save(&p, &s)?;
                File::create(p.join("ready"))?;
                if args.iter().any(|a| a == "--follow" || a == "-f") {
                    eprintln!("Started {name} as run {id}; following its log (Ctrl-C stops following, not the task).");
                    return follow(&id, 0);
                }
                emit(&s, 0)?;
                Ok(0)
            } else {
                let result = execute(&c, name, &id, expected, queue);
                emit(&state(&id)?, tail)?;
                result
            }
        }
        _ => bail!("Unknown task action"),
    }
}

/// `eng history clean [--keep N] [--all] [--dry-run] [--yes]`: delete finished runs,
/// keeping the newest N per project. Active, abandoned and uncertain runs are never
/// removed. Each candidate is re-checked under a maintenance lock before deletion.
pub fn history(project: &Path, args: &[String]) -> Result<i32> {
    if args.first().map(String::as_str) != Some("clean") {
        bail!("Expected: eng history clean [--keep N] [--all] [--dry-run] [--yes]");
    }
    const REMOVABLE: &[&str] = &["passed", "failed", "timeout", "cancelled", "recovered"];
    let keep = opt(args, "--keep")
        .map(str::parse::<usize>)
        .transpose()?
        .unwrap_or(20);
    let dry = args.iter().any(|a| a == "--dry-run");
    let scope = if args.iter().any(|a| a == "--all") {
        None
    } else {
        scope(project)
    };
    let base = root()?.parent().context("state root")?.join("locks");
    mkdir(&base)?;
    let lock = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(base.join("history-maintenance"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        bail!("Another history maintenance is running");
    }
    // all() is newest first; keep the first `keep` runs of each project.
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut doomed = Vec::new();
    for s in all()? {
        let project_key = s["project"].as_str().unwrap_or("").to_owned();
        if scope.as_ref().is_some_and(|m| &s["project"] != m) {
            continue;
        }
        let n = seen.entry(project_key).or_insert(0);
        *n += 1;
        if *n > keep && REMOVABLE.contains(&s["status"].as_str().unwrap_or("")) {
            doomed.push(s);
        }
    }
    let size = |p: &Path| -> u64 {
        fs::read_dir(p)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| e.metadata().ok())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0)
    };
    let bytes: u64 = doomed
        .iter()
        .filter_map(|s| s["id"].as_str())
        .filter_map(|id| dir(id).ok())
        .map(|p| size(&p))
        .sum();
    println!(
        "{} finished run(s) to remove ({:.1} MiB), keeping the newest {keep} per project{}.",
        doomed.len(),
        bytes as f64 / 1048576.0,
        if scope.is_some() {
            " (this project only; --all for every project)"
        } else {
            ""
        }
    );
    if dry || doomed.is_empty() {
        if dry {
            for s in &doomed {
                println!(
                    "  {}  {:<10} {}",
                    &s["id"].as_str().unwrap_or("")[..8],
                    s["task"].as_str().unwrap_or(""),
                    s["status"].as_str().unwrap_or("")
                );
            }
            println!("(dry run: nothing removed)");
        }
        return Ok(0);
    }
    if !args.iter().any(|a| a == "--yes") {
        if !crate::util::interactive() {
            bail!("confirmation required: re-run with --yes (or --dry-run to preview)");
        }
        eprint!("Remove them? [y/N] ");
        let mut a = String::new();
        std::io::stdin().read_line(&mut a)?;
        if !a.trim().eq_ignore_ascii_case("y") {
            println!("Nothing removed.");
            return Ok(1);
        }
    }
    let mut removed = 0;
    for s in doomed {
        let Some(id) = s["id"].as_str() else { continue };
        // Re-check under the lock: never delete a run that is (again) not terminal.
        let Ok(now) = state(id) else { continue };
        if !REMOVABLE.contains(&now["status"].as_str().unwrap_or("")) {
            continue;
        }
        // The runner's mailbox copy of the job, if any, has a result and is inert.
        if let Some(ch) = now["channel"].as_str() {
            let job = Path::new(ch).join(id);
            if job.join("result").exists() || job.join("result.json").exists() {
                let _ = fs::remove_dir_all(job);
            }
        }
        fs::remove_dir_all(dir(id)?)?;
        removed += 1;
    }
    println!("Removed {removed} run(s).");
    Ok(0)
}
