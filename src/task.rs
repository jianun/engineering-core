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
    rows.sort_by_key(|s| std::cmp::Reverse(s["created"].as_u64().unwrap_or(0)));
    Ok(rows)
}
fn locks(c: &Project) -> Result<Vec<File>> {
    let base = root()?.parent().unwrap().join("locks");
    mkdir(&base)?;
    let mut keys = vec![&c.module, &c.build];
    keys.sort();
    keys.dedup();
    let mut files = Vec::new();
    for k in keys {
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(base.join(context::digest(
                k.to_str().context("non UTF-8 path")?.as_bytes(),
            )))?;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("Project or build root is busy");
        }
        files.push(f);
    }
    Ok(files)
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
fn initial(c: &Project, name: &str, id: &str) -> Result<Value> {
    Ok(
        json!({"id":id,"task":name,"project":c.module,"build":c.build,"status":"queued","created":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs(),"log":dir(id)?.join("output.log"),"pid":std::process::id(),"identity":identity(std::process::id())}),
    )
}
fn verify(c: &Project, expected: &str) -> Result<()> {
    trust::check(c)?;
    if c.digest != expected {
        bail!("Approved digest changed");
    }
    Ok(())
}
fn execute_inner(c: &Project, name: &str, id: &str, expected: &str) -> Result<i32> {
    let p = dir(id)?;
    let _locks = locks(c)?;
    verify(c, expected)?;
    for s in all()? {
        if s["id"] != id
            && (s["project"] == json!(c.module) || s["build"] == json!(c.build))
            && (s["status"] == "abandoned" || s["status"] == "uncertain")
        {
            bail!("Unresolved run {}; inspect before reuse", s["id"]);
        }
    }
    let cmds = runtime::commands(c, name)?;
    let r = runtime::runtime(c)?;
    let docker = matches!(&c.data.runtime, crate::config::RuntimeConfig::Docker { .. });
    let mut s = raw(id)?;
    s["status"] = json!("running");
    s["pid"] = json!(std::process::id());
    s["identity"] = json!(identity(std::process::id()));
    save(&p, &s)?;
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(p.join("output.log"))?;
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
    s["exit_code"] = json!(result.1);
    if result.0 != "uncertain" {
        s["child"] = Value::Null;
    }
    save(&p, &s)?;
    Ok(result.1)
}
// Persist failure while the worker is still alive. A recorded child means
// termination is not proven, so retain a blocking uncertain state.
fn execute(c: &Project, name: &str, id: &str, expected: &str) -> Result<i32> {
    let result = install_signals().and_then(|_| execute_inner(c, name, id, expected));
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
            s["error"] = json!(error.to_string());
            if let Err(e) = save(&p, &s) {
                eprintln!("Unable to persist failure: {e:#}");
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
    if raw(id)?["status"] == "queued" {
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
fn emit(s: &Value, tail: usize) -> Result<()> {
    println!("{}", serde_json::to_string(s)?);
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
fn opt<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].as_str())
}
pub fn dispatch(action: &str, project: &Path, args: &[String]) -> Result<i32> {
    let name = args.first().map(String::as_str).unwrap_or("");
    let tail = opt(args, "--tail")
        .map(str::parse::<usize>)
        .transpose()?
        .unwrap_or(if action == "log" { 80 } else { 0 });
    match action {
        "recover" => {
            emit(&recover(name)?, 0)?;
            Ok(0)
        }
        "list" => {
            let limit = opt(args, "--limit")
                .map(str::parse::<usize>)
                .transpose()?
                .unwrap_or(20);
            println!(
                "{}",
                serde_json::to_string(&all()?.into_iter().take(limit).collect::<Vec<_>>())?
            );
            Ok(0)
        }
        "status" | "log" => {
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
            let start = Instant::now();
            let timeout = opt(args, "--timeout").map(str::parse::<u64>).transpose()?;
            loop {
                let s = state(name)?;
                if !active(&s) {
                    emit(&s, tail)?;
                    return Ok(s["exit_code"].as_i64().unwrap_or(1) as i32);
                }
                if timeout.is_some_and(|t| start.elapsed().as_secs() >= t) {
                    emit(&s, tail)?;
                    return Ok(3);
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        "run" | "start" | "worker" => {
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
                return execute(&c, name, id, expected);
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
                emit(&s, 0)?;
                Ok(0)
            } else {
                let result = execute(&c, name, &id, expected);
                emit(&state(&id)?, tail)?;
                result
            }
        }
        _ => bail!("Unknown task action"),
    }
}
