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
    let age = fs::metadata(dir.join("heartbeat"))?.modified()?.elapsed()?;
    if age > Duration::from_secs(5) {
        bail!("runner heartbeat stale or runner busy");
    }
    Ok(())
}
pub fn execute(
    c: &Project,
    cmds: &[Vec<String>],
    id: &str,
    log: &mut impl Write,
    cancelled: impl Fn() -> bool,
) -> Result<(&'static str, i32)> {
    doctor(c)?;
    let (dir, _, workdir) = channel(c)?;
    let run = dir.join(id);
    fs::create_dir(&run)?;
    let mut script = format!("#!/usr/bin/env bash\nset -e\ncd -- {}\n", quote(&workdir));
    for argv in cmds {
        script.push_str(&argv.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" "));
        script.push('\n');
    }
    fs::write(run.join("command.sh"), script)?;
    fs::write(run.join("timeout"), c.data.timeout_seconds.to_string())?;
    fs::write(run.join("request.tmp"), id)?;
    fs::rename(run.join("request.tmp"), run.join("request"))?;
    let start = Instant::now();
    let budget = Duration::from_secs(c.data.timeout_seconds);
    let mut offset = 0;
    let mut stop_at = None;
    let mut user_cancel = false;
    loop {
        if let Ok(mut f) = fs::File::open(run.join("build.log")) {
            use std::io::{Seek, SeekFrom};
            f.seek(SeekFrom::Start(offset))?;
            let n = std::io::copy(&mut Read::by_ref(&mut f).take(1024 * 1024), log)?;
            offset += n;
            log.flush()?;
        }
        if let Ok(raw) = fs::read_to_string(run.join("result")) {
            if fs::metadata(run.join("build.log"))
                .map(|m| m.len() > offset)
                .unwrap_or(false)
            {
                continue;
            }
            let code: i32 = raw.trim().parse()?;
            return Ok(match code {
                0 => ("passed", 0),
                124 => ("timeout", 124),
                130 if user_cancel => ("cancelled", 130),
                125 => ("uncertain", 2),
                n if (1..=255).contains(&n) => ("failed", n),
                _ => ("uncertain", 2),
            });
        }
        if stop_at.is_none() && (cancelled() || start.elapsed() >= budget) {
            user_cancel = cancelled();
            fs::write(run.join("cancel"), b"")?;
            stop_at = Some(Instant::now());
        }
        if stop_at.is_some_and(|t| t.elapsed() > Duration::from_secs(12)) {
            return Ok(("uncertain", 2));
        }
        thread::sleep(Duration::from_millis(100));
    }
}
