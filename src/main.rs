mod diagnostic;
mod environment;
mod docker_task;
mod tmux_task;
mod model;
mod advanced_model;
mod context;
mod config;
mod trust;
mod runtime;
mod task;
use anyhow::{bail, Context, Result};
use std::{env, path::PathBuf, process::ExitCode};
fn run() -> Result<i32> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut project = env::current_dir()?;
    let mut i = 0;
    if args.first().map(String::as_str) == Some("--project") { project = PathBuf::from(args.get(1).context("missing project")?); i = 2; }
    let action = args.get(i).map(String::as_str).unwrap_or("--help");
    match action {
        "--help" | "-h" => { println!("eng 1.3.7\neng [--project PATH] context|validate|doctor|env|trust|plan|run|start|status|log|cancel|list|wait|recover\neng route POLICY ROLE RISK\neng route-advanced POLICY TASK_JSON\neng [--project PATH] preview TASK (untrusted, never executes)"); Ok(0) },
        "--version" => { println!("eng 1.3.7"); Ok(0) },
        "route-advanced" => { let path=PathBuf::from(args.get(i+1).context("missing policy path")?); let descriptor=args.get(i+2).context("missing task JSON")?; println!("{}",advanced_model::route(&path,descriptor)?); Ok(0) },
        "route" => { let path=PathBuf::from(args.get(i+1).context("missing policy path")?); let role=args.get(i+2).context("missing role")?; let risk=args.get(i+3).context("missing risk")?; println!("{}",model::route(&path,role,risk)?); Ok(0) },
        "validate" | "doctor" => { let (_,_,file)=context::locate(&project)?; let raw=std::fs::read(&file)?; let ds=diagnostic::validate(&raw); if !ds.is_empty(){ if args[i+1..].windows(2).any(|a|a[0]=="--format"&&a[1]=="json"){println!("{}",serde_json::json!({"valid":false,"file":file,"diagnostics":ds}));}else{for d in ds{eprintln!("{}:{}:{}: {} {}: {}",file.display(),d.line,d.column,d.code,d.field,d.message);}} return Ok(2); } let c=context::load(&project)?; if action=="doctor" { tmux_task::doctor(&c)?; } if args[i+1..].windows(2).any(|a|a[0]=="--format"&&a[1]=="json"){println!("{}",serde_json::json!({"valid":true,"file":c.config,"diagnostics":[]}));}else{println!("Configuration valid: {}",c.config.display());} Ok(0) },
        "env" => environment::dispatch(&context::load(&project)?,args.get(i+1).map(String::as_str).unwrap_or("status")),
        "context" => { println!("{}", serde_json::to_string_pretty(&context::load(&project)?)?); Ok(0) },
        "trust" => { let c=context::load(&project)?; trust::grant(&c)?; println!("Trusted configuration digest {}",c.digest); Ok(0) },
        "preview" | "plan" => { let c=context::load(&project)?; if action=="plan" { trust::check(&c)?; } let name=args.get(i+1).context("missing task")?; let t=c.data.timeout_seconds; let r=runtime::runtime(&c)?; let commands=if c.data.mailbox().is_some(){runtime::commands(&c,name)?}else{runtime::commands(&c,name)?.iter().map(|a| r.wrap(a,t)).collect::<Result<Vec<_>>>()?}; println!("{}",serde_json::to_string_pretty(&serde_json::json!({"digest":c.digest,"argv":commands,"runtime":format!("{:?}",c.data.runtime),"cwd":c.module,"timeout_seconds":t,"task":name,"trusted":action=="plan","executable":false}))?); Ok(0) },
        "run" | "start" | "status" | "log" | "cancel" | "list" | "wait" | "recover" | "worker" => task::dispatch(action,&project,&args[i+1..]),
        _ => bail!("unknown command: {}", action)
    }
}
fn main() -> ExitCode { match run() { Ok(n) => ExitCode::from(n as u8), Err(e) => { eprintln!("{e:#}"); ExitCode::from(2) } } }
