use crate::{config::RuntimeConfig, context::Context as Project, trust};
use anyhow::{bail, Context, Result};
use std::process::Command;
pub fn dispatch(c: &Project, action: &str) -> Result<i32> {
    if !["start", "stop", "restart", "status", "logs"].contains(&action) {
        bail!("Expected env start|stop|restart|status|logs");
    }
    let RuntimeConfig::Docker { container, .. } = &c.data.runtime else {
        bail!("Managed environment requires Docker; manual runner uses engineering-runner.sh");
    };
    let e = &c.data.execution;
    if e.mode.as_deref() != Some("persistent") {
        bail!("Environment management requires persistent mode");
    }
    trust::check(c)?;
    let mailbox = e
        .runtime_shared_dir
        .as_deref()
        .context("Missing runtime_shared_dir")?;
    let script = e
        .runner_script
        .as_deref()
        .context("Missing runner_script")?;
    let mut cmd = Command::new("docker");
    cmd.args(["exec", container, "bash", script, action, mailbox]);
    if let Some(setup) = &e.setup {
        cmd.arg(setup);
    }
    let status = cmd.status()?;
    Ok(status.code().unwrap_or(1))
}
