//! Agent adapters: how Engineering Core is installed into an AI agent.
//!
//! The engine (the `eng` CLI) and the tool server (`eng mcp`) are agent-neutral. An adapter only
//! knows how to wire them into one agent: register the MCP server, write the instruction block,
//! and optionally add what that agent can do beyond MCP. It contains no engine logic and no
//! tool code, so adding an agent means adding one file here (see docs/agents/adapters.md).
//!
//! An adapter describes the wanted state as a list of [`Step`]s. The framework prints them
//! (`--dry-run`, `status`) or applies them (`install`, `uninstall`), so every agent behaves
//! the same: idempotent, non-destructive, with a backup before any change to a user's file.
pub mod jsonc;
mod opencode;
mod pi;

use crate::util::{flag, json_format, opt, positional, tilde};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scope {
    User,
    Project,
}

pub struct Ctx {
    pub scope: Scope,
    /// This binary: what an agent is told to start as `eng mcp`.
    pub eng: PathBuf,
    pub project: PathBuf,
    /// Replace an existing, different entry.
    pub force: bool,
    pub read_only: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Create,
    Update,
    Unchanged,
    /// Something is there that we will not overwrite; the note says what to do.
    Preserved,
    Remove,
    /// Nothing to remove.
    Absent,
}
impl Action {
    fn label(self) -> &'static str {
        match self {
            Action::Create => "create",
            Action::Update => "update",
            Action::Unchanged => "unchanged",
            Action::Preserved => "preserved",
            Action::Remove => "remove",
            Action::Absent => "absent",
        }
    }
    /// The step has something to apply.
    fn changes(self) -> bool {
        matches!(self, Action::Create | Action::Update | Action::Remove)
    }
}

type Apply = Box<dyn FnOnce() -> Result<()>>;

pub struct Step {
    pub what: &'static str,
    pub path: PathBuf,
    pub action: Action,
    pub note: String,
    apply: Option<Apply>,
}
impl Step {
    pub fn new(what: &'static str, path: PathBuf, action: Action, note: impl Into<String>) -> Self {
        Self {
            what,
            path,
            action,
            note: note.into(),
            apply: None,
        }
    }
    pub fn with_apply(mut self, f: impl FnOnce() -> Result<()> + 'static) -> Self {
        self.apply = Some(Box::new(f));
        self
    }
}

pub struct Capabilities {
    /// A finished run's result is posted into the conversation.
    pub pushes_results: bool,
    /// The agent shows the exact plan and asks per run.
    pub approval_dialog: bool,
    /// The project instructions are injected into every turn.
    pub injects_prompt: bool,
}

pub struct Detection {
    pub binary: Option<PathBuf>,
    pub version: Option<String>,
}

pub struct Verification {
    pub ok: bool,
    pub detail: String,
}

pub trait Agent {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn detect(&self) -> Detection;
    fn capabilities(&self) -> Capabilities;
    /// The steps that bring this agent to the wanted state; applying none of them is `status`.
    fn install(&self, ctx: &Ctx) -> Result<Vec<Step>>;
    fn uninstall(&self, ctx: &Ctx) -> Result<Vec<Step>>;
    /// Ask the agent itself whether the integration works (`None`: it cannot be asked).
    fn verify(&self, _ctx: &Ctx) -> Option<Verification> {
        None
    }
}

pub fn all() -> Vec<Box<dyn Agent>> {
    vec![Box::new(pi::Pi), Box::new(opencode::OpenCode)]
}

fn find(id: &str) -> Result<Box<dyn Agent>> {
    let known = all();
    let ids: Vec<&str> = known.iter().map(|a| a.id()).collect();
    known
        .into_iter()
        .find(|a| a.id() == id)
        .with_context(|| format!("unknown agent {id:?}; known agents: {}", ids.join(", ")))
}

// ---------------------------------------------------------------- helpers for adapters

/// Run `bin args` (stdout and stderr together) and give up after `timeout`.
pub(crate) fn capture(
    bin: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    timeout: Duration,
) -> Option<(Option<i32>, String)> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = cmd.spawn().ok()?;
    let drain = |mut r: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            String::from_utf8_lossy(&b).into_owned()
        })
    };
    let out = drain(Box::new(child.stdout.take()?));
    let err = drain(Box::new(child.stderr.take()?));
    let end = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) if Instant::now() >= end => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    };
    Some((
        code,
        out.join().unwrap_or_default() + &err.join().unwrap_or_default(),
    ))
}

/// Find `name` on PATH or in `extra` and ask it for its version.
pub(crate) fn detect_binary(name: &str, extra: &[PathBuf]) -> Detection {
    let binary = crate::util::which(name).or_else(|| extra.iter().find(|p| p.is_file()).cloned());
    let version = binary.as_ref().and_then(|b| {
        capture(b, &["--version"], None, Duration::from_secs(10)).and_then(|(_, o)| {
            o.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned)
        })
    });
    Detection { binary, version }
}

/// A timestamped copy next to `path`, kept before a user's file is changed.
pub(crate) fn backup_file(path: &Path) -> Result<PathBuf> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let b = PathBuf::from(format!("{}.bak-{ts}", path.display()));
    std::fs::copy(path, &b)?;
    Ok(b)
}

// ---------------------------------------------------------------- CLI

const USAGE: &str = "eng agent list                                      known AI agents: found, installed, capabilities
eng agent install ID [--scope user|project] [--dry-run] [--force] [--read-only] [--no-verify]
eng agent status [ID] [--scope user|project]        what would change (exit 1 when not up to date)
eng agent uninstall ID [--scope user|project] [--dry-run]";

fn ctx(project: &Path, args: &[String]) -> Result<Ctx> {
    let scope = match opt(args, "--scope") {
        None | Some("user") => Scope::User,
        Some("project") => Scope::Project,
        Some(o) => bail!("--scope must be user or project, not {o:?}"),
    };
    Ok(Ctx {
        scope,
        eng: std::env::current_exe()?.canonicalize()?,
        project: project
            .canonicalize()
            .with_context(|| format!("{} is not a directory", project.display()))?,
        force: flag(args, "--force"),
        read_only: flag(args, "--read-only"),
    })
}

fn steps_json(steps: &[Step]) -> Vec<Value> {
    steps
        .iter()
        .map(
            |s| json!({"what": s.what, "path": s.path, "action": s.action.label(), "note": s.note}),
        )
        .collect()
}

fn print_steps(steps: &[Step]) {
    for s in steps {
        println!(
            "  {:<10} {:<13} {}{}",
            s.action.label(),
            s.what,
            tilde(&s.path),
            if s.note.is_empty() {
                String::new()
            } else {
                format!("  {}", s.note)
            }
        );
    }
}

/// Apply the steps that change something, in order; stop at the first failure.
fn apply(steps: Vec<Step>) -> Result<Vec<Step>> {
    let mut done = Vec::new();
    for mut s in steps {
        if s.action.changes() {
            if let Some(f) = s.apply.take() {
                f().with_context(|| format!("{} {}", s.what, s.path.display()))?;
            }
        }
        done.push(s);
    }
    Ok(done)
}

fn list(args: &[String], project: &Path) -> Result<i32> {
    let ctx = ctx(project, args)?;
    let mut rows = Vec::new();
    for a in all() {
        let d = a.detect();
        let state = match a.install(&ctx) {
            Ok(steps) if steps.iter().all(|s| s.action == Action::Unchanged) => {
                "installed".to_owned()
            }
            Ok(steps) if steps.iter().all(|s| s.action == Action::Create) => {
                "not installed".to_owned()
            }
            Ok(_) => "needs update".to_owned(),
            Err(e) => format!("error: {e:#}"),
        };
        let c = a.capabilities();
        rows.push(json!({"id": a.id(), "name": a.name(), "found": d.binary, "version": d.version, "installed": state,
            "capabilities": {"pushes_results": c.pushes_results, "approval_dialog": c.approval_dialog, "injects_prompt": c.injects_prompt}}));
    }
    if json_format(args) {
        crate::util::print_json(&json!(rows))?;
        return Ok(0);
    }
    println!(
        "{:<10} {:<10} {:<22} {:<14} RESULTS / APPROVAL / INSTRUCTIONS",
        "ID", "NAME", "FOUND", "INSTALLED"
    );
    for r in &rows {
        let c = &r["capabilities"];
        let pick =
            |k: &str, yes: &'static str, no: &'static str| if c[k] == true { yes } else { no };
        println!(
            "{:<10} {:<10} {:<22} {:<14} {} / {} / {}",
            r["id"].as_str().unwrap_or(""),
            r["name"].as_str().unwrap_or(""),
            r["version"]
                .as_str()
                .map(|v| v.chars().take(20).collect::<String>())
                .unwrap_or_else(|| if r["found"].is_null() {
                    "no".into()
                } else {
                    "yes".into()
                }),
            r["installed"].as_str().unwrap_or(""),
            pick("pushes_results", "pushed", "polled"),
            pick("approval_dialog", "dialog", "client prompt"),
            pick("injects_prompt", "injected", "AGENTS.md + MCP"),
        );
    }
    Ok(0)
}

pub fn run(project: &Path, args: &[String]) -> Result<i32> {
    let action = args.first().map(String::as_str).unwrap_or("list");
    let rest = &args[args.len().min(1)..];
    if matches!(action, "--help" | "-h" | "help") {
        println!("{USAGE}");
        return Ok(0);
    }
    if action == "list" {
        return list(rest, project);
    }
    if !["install", "status", "uninstall"].contains(&action) {
        bail!("unknown agent command {action}\n{USAGE}");
    }
    let ctx = ctx(project, rest)?;
    let ids: Vec<String> = match positional(rest, &["--scope", "--format"]).first() {
        Some(id) => vec![find(id)?.id().to_owned()],
        None if action == "status" => all().iter().map(|a| a.id().to_owned()).collect(),
        None => bail!("missing agent id; try `eng agent list`"),
    };
    let dry = flag(rest, "--dry-run");
    let (mut code, mut report) = (0, Vec::new());
    for id in ids {
        let agent = find(&id)?;
        let steps = if action == "uninstall" {
            agent.uninstall(&ctx)?
        } else {
            agent.install(&ctx)?
        };
        let up_to_date = steps
            .iter()
            .all(|s| matches!(s.action, Action::Unchanged | Action::Absent));
        let (steps, verification) = if action == "status" || dry {
            (steps, None)
        } else {
            let done = apply(steps)?;
            let v = (action == "install" && !flag(rest, "--no-verify"))
                .then(|| agent.verify(&ctx))
                .flatten();
            (done, v)
        };
        if action == "status" && !up_to_date {
            code = 1;
        }
        if verification.as_ref().is_some_and(|v| !v.ok) {
            code = 1;
        }
        if !json_format(rest) {
            println!(
                "{} ({}) - {} scope{}",
                agent.name(),
                agent.detect().version.unwrap_or_else(|| "not found".into()),
                if ctx.scope == Scope::User {
                    "user"
                } else {
                    "project"
                },
                if dry {
                    " (dry run: nothing written)"
                } else {
                    ""
                }
            );
            print_steps(&steps);
            if let Some(v) = &verification {
                println!(
                    "  {} {}",
                    if v.ok { "verified:" } else { "NOT verified:" },
                    v.detail
                );
            }
        }
        report.push(json!({"agent": agent.id(), "scope": if ctx.scope == Scope::User { "user" } else { "project" }, "dry_run": dry,
            "up_to_date": up_to_date, "steps": steps_json(&steps),
            "verification": verification.map(|v| json!({"ok": v.ok, "detail": v.detail}))}));
    }
    if json_format(rest) {
        crate::util::print_json(&json!(report))?;
    }
    Ok(code)
}
