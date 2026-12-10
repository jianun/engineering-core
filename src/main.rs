mod advanced_model;
mod agents;
mod bootstrap;
mod config;
mod context;
mod diagnostic;
mod discovery;
mod docker_task;
mod environment;
mod evidence;
mod inputs;
mod mcp;
mod migrate;
mod model;
mod prompt;
mod registry;
mod runtime;
mod task;
mod tmux_task;
mod trust;
mod util;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{env, path::PathBuf, process::ExitCode};

const HELP_BODY: &str = "Setup (once per machine / environment / module):
  eng setup [--dry-run] [--upgrade]           install scripts, Pi extension, policies, AGENTS block
  eng env attach NAME [--container C]          connect a build container whose terminal already ran envsetup/lunch (prints one command to run there)
  eng init [--environment NAME] [--build-script FILE] [--test-script FILE] [--dry-run] [--yes]
  eng preview TASK ; eng trust                 review the exact plan, then approve it

Daily:
  eng run|start TASK [--follow] ; eng status|wait|log [--follow]|cancel|recover ID|PREFIX|latest ; eng list [--all]
  eng env list|status|show|logs|stop [NAME] ; eng env register NAME ... ; eng env remove NAME
  eng migrate [--environment NAME] [--dry-run] [--yes]   convert a v1.3 runtime config to a registered environment
  eng history clean [--keep N] [--all] [--dry-run] [--yes]
  eng evidence [--format json]                 which build/test results cover the current code
  eng context ; eng config show|explain [--format json] ; eng validate|doctor [--format json]
  eng agents status|diff|install|upgrade [--global] [--dry-run]
  eng agent list|install|status|uninstall ID     wire eng into an AI agent (opencode, pi): MCP server + instructions
  eng mcp [--read-only] [--list-tools]           MCP server (stdio) for MCP-capable agents; eng context --prompt prints the project's agent instructions
  eng route POLICY ROLE RISK ; eng route-advanced POLICY TASK_JSON

Global option: --project PATH (default: current directory).";

/// Help text with the version of this build.
fn help() -> String {
    format!(
        "eng {} — engineering control plane for Pi\n\n{HELP_BODY}",
        bootstrap::VERSION
    )
}

pub(crate) fn context_json(project: &std::path::Path) -> Result<Value> {
    let c = context::load(project)?;
    let mut v = serde_json::to_value(&c)?;
    v["tasks"] = json!(c.data.task_names());
    v["trusted"] = json!(trust::check(&c).is_ok());
    v["runtime"] = json!(match &c.data.runtime {
        config::RuntimeConfig::Host => "host",
        config::RuntimeConfig::Docker { .. } => "docker",
        config::RuntimeConfig::Tmux { .. } => "tmux",
        config::RuntimeConfig::Runner { .. } => "runner",
    });
    v["timeout_seconds"] = json!(c.data.timeout_seconds);
    if let Some(p) = &c.profile {
        v["environment_status"] = registry::status(p);
    }
    Ok(v)
}

/// Effective configuration with per-field provenance.
fn config_rows(project: &std::path::Path) -> Result<Vec<Value>> {
    let c = context::load(project)?;
    let raw = std::fs::read(&c.config)?;
    let lines = diagnostic::field_lines(&raw);
    let file = c.config.display().to_string();
    let src = |ptr: &str, default: &str| match lines.get(ptr) {
        Some(l) => json!({"source": "project", "file": file, "line": l}),
        None => json!({"source": default}),
    };
    let env_src =
        |field: &str| json!({"source": "environment", "file": c.profile_path, "field": field});
    let mut rows = vec![
        json!({"field": "environment", "value": c.environment, "origin": src("/environment", "none")}),
        json!({"field": "workspace", "value": c.workspace, "origin": src("/workspace", "default")}),
        json!({"field": "build_root", "value": c.build, "origin": src("/build_root", "default")}),
        json!({"field": "timeout_seconds", "value": c.data.timeout_seconds, "origin": src("/timeout_seconds", "default")}),
    ];
    let (rt, origin) = match &c.profile {
        Some(_) => (&c.data.runtime, env_src("execution")),
        None => (&c.data.runtime, src("/runtime", "default")),
    };
    match rt {
        config::RuntimeConfig::Host => {
            rows.push(json!({"field": "runtime", "value": "host", "origin": origin}))
        }
        config::RuntimeConfig::Docker {
            container,
            workdir,
            setup,
        } => {
            rows.push(json!({"field": "runtime", "value": "docker", "origin": origin}));
            rows.push(json!({"field": "runtime.container", "value": container, "origin": if c.profile.is_some() { env_src("container_id") } else { src("/runtime/container", "default") }}));
            rows.push(json!({"field": "runtime.workdir", "value": workdir, "origin": if c.profile.is_some() { json!({"source": "derived", "from": "module path mapped below environment runtime_root"}) } else { src("/runtime/workdir", "default") }}));
            rows.push(json!({"field": "runtime.setup", "value": setup, "origin": if c.profile.is_some() { env_src("setup") } else { src("/runtime/setup", "none") }}));
        }
        config::RuntimeConfig::Tmux {
            target,
            shared_dir,
            workdir,
        } => {
            rows.push(json!({"field": "runtime", "value": "tmux", "origin": origin}));
            rows.push(json!({"field": "runtime.target", "value": target, "origin": src("/runtime/target", "default")}));
            rows.push(json!({"field": "runtime.shared_dir", "value": shared_dir, "origin": src("/runtime/shared_dir", "default")}));
            rows.push(json!({"field": "runtime.workdir", "value": workdir, "origin": src("/runtime/workdir", "default")}));
        }
        config::RuntimeConfig::Runner {
            shared_dir,
            workdir,
        } => {
            rows.push(
                json!({"field": "runtime", "value": "runner (persistent)", "origin": origin}),
            );
            rows.push(json!({"field": "runtime.shared_dir", "value": shared_dir, "origin": if c.profile.is_some() { env_src("shared_dir") } else { src("/runtime/shared_dir", "default") }}));
            rows.push(json!({"field": "runtime.workdir", "value": workdir, "origin": if c.profile.is_some() { json!({"source": "derived", "from": "module path mapped below environment runtime_root"}) } else { src("/runtime/workdir", "default") }}));
        }
    }
    if let Some(r) = &c.resource_id {
        rows.push(json!({"field": "resource_id", "value": r, "origin": env_src("resource_id")}));
    }
    for name in c.data.tasks.keys() {
        rows.push(json!({"field": format!("tasks.{name}"), "value": c.data.commands(name)?, "origin": src(&format!("/tasks/{name}"), "default")}));
    }
    rows.push(json!({"field": "digest", "value": c.digest, "origin": {"source": "derived", "from": if c.profile.is_some() { "project configuration + environment profile bytes" } else { "project configuration bytes" }}}));
    Ok(rows)
}

fn config_cmd(project: &std::path::Path, args: &[String]) -> Result<i32> {
    let action = args.first().map(String::as_str).unwrap_or("show");
    let rows = config_rows(project)?;
    if util::json_format(args) {
        println!(
            "{}",
            serde_json::to_string(
                &json!({"schema_version": 1, "ok": true, "data": rows, "diagnostics": []})
            )?
        );
        return Ok(0);
    }
    match action {
        "show" => {
            let mut m = serde_json::Map::new();
            for r in rows {
                m.insert(
                    r["field"].as_str().unwrap_or("").to_owned(),
                    r["value"].clone(),
                );
            }
            println!("{}", serde_json::to_string_pretty(&m)?);
        }
        "explain" => {
            for r in rows {
                let o = &r["origin"];
                let origin = match o["source"].as_str() {
                    Some("project") => {
                        format!("{}:{}", o["file"].as_str().unwrap_or(""), o["line"])
                    }
                    Some("environment") => format!(
                        "environment profile {} ({})",
                        o["file"].as_str().unwrap_or(""),
                        o["field"].as_str().unwrap_or("")
                    ),
                    Some("derived") => format!("derived: {}", o["from"].as_str().unwrap_or("")),
                    Some(s) => s.to_owned(),
                    None => String::new(),
                };
                println!(
                    "{:<18} {}\n{:<18}   <- {}",
                    r["field"].as_str().unwrap_or(""),
                    r["value"],
                    "",
                    origin
                );
            }
        }
        _ => bail!("Expected eng config show|explain"),
    }
    Ok(0)
}

fn run() -> Result<i32> {
    let args: Vec<String> = env::args().skip(1).collect();
    util::set_envelope(
        args.windows(2)
            .any(|w| w[0] == "--format" && w[1] == "json"),
    );
    let mut project = env::current_dir()?;
    let mut i = 0;
    if args.first().map(String::as_str) == Some("--project") {
        project = PathBuf::from(args.get(1).context("missing project")?);
        i = 2;
    }
    let action = args.get(i).map(String::as_str).unwrap_or("--help");
    let rest = &args[(i + 1).min(args.len())..];
    match action {
        "--help" | "-h" | "help" => {
            println!("{}", help());
            Ok(0)
        }
        "--version" => {
            println!("eng {}", bootstrap::VERSION);
            Ok(0)
        }
        "setup" => bootstrap::setup(rest),
        "init" => discovery::init(&project, rest),
        "migrate" => migrate::migrate(&project, rest),
        "history" => task::history(&project, rest),
        "evidence" => task::evidence(&project, rest),
        "agents" => bootstrap::agents(&project, rest),
        "agent" => agents::run(&project, rest),
        "mcp" if util::flag(rest, "--list-tools") => {
            println!(
                "{}",
                serde_json::to_string_pretty(&mcp::list_tools(util::flag(rest, "--read-only")))?
            );
            Ok(0)
        }
        "mcp" => mcp::serve(mcp::Options {
            read_only: util::flag(rest, "--read-only"),
            project: project.canonicalize().unwrap_or(project.clone()),
        }),
        "config" => config_cmd(&project, rest),
        "route-advanced" => {
            let path = PathBuf::from(args.get(i + 1).context("missing policy path")?);
            let descriptor = args.get(i + 2).context("missing task JSON")?;
            println!("{}", advanced_model::route(&path, descriptor)?);
            Ok(0)
        }
        "route" => {
            let path = PathBuf::from(args.get(i + 1).context("missing policy path")?);
            let role = args.get(i + 2).context("missing role")?;
            let risk = args.get(i + 3).context("missing risk")?;
            println!("{}", model::route(&path, role, risk)?);
            Ok(0)
        }
        "validate" | "doctor" => {
            let (_, _, file) = context::locate(&project)?;
            let raw = std::fs::read(&file)?;
            let ds = diagnostic::validate(&raw);
            if !ds.is_empty() {
                if util::json_format(rest) {
                    println!(
                        "{}",
                        // Envelope plus the 1.3 top-level keys (valid, file), which scripts already use.
                        json!({"schema_version":1,"ok":false,"valid":false,"file":file,"data":{"valid":false,"file":file},"diagnostics":ds})
                    );
                } else {
                    for d in ds {
                        eprintln!(
                            "{}:{}:{}: {} {}: {}",
                            file.display(),
                            d.line,
                            d.column,
                            d.code,
                            d.field,
                            d.message
                        );
                    }
                }
                return Ok(2);
            }
            let c = context::load(&project)?;
            if action == "doctor" {
                tmux_task::doctor(&c)?;
            }
            if util::json_format(rest) {
                println!(
                    "{}",
                    json!({"schema_version":1,"ok":true,"valid":true,"file":c.config,"data":{"valid":true,"file":c.config},"diagnostics":[]})
                );
            } else {
                println!("Configuration valid: {}", c.config.display());
            }
            Ok(0)
        }
        "env" => registry::dispatch(&project, rest),
        "context" if util::flag(rest, "--prompt") => {
            // The text an agent integration injects: project facts plus the workflow rules.
            println!("{}", prompt::section(&project, &prompt::GENERIC));
            Ok(0)
        }
        "context" => {
            util::print_json_pretty(&context_json(&project)?)?;
            Ok(0)
        }
        "trust" => {
            let c = context::load(&project)?;
            trust::grant(&c)?;
            if util::envelope() {
                util::print_json(
                    &json!({"trusted": true, "digest": c.digest, "trust_inputs": c.trust_inputs}),
                )?;
            } else {
                println!("Trusted configuration digest {}", c.digest);
            }
            Ok(0)
        }
        "preview" | "plan" => {
            let c = context::load(&project)?;
            if action == "plan" {
                trust::check(&c)?;
            }
            let name = args.get(i + 1).context("missing task")?;
            let t = c.data.timeout_seconds;
            let r = runtime::runtime(&c)?;
            let commands = if c.data.mailbox().is_some() {
                runtime::commands(&c, name)?
            } else {
                runtime::commands(&c, name)?
                    .iter()
                    .map(|a| r.wrap(a, t))
                    .collect::<Result<Vec<_>>>()?
            };
            util::print_json_pretty(
                &json!({"digest":c.digest,"argv":commands,"runtime":format!("{:?}",c.data.runtime),"environment":c.environment,"resource_id":c.resource_id,"cwd":c.module,"trust_inputs":c.trust_inputs,"trust_note":"Approval covers this configuration, the environment profile and the files listed in trust_inputs; files those scripts call are not covered.","timeout_seconds":t,"task":name,"trusted":action=="plan","executable":false}),
            )?;
            Ok(0)
        }
        "run" | "start" | "status" | "log" | "cancel" | "list" | "wait" | "recover" | "worker" => {
            task::dispatch(action, &project, rest)
        }
        _ => bail!("unknown command: {action}\n\n{}", help()),
    }
}
fn main() -> ExitCode {
    // Behave like a normal Unix filter when stdout is closed (e.g. `eng list | head`).
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    match run() {
        Ok(n) => ExitCode::from(n as u8),
        Err(e) => {
            eprintln!("{e:#}");
            if util::envelope() {
                println!("{}", util::error_envelope(&e));
            }
            ExitCode::from(2)
        }
    }
}
