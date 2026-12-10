//! `eng mcp`: a Model Context Protocol server over stdio.
//!
//! It exposes eng to any MCP-capable agent (OpenCode, Claude Code, Codex, ...) with the same
//! tools the Pi extension offers. The tools shell out to this same binary with `--format
//! json`, so an agent sees exactly what the CLI does, and the CLI stays the one place where
//! trust, approval digests, locking and evidence are enforced.
//!
//! Wire format: newline-delimited JSON-RPC 2.0 on stdin/stdout (nothing else may be written
//! to stdout; diagnostics go to stderr). Slow tool calls run on their own threads, so `ping`
//! and `tools/list` always answer immediately.
mod tools;

use crate::{bootstrap::VERSION, prompt};
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    io::{BufRead, Write},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
};

/// How long the server keeps running after stdin closes, for calls still in flight.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Protocol versions this server speaks, newest first.
const SUPPORTED: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

pub struct Options {
    /// Offer only tools that cannot start, cancel or write anything.
    pub read_only: bool,
    /// Project used when a tool call names none.
    pub project: PathBuf,
}

struct Server {
    opts: Options,
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
fn result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

impl Server {
    fn initialize(&self, params: &Value) -> Value {
        let wanted = params["protocolVersion"].as_str().unwrap_or("");
        let version = SUPPORTED
            .iter()
            .find(|v| **v == wanted)
            .unwrap_or(&SUPPORTED[0]);
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "eng", "title": "Engineering Core", "version": VERSION},
            "instructions": prompt::section(&self.opts.project, &prompt::GENERIC),
        })
    }

    /// Answer one JSON-RPC message; `None` for notifications and for responses we ignore.
    fn handle(&self, msg: &Value) -> Option<Value> {
        let Some(method) = msg["method"].as_str() else {
            // A response to a request of ours (we send none) or garbage with an id.
            return (msg.get("id").is_some()
                && msg.get("result").is_none()
                && msg.get("error").is_none())
            .then(|| error(msg["id"].clone(), -32600, "invalid request"));
        };
        let id = msg.get("id").cloned();
        let params = &msg["params"];
        let Some(id) = id else {
            return None; // notification (initialized, cancelled, ...): never answered
        };
        Some(match method {
            "initialize" => result(id, self.initialize(params)),
            "ping" => result(id, json!({})),
            "tools/list" => result(id, json!({"tools": tools::list(self.opts.read_only)})),
            "tools/call" => self.call(id, params),
            // Not advertised, but some clients ask anyway: answer with empty lists.
            "resources/list" => result(id, json!({"resources": []})),
            "resources/templates/list" => result(id, json!({"resourceTemplates": []})),
            "prompts/list" => result(id, json!({"prompts": []})),
            _ => error(id, -32601, &format!("method not found: {method}")),
        })
    }

    fn call(&self, id: Value, params: &Value) -> Value {
        let Some(name) = params["name"].as_str() else {
            return error(id, -32602, "tools/call needs a tool name");
        };
        let args = if params["arguments"].is_object() {
            &params["arguments"]
        } else {
            &Value::Null
        };
        match tools::call(name, args, &self.opts) {
            None => error(id, -32602, &format!("unknown tool: {name}")),
            Some(out) => result(id, out),
        }
    }
}

fn send(out: &Mutex<std::io::Stdout>, v: &Value) {
    let Ok(line) = serde_json::to_string(v) else {
        return;
    };
    let mut w = out.lock().unwrap_or_else(|e| e.into_inner());
    let _ = w.write_all(line.as_bytes());
    let _ = w.write_all(b"\n");
    let _ = w.flush();
}

/// Run the server until stdin closes.
pub fn serve(opts: Options) -> Result<i32> {
    let server = Arc::new(Server { opts });
    let out = Arc::new(Mutex::new(std::io::stdout()));
    let mut in_flight: Vec<thread::JoinHandle<()>> = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                send(&out, &error(Value::Null, -32700, "parse error"));
                continue;
            }
        };
        if let Some(batch) = msg.as_array() {
            // JSON-RPC batch (protocol 2025-03-26): answer together, synchronously.
            let replies: Vec<Value> = batch.iter().filter_map(|m| server.handle(m)).collect();
            if !replies.is_empty() {
                send(&out, &Value::Array(replies));
            }
            continue;
        }
        if msg["method"] == "tools/call" && msg.get("id").is_some() {
            let (server, out) = (Arc::clone(&server), Arc::clone(&out));
            in_flight.retain(|h| !h.is_finished());
            in_flight.push(thread::spawn(move || {
                if let Some(reply) = server.handle(&msg) {
                    send(&out, &reply);
                }
            }));
        } else if let Some(reply) = server.handle(&msg) {
            send(&out, &reply);
        }
    }
    // Stdin closed: a client shutting down does not want the answers, a script piping requests
    // in does. Give calls in flight a short grace period, then leave.
    let end = std::time::Instant::now() + SHUTDOWN_GRACE;
    while in_flight.iter().any(|h| !h.is_finished()) && std::time::Instant::now() < end {
        thread::sleep(std::time::Duration::from_millis(20));
    }
    Ok(0)
}

/// `eng mcp --list-tools`: the tool definitions as JSON, for documentation and adapters.
pub fn list_tools(read_only: bool) -> Value {
    json!({"tools": tools::list(read_only)})
}
