//! File mailbox transport. Never inject keystrokes into an interactive shell.
use crate::{config::RuntimeConfig, context::Context as Project, runtime::quote};
use anyhow::{bail, Context, Result};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::Command,
    thread,
    time::{Duration, Instant},
};
fn channel(c: &Project) -> Result<(PathBuf, String, String)> {
    if let Some((shared, workdir)) = c.data.mailbox() {
        let target = match &c.data.runtime {
            RuntimeConfig::Tmux { target, .. } => target.clone(),
            _ => String::new(),
        };
        Ok((
            PathBuf::from(shared).canonicalize()?,
            target,
            workdir.into(),
        ))
    } else {
        bail!("not a persistent runtime")
    }
}
pub fn doctor(c: &Project) -> Result<()> {
    if c.data.mailbox().is_none() {
        return Ok(());
    }
    // A registered environment must still be the same, running container.
    if let Some(p) = &c.profile {
        crate::registry::verify_container(p)?;
    }
    let (dir, target, _) = channel(c)?;
    if !target.is_empty() {
        let o = Command::new("tmux")
            .args(["display-message", "-p", "-t", &target, "#{pane_id}"])
            .output()?;
        if !o.status.success() {
            bail!("Tmux pane unavailable");
        }
    }
    let ready = fs::read_to_string(dir.join("ready")).with_context(|| match &c.environment {
        Some(n) => {
            format!("Runner for environment {n} is not running; reattach with `eng env attach {n}`")
        }
        None => "Runner not running: start engineering-runner.sh in the terminal where your build setup (envsetup/lunch) is done".into(),
    })?;
    if ready.trim().is_empty() {
        bail!("invalid runner registration");
    }
    // A quiet heartbeat alone proves nothing (a heavy build starves it); the runner's lock does.
    let age = fs::metadata(dir.join("heartbeat"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok());
    match judge(age, runner_lock_held(&dir), lost_fallback()) {
        Judgement::Alive => Ok(()),
        Judgement::Unsure => bail!("runner heartbeat is quiet and its lock cannot be checked; the runner may be busy or gone"),
        Judgement::Lost => match &c.environment {
            Some(n) => bail!("Runner for environment {n} is gone (its heartbeat is quiet and its lock is free); reattach with `eng env attach {n}`"),
            None => bail!("runner is gone (its heartbeat is quiet and its lock is free); start it again in the terminal where your build setup (envsetup/lunch) is done"),
        },
    }
}
/// Heartbeat silence after which the host starts to doubt the runner and checks its lock.
const HEARTBEAT_QUIET: Duration = Duration::from_secs(5);
/// Silence after which a runner whose lock cannot be checked counts as lost (override with
/// ENG_RUNNER_LOST_SECS). The lock is the reliable signal. The heartbeat alone is not: a heavy
/// build can starve the runner's heartbeat for tens of seconds while the runner is alive.
fn lost_fallback() -> Duration {
    Duration::from_secs(
        std::env::var("ENG_RUNNER_LOST_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60),
    )
}

/// Whether a runner holds `runner.lock`: it takes the lock when it starts and keeps it for its
/// whole life, and its jobs do not inherit it. `None` when the lock file cannot be checked.
/// The probe takes a shared lock for an instant, so it is only used when the heartbeat is quiet.
pub fn runner_lock_held(dir: &std::path::Path) -> Option<bool> {
    use std::os::fd::AsRawFd;
    let f = fs::File::open(dir.join("runner.lock")).ok()?;
    let fd = f.as_raw_fd();
    if unsafe { libc::flock(fd, libc::LOCK_SH | libc::LOCK_NB) } == 0 {
        unsafe { libc::flock(fd, libc::LOCK_UN) };
        return Some(false);
    }
    (std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)).then_some(true)
}

#[derive(Debug, PartialEq)]
pub enum Judgement {
    Alive,
    Lost,
    Unsure,
}
/// Is the runner alive? `silent`: time since its last heartbeat (`None`: no heartbeat file).
/// `lock`: whether its lock is held (`None`: cannot be checked).
pub fn judge(silent: Option<Duration>, lock: Option<bool>, fallback: Duration) -> Judgement {
    match (silent, lock) {
        (Some(s), _) if s <= HEARTBEAT_QUIET => Judgement::Alive,
        (_, Some(true)) => Judgement::Alive,
        (_, Some(false)) => Judgement::Lost,
        (Some(s), None) if s <= fallback => Judgement::Unsure,
        _ => Judgement::Lost,
    }
}

/// Terminal outcome of a mailbox run. `exit_code` is the program's real status, or
/// `None` when the runner (not the program) ended it.
pub struct Outcome {
    pub status: &'static str,
    pub exit_code: Option<i32>,
    pub reason: &'static str,
    pub message: Option<String>,
}
impl Outcome {
    fn new(
        status: &'static str,
        exit_code: Option<i32>,
        reason: &'static str,
        message: Option<String>,
    ) -> Self {
        Self {
            status,
            exit_code,
            reason,
            message,
        }
    }
}

/// Protocol advertised by the runner: `protocol` file (v2+), absent for legacy v1 runners.
fn protocol(dir: &std::path::Path) -> u32 {
    fs::read_to_string(dir.join("protocol"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(1)
}

/// Runner generation, which must match the one verified by `eng env attach` (if recorded).
fn generation(c: &Project, dir: &std::path::Path) -> Result<String> {
    let g = fs::read_to_string(dir.join("generation"))
        .unwrap_or_default()
        .trim()
        .to_owned();
    if g.is_empty() || !g.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        bail!("runner did not publish a valid generation; restart it (eng env attach)");
    }
    if let Some(name) = &c.environment {
        let state = crate::util::state_dir()?
            .join("environments")
            .join(format!("{name}.json"));
        if let Ok(raw) = fs::read(&state) {
            let v: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
            if let Some(expected) = v["generation"].as_str() {
                if expected != g {
                    bail!("runner for environment {name} was restarted outside `eng env attach` (generation changed); re-run `eng env attach {name}`");
                }
            }
        }
    }
    Ok(g)
}

fn publish_v2(
    c: &Project,
    run: &std::path::Path,
    cmds: &[Vec<String>],
    id: &str,
    workdir: &str,
    generation: &str,
) -> Result<()> {
    if workdir.contains(['\n', '\0']) {
        bail!("runtime working directory contains a newline or NUL");
    }
    for (i, argv) in cmds.iter().enumerate() {
        let mut bytes = Vec::new();
        for a in argv {
            if a.contains('\0') {
                bail!("command argument contains NUL");
            }
            bytes.extend_from_slice(a.as_bytes());
            bytes.push(0);
        }
        fs::write(run.join(format!("argv.{i}")), bytes)?;
    }
    // Audit copy of the full request; the runner reads only `request` and argv files.
    let manifest = serde_json::json!({"protocol": 2, "run_id": id, "generation": generation, "digest": c.digest,
        "cwd": workdir, "commands": cmds, "timeout_seconds": c.data.timeout_seconds, "resource_id": c.resource_id});
    fs::write(
        run.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    let request = format!(
        "protocol=2\ngeneration={generation}\ntimeout={}\ncwd={workdir}\ncommands={}\n",
        c.data.timeout_seconds,
        cmds.len()
    );
    fs::write(run.join("request.tmp"), request)?;
    fs::rename(run.join("request.tmp"), run.join("request"))?;
    Ok(())
}

fn publish_v1(
    c: &Project,
    run: &std::path::Path,
    cmds: &[Vec<String>],
    id: &str,
    workdir: &str,
) -> Result<()> {
    let mut script = format!("#!/usr/bin/env bash\nset -e\ncd -- {}\n", quote(workdir));
    for argv in cmds {
        script.push_str(&argv.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" "));
        script.push('\n');
    }
    fs::write(run.join("command.sh"), script)?;
    fs::write(run.join("timeout"), c.data.timeout_seconds.to_string())?;
    fs::write(run.join("request.tmp"), id)?;
    fs::rename(run.join("request.tmp"), run.join("request"))?;
    Ok(())
}

pub(crate) fn parse_v2(raw: &str, id: &str, generation: &str, user_cancel: bool) -> Outcome {
    let v: serde_json::Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => {
            return Outcome::new(
                "uncertain",
                None,
                "unconfirmed",
                Some("unreadable runner result".into()),
            )
        }
    };
    if v["run_id"] != id || v["generation"] != generation {
        return Outcome::new(
            "uncertain",
            None,
            "unconfirmed",
            Some("runner result does not match this run".into()),
        );
    }
    let code = v["exit_code"].as_i64().map(|n| n as i32);
    let message = v["message"]
        .as_str()
        .filter(|m| !m.is_empty())
        .map(str::to_owned);
    match (v["termination"].as_str(), code) {
        (Some("exited"), Some(0)) => Outcome::new("passed", Some(0), "exited", None),
        (Some("exited"), Some(n)) => Outcome::new("failed", Some(n), "exited", None),
        (Some("timeout"), _) => Outcome::new("timeout", None, "timeout", None),
        // The host also requests cancellation when its own deadline passes.
        (Some("cancelled"), _) => {
            if user_cancel {
                Outcome::new("cancelled", None, "cancelled", message)
            } else {
                Outcome::new("timeout", None, "timeout", message)
            }
        }
        (Some("rejected"), _) => Outcome::new("failed", None, "rejected", message),
        (Some("orphaned"), _) => Outcome::new("uncertain", code, "orphaned", message),
        _ => Outcome::new(
            "uncertain",
            None,
            "unconfirmed",
            Some("unknown runner result".into()),
        ),
    }
}

fn parse_v1(raw: &str, user_cancel: bool) -> Result<Outcome> {
    // Legacy runners overload 124/125/130; a real program exit with those codes is ambiguous.
    let code: i32 = raw.trim().parse()?;
    Ok(match code {
        0 => Outcome::new("passed", Some(0), "exited", None),
        124 => Outcome::new("timeout", None, "timeout", None),
        130 if user_cancel => Outcome::new("cancelled", None, "cancelled", None),
        125 => Outcome::new("uncertain", None, "orphaned", None),
        n if (1..=255).contains(&n) => Outcome::new("failed", Some(n), "exited", None),
        _ => Outcome::new("uncertain", None, "unconfirmed", None),
    })
}

/// Checks that must pass before anything is dispatched. Failing here means nothing ran.
pub struct Ready {
    dir: PathBuf,
    workdir: String,
    gen: Option<String>,
}
pub fn preflight(c: &Project) -> Result<Ready> {
    doctor(c)?;
    let (dir, _, workdir) = channel(c)?;
    let gen = if protocol(&dir) >= 2 {
        Some(generation(c, &dir)?)
    } else {
        None
    };
    Ok(Ready { dir, workdir, gen })
}

pub fn execute(
    c: &Project,
    ready: Ready,
    cmds: &[Vec<String>],
    id: &str,
    log: &mut impl Write,
    cancelled: impl Fn() -> bool,
) -> Result<Outcome> {
    let Ready { dir, workdir, gen } = ready;
    let run = dir.join(id);
    fs::create_dir(&run)?;
    match &gen {
        Some(g) => publish_v2(c, &run, cmds, id, &workdir, g)?,
        None => publish_v1(c, &run, cmds, id, &workdir)?,
    }
    let start = Instant::now();
    let budget = Duration::from_secs(c.data.timeout_seconds);
    let mut offset = 0;
    let mut stop_at = None;
    let mut user_cancel = false;
    let mut probed: Option<Instant> = None;
    let mut noted = false;
    let result_file = run.join(if gen.is_some() {
        "result.json"
    } else {
        "result"
    });
    loop {
        if let Ok(mut f) = fs::File::open(run.join("build.log")) {
            use std::io::{Seek, SeekFrom};
            f.seek(SeekFrom::Start(offset))?;
            let n = std::io::copy(&mut Read::by_ref(&mut f).take(1024 * 1024), log)?;
            offset += n;
            log.flush()?;
        }
        if let Ok(raw) = fs::read_to_string(&result_file) {
            if fs::metadata(run.join("build.log"))
                .map(|m| m.len() > offset)
                .unwrap_or(false)
            {
                continue;
            }
            let outcome = match &gen {
                Some(g) => parse_v2(&raw, id, g, user_cancel),
                None => parse_v1(&raw, user_cancel)?,
            };
            if let Some(m) = &outcome.message {
                writeln!(log, "[eng] runner: {} ({m})", outcome.reason)?;
            }
            return Ok(outcome);
        }
        if stop_at.is_none() && (cancelled() || start.elapsed() >= budget) {
            user_cancel = cancelled();
            fs::write(run.join("cancel"), b"")?;
            stop_at = Some(Instant::now());
        }
        // The runner touches its heartbeat at least every 0.2 s, also while a job runs. A quiet
        // heartbeat alone proves nothing (a heavy build can starve it); the runner's lock does.
        let quiet = fs::metadata(dir.join("heartbeat"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok());
        if start.elapsed() > HEARTBEAT_QUIET
            && !result_file.exists()
            && quiet.is_none_or(|q| q > HEARTBEAT_QUIET)
            && probed.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(1))
        {
            probed = Some(Instant::now());
            let lock = runner_lock_held(&dir);
            let silent_for = quiet.map_or("no heartbeat file".to_owned(), |q| {
                format!("silent for {}s", q.as_secs())
            });
            match judge(quiet, lock, lost_fallback()) {
                Judgement::Alive => {
                    if !noted {
                        noted = true;
                        writeln!(log, "[eng] runner heartbeat is quiet ({silent_for}) but the runner is alive (its lock is held); it is busy or starved. Still waiting")?;
                    }
                }
                Judgement::Unsure => {}
                Judgement::Lost => {
                    let why = match lock {
                        Some(false) => "its lock is free",
                        _ => "its lock could not be checked",
                    };
                    // Withdraw an unclaimed request atomically: the runner claims by the same
                    // rename, so exactly one of us succeeds. If we win, nothing was started.
                    // Legacy v1 runners claim with `touch`, so withdrawal is only race-free with v2.
                    if gen.is_some()
                        && fs::rename(run.join("request"), run.join("withdrawn")).is_ok()
                    {
                        writeln!(log, "[eng] runner lost before the job started ({silent_for}, {why}); nothing was executed")?;
                        return Ok(Outcome::new(
                            "failed",
                            None,
                            "runner_lost",
                            Some(
                                "runner stopped before starting the job; nothing was executed"
                                    .into(),
                            ),
                        ));
                    }
                    writeln!(log, "[eng] runner lost while the job was running ({silent_for}, {why}); the command may still be running in the environment")?;
                    return Ok(Outcome::new(
                        "uncertain",
                        None,
                        "runner_lost",
                        Some(
                            "runner lost during the job; its processes may still be running".into(),
                        ),
                    ));
                }
            }
        }
        if stop_at.is_some_and(|t| t.elapsed() > Duration::from_secs(12)) {
            return Ok(Outcome::new(
                "uncertain",
                None,
                "unconfirmed",
                Some("runner did not acknowledge cancellation".into()),
            ));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "0123456789abcdef0123456789abcdef";
    fn r(term: &str, code: &str) -> String {
        format!(
            r#"{{"protocol":2,"run_id":"{ID}","generation":"g1","termination":"{term}","exit_code":{code},"message":""}}"#
        )
    }
    #[test]
    fn real_exit_codes_are_not_controller_outcomes() {
        for code in [124, 125, 130] {
            let o = parse_v2(&r("exited", &code.to_string()), ID, "g1", false);
            assert_eq!(
                (o.status, o.exit_code, o.reason),
                ("failed", Some(code), "exited")
            );
        }
        let o = parse_v2(&r("exited", "0"), ID, "g1", false);
        assert_eq!((o.status, o.exit_code), ("passed", Some(0)));
    }
    #[test]
    fn controller_outcomes() {
        assert_eq!(
            parse_v2(&r("timeout", "null"), ID, "g1", false).status,
            "timeout"
        );
        assert_eq!(
            parse_v2(&r("cancelled", "null"), ID, "g1", true).status,
            "cancelled"
        );
        assert_eq!(
            parse_v2(&r("cancelled", "null"), ID, "g1", false).status,
            "timeout"
        );
        let o = parse_v2(&r("rejected", "null"), ID, "g1", false);
        assert_eq!(
            (o.status, o.exit_code, o.reason),
            ("failed", None, "rejected")
        );
        assert_eq!(
            parse_v2(&r("orphaned", "0"), ID, "g1", false).status,
            "uncertain"
        );
    }
    #[test]
    fn foreign_results_are_not_trusted() {
        assert_eq!(
            parse_v2(&r("exited", "0"), ID, "other-generation", false).status,
            "uncertain"
        );
        assert_eq!(
            parse_v2(
                &r("exited", "0"),
                "ffffffffffffffffffffffffffffffff",
                "g1",
                false
            )
            .status,
            "uncertain"
        );
        assert_eq!(parse_v2("garbage", ID, "g1", false).status, "uncertain");
    }

    #[test]
    fn a_quiet_heartbeat_alone_never_makes_a_runner_lost() {
        let secs = Duration::from_secs;
        let fb = secs(60);
        // A fresh heartbeat is alive whatever the lock says.
        assert_eq!(judge(Some(secs(1)), Some(false), fb), Judgement::Alive);
        // Quiet for minutes, but the runner holds its lock: alive (busy or starved).
        assert_eq!(judge(Some(secs(300)), Some(true), fb), Judgement::Alive);
        assert_eq!(judge(None, Some(true), fb), Judgement::Alive);
        // Nobody holds the lock: the runner is gone.
        assert_eq!(judge(Some(secs(6)), Some(false), fb), Judgement::Lost);
        assert_eq!(judge(None, Some(false), fb), Judgement::Lost);
        // Lock unknown: wait for the long fallback before giving up.
        assert_eq!(judge(Some(secs(30)), None, fb), Judgement::Unsure);
        assert_eq!(judge(Some(secs(61)), None, fb), Judgement::Lost);
        assert_eq!(judge(None, None, fb), Judgement::Lost);
    }

    #[test]
    fn the_runner_lock_is_visible_from_another_process() {
        use std::os::fd::AsRawFd;
        let d = std::env::temp_dir().join(format!("eng-lock-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        assert_eq!(
            runner_lock_held(&d),
            None,
            "no lock file: cannot be checked"
        );
        let held = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(d.join("runner.lock"))
            .unwrap();
        assert_eq!(runner_lock_held(&d), Some(false), "free");
        assert_eq!(
            unsafe { libc::flock(held.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert_eq!(runner_lock_held(&d), Some(true), "held by the runner");
        drop(held);
        // Released when the last copy of the open file goes away. A child forked by a parallel
        // test thread holds one until it execs, so wait (briefly) instead of expecting it at once.
        let end = Instant::now() + Duration::from_secs(5);
        while runner_lock_held(&d) != Some(false) && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            runner_lock_held(&d),
            Some(false),
            "released when the runner exits"
        );
        fs::remove_dir_all(d).unwrap();
    }
}
