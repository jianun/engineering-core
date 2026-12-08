//! `eng migrate`: convert a v1.3.x configuration with its own `runtime`/`execution`
//! settings into one that names a registered environment. Tasks, timeout and all
//! other fields are kept; the old file is backed up; approval must be granted again.
use crate::{
    registry::{self, Profile},
    util::{self, flag, opt, tilde},
};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{fs, io::Write, path::Path};

/// Runtime working directory the old configuration used, if it declares one.
fn old_workdir(v: &Value) -> Option<String> {
    v["runtime"]["workdir"]
        .as_str()
        .map(|s| s.trim_end_matches('/').to_owned())
}
/// Host mailbox the old configuration used, if any.
fn old_mailbox(v: &Value) -> Option<String> {
    v["runtime"]["shared_dir"]
        .as_str()
        .or(v["execution"]["shared_dir"].as_str())
        .map(str::to_owned)
}
fn persistent(v: &Value) -> bool {
    matches!(v["runtime"]["type"].as_str(), Some("tmux" | "runner"))
        || v["execution"]["mode"] == "persistent"
}

fn pick(module: &Path, args: &[String]) -> Result<Profile> {
    if let Some(n) = opt(args, "--environment") {
        let p = registry::load(n)?.0;
        p.map(module)?;
        return Ok(p);
    }
    let mut hits: Vec<Profile> = registry::list()?
        .into_iter()
        .filter(|p| p.map(module).is_ok())
        .collect();
    match hits.len() {
        1 => Ok(hits.remove(0)),
        0 => bail!("no registered environment contains {}; run `eng env attach NAME` first (or pass --environment NAME)", tilde(module)),
        _ => bail!(
            "several environments contain this module: {}; pass --environment NAME",
            hits.iter().map(|p| p.id.as_str()).collect::<Vec<_>>().join(", ")
        ),
    }
}

fn line_diff(old: &str, new: &str) -> String {
    let (o, n): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut out = String::new();
    for l in &o {
        if !n.contains(l) {
            out.push_str(&format!("- {l}\n"));
        }
    }
    for l in &n {
        if !o.contains(l) {
            out.push_str(&format!("+ {l}\n"));
        }
    }
    out
}

pub fn migrate(project: &Path, args: &[String]) -> Result<i32> {
    let (_, module, cfg) = crate::context::locate(project)?;
    let raw = fs::read(&cfg)?;
    let old: Value = serde_json::from_slice(&raw)
        .with_context(|| format!("{} is not valid JSON", cfg.display()))?;
    if old.get("environment").is_some() {
        println!(
            "{} already uses environment {}; nothing to migrate.",
            tilde(&cfg),
            old["environment"]
        );
        return Ok(0);
    }
    if old.get("runtime").is_none() && old.get("execution").is_none() {
        println!(
            "{} runs tasks on the host; nothing to migrate.",
            tilde(&cfg)
        );
        return Ok(0);
    }
    if !persistent(&old) {
        bail!("only persistent runner configurations (tmux, runner, persistent Docker) are migrated; direct Docker configurations can stay as they are");
    }
    let profile = pick(&module, args)?;
    let new_workdir = profile.map(&module)?;
    let mut notes = Vec::new();
    let mut workdir_changed = false;
    match old_workdir(&old) {
        Some(w) if w == new_workdir => notes.push(format!("commands keep running in {w}")),
        Some(w) => {
            workdir_changed = true;
            notes.push(format!(
                "WORKING DIRECTORY CHANGES: commands ran in {w}, they will run in {new_workdir}"
            ));
        }
        None => notes.push(format!("commands will run in {new_workdir}")),
    }
    if let (Some(a), Some(b)) = (old_mailbox(&old), profile.shared_dir.as_deref()) {
        if Path::new(&a).canonicalize().ok() != Path::new(b).canonicalize().ok() {
            notes.push(format!(
                "mailbox changes from {a} to {b}: the old runner is no longer used by this module"
            ));
        }
    }
    if let Some(m) = old["execution"].as_object() {
        if m.contains_key("setup") {
            notes.push("execution.setup is dropped: the environment's runner already carries the initialized shell".into());
        }
    }
    let mut new = old.clone();
    let obj = new
        .as_object_mut()
        .context("configuration is not a JSON object")?;
    obj.remove("runtime");
    obj.remove("execution");
    obj.insert("environment".into(), json!(profile.id));
    let text = format!("{}\n", serde_json::to_string_pretty(&new)?);
    crate::config::Config::parse(text.as_bytes()).context("migrated configuration is invalid")?;
    let old_text = format!("{}\n", serde_json::to_string_pretty(&old)?);

    println!("Migrate {} to environment {}:", tilde(&cfg), profile.id);
    for n in &notes {
        println!("  - {n}");
    }
    println!("\n{}", line_diff(&old_text, &text));
    if flag(args, "--dry-run") {
        println!("(dry run: nothing written)");
        return Ok(0);
    }
    if workdir_changed && !flag(args, "--accept-workdir-change") {
        bail!("the working directory would change; check the task commands, then re-run with --accept-workdir-change");
    }
    if !flag(args, "--yes") {
        if !util::interactive() {
            bail!("confirmation required: re-run with --yes (or --dry-run to preview)");
        }
        eprint!("Write the migrated configuration? [y/N] ");
        std::io::stderr().flush()?;
        let mut a = String::new();
        std::io::stdin().read_line(&mut a)?;
        if !a.trim().eq_ignore_ascii_case("y") {
            println!("Not written.");
            return Ok(1);
        }
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let backup = cfg.with_file_name(format!("engineering.json.bak-{ts}"));
    fs::copy(&cfg, &backup)?;
    util::atomic_write(&cfg, text.as_bytes(), 0o644)?;
    println!("Wrote {} (backup {}).", tilde(&cfg), tilde(&backup));
    println!(
        "Approval was for the old configuration: review `eng preview build`, then run `eng trust`."
    );
    Ok(0)
}
