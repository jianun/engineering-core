//! OpenCode: register `eng mcp` as an MCP server and write the instruction block.
//!
//! Learned from OpenCode 2.2.5: `opencode mcp add` writes `mcp.servers.<name>`, which its own
//! `opencode mcp list` does not read; the working shape is `mcp.<name>`. So the entry is written
//! here (into the user's `opencode.jsonc`, comments and other servers untouched) and checked
//! afterwards by asking OpenCode itself.
use super::*;
use crate::{bootstrap, util};
use std::{fs, os::unix::fs::PermissionsExt};

/// The name of the MCP server in the agent's configuration.
const SERVER: &str = "eng";

pub struct OpenCode;

fn config_home() -> Result<PathBuf> {
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(x) if !x.is_empty() => Ok(PathBuf::from(x).join("opencode")),
        _ => Ok(util::home()?.join(".config/opencode")),
    }
}

fn config_dir(ctx: &Ctx) -> Result<PathBuf> {
    match ctx.scope {
        Scope::User => config_home(),
        Scope::Project => Ok(ctx.project.clone()),
    }
}

/// The configuration file to use: an existing `opencode.jsonc`, else `opencode.json`, else a new one.
fn config_file(dir: &Path) -> (PathBuf, bool) {
    for name in ["opencode.jsonc", "opencode.json"] {
        let p = dir.join(name);
        if p.exists() {
            return (p, true);
        }
    }
    (dir.join("opencode.json"), false)
}

fn entry(ctx: &Ctx) -> Value {
    let mut command = vec![ctx.eng.display().to_string(), "mcp".to_owned()];
    if ctx.read_only {
        command.push("--read-only".to_owned());
    }
    json!({"type": "local", "command": command, "enabled": true})
}

fn write_config(target: &Path, existed: bool, text: &str) -> Result<()> {
    // Never write something that is not valid JSON(C).
    jsonc::parse(text).context("refusing to write an invalid configuration")?;
    let mode = if existed {
        fs::metadata(target)?.permissions().mode() & 0o777
    } else {
        0o600
    };
    if existed {
        backup_file(target)?;
    }
    util::atomic_write(target, text.as_bytes(), mode)
}

fn describe(entry: &Value) -> String {
    entry["command"]
        .as_array()
        .map(|c| {
            c.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .or_else(|| entry["url"].as_str().map(str::to_owned))
        .unwrap_or_else(|| entry.to_string())
}

fn mcp_step(ctx: &Ctx, remove: bool) -> Result<Step> {
    let dir = config_dir(ctx)?;
    let (file, existed) = config_file(&dir);
    // A dotfile manager may have made it a symlink: edit the real file, keep the link.
    let target = if existed {
        fs::canonicalize(&file)?
    } else {
        file.clone()
    };
    let text = if existed {
        fs::read_to_string(&target)?
    } else {
        String::new()
    };
    let wanted = entry(ctx);
    if remove {
        let (new, outcome) = jsonc::remove(&text, &["mcp"], SERVER)
            .with_context(|| format!("{} cannot be parsed", file.display()))?;
        return Ok(match outcome {
            jsonc::Outcome::Removed => Step::new(
                "mcp-entry",
                file,
                Action::Remove,
                format!("MCP server `{SERVER}` removed (backup kept)"),
            )
            .with_apply(move || write_config(&target, true, &new)),
            _ => Step::new(
                "mcp-entry",
                file,
                Action::Absent,
                format!("no `{SERVER}` MCP server configured"),
            ),
        });
    }
    let (new, outcome) =
        jsonc::set(&text, &["mcp"], SERVER, &wanted, ctx.force).with_context(|| {
            format!(
                "{} cannot be parsed; fix it or add the entry by hand (docs/agents/mcp.md)",
                file.display()
            )
        })?;
    Ok(match outcome {
        jsonc::Outcome::Unchanged => Step::new(
            "mcp-entry",
            file,
            Action::Unchanged,
            format!("MCP server `{SERVER}` is configured"),
        ),
        jsonc::Outcome::Conflict(existing) => Step::new(
            "mcp-entry",
            file,
            Action::Preserved,
            format!(
                "a different `{SERVER}` entry exists ({}); --force replaces it",
                describe(&existing)
            ),
        ),
        o => {
            let action = if existed {
                Action::Update
            } else {
                Action::Create
            };
            let note = if o == jsonc::Outcome::Replaced {
                format!("existing `{SERVER}` entry replaced (backup kept)")
            } else {
                format!("MCP server `{SERVER}` added: {}", describe(&wanted))
            };
            Step::new("mcp-entry", file, action, note)
                .with_apply(move || write_config(&target, existed, &new))
        }
    })
}

fn instructions_step(remove: bool) -> Result<Step> {
    let path = config_home()?.join("AGENTS.md");
    if remove {
        return Ok(if bootstrap::block_present(&path) {
            let p = path.clone();
            Step::new(
                "instructions",
                path,
                Action::Remove,
                "managed block removed (other text kept, backup kept)",
            )
            .with_apply(move || bootstrap::block_remove(&p).map(|_| ()))
        } else {
            Step::new("instructions", path, Action::Absent, "no managed block")
        });
    }
    let (action, _) = bootstrap::block_plan(&path, bootstrap::MCP_AGENTS)?;
    let (kind, note) = match action {
        "install" => (Action::Create, "managed block written"),
        "append" => (Action::Update, "your text is kept; managed block appended (backup kept)"),
        "upgrade" => (Action::Update, "managed block updated"),
        "current" => (Action::Unchanged, "managed block is current"),
        "proposal" => (Action::Preserved, "the managed block was edited locally; left alone (`eng agents upgrade` writes a proposal)"),
        _ => (Action::Preserved, "not modified (symlink or edited locally)"),
    };
    let step = Step::new("instructions", path.clone(), kind, note);
    Ok(if kind.changes() {
        step.with_apply(move || bootstrap::block_apply(&path, bootstrap::MCP_AGENTS, action))
    } else {
        step
    })
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for n in chars.by_ref() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

impl Agent for OpenCode {
    fn id(&self) -> &'static str {
        "opencode"
    }
    fn name(&self) -> &'static str {
        "OpenCode"
    }
    fn detect(&self) -> Detection {
        let extra = util::home()
            .map(|h| vec![h.join(".opencode/bin/opencode")])
            .unwrap_or_default();
        detect_binary("opencode", &extra)
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            pushes_results: false,
            approval_dialog: false,
            injects_prompt: false,
        }
    }
    fn install(&self, ctx: &Ctx) -> Result<Vec<Step>> {
        // Remember whether OpenCode's background service is already up: it may not have reloaded
        // its configuration yet, which only matters for the advice when verification fails.
        SERVICE_BEFORE.store(service_running(), std::sync::atomic::Ordering::Relaxed);
        let mut steps = vec![mcp_step(ctx, false)?];
        // Project scope: the module's AGENTS.md already carries the project block from `eng init`.
        if ctx.scope == Scope::User {
            steps.push(instructions_step(false)?);
        }
        Ok(steps)
    }
    fn uninstall(&self, ctx: &Ctx) -> Result<Vec<Step>> {
        let mut steps = vec![mcp_step(ctx, true)?];
        if ctx.scope == Scope::User {
            steps.push(instructions_step(true)?);
        }
        Ok(steps)
    }
    fn verify(&self, ctx: &Ctx) -> Option<Verification> {
        let bin = self.detect().binary?;
        let cwd = match ctx.scope {
            Scope::Project => ctx.project.clone(),
            Scope::User => util::home().ok()?,
        };
        // The first listing after a service start can be empty for a few seconds: poll. A service
        // that was already running usually picks up an added server within seconds, so a short
        // wait is enough; if it does not, restarting the service is the advice.
        let was_running = SERVICE_BEFORE.load(std::sync::atomic::Ordering::Relaxed);
        // ENG_AGENT_VERIFY_SECS shortens the wait (tests, impatient scripts).
        let wait = std::env::var("ENG_AGENT_VERIFY_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(if was_running { 10 } else { 45 });
        let end = Instant::now() + Duration::from_secs(wait);
        let mut last;
        loop {
            match capture(&bin, &["mcp", "list"], Some(&cwd), Duration::from_secs(120)) {
                None => last = "`opencode mcp list` did not finish within 120 s".to_owned(),
                Some((_, out)) => {
                    let clean = strip_ansi(&out);
                    match eng_line(&clean) {
                        Some(l) if is_connected(&l) => {
                            return Some(Verification {
                                ok: true,
                                detail: format!("`opencode mcp list`: {l}"),
                            })
                        }
                        Some(l) => last = format!("`opencode mcp list` shows {l}"),
                        None => {
                            last = format!(
                                "`{SERVER}` is not listed yet by `opencode mcp list`: {}",
                                clean.lines().take(2).collect::<Vec<_>>().join(" | ")
                            )
                        }
                    }
                }
            }
            if Instant::now() >= end {
                break;
            }
            thread::sleep(Duration::from_secs(3));
        }
        Some(Verification {
            ok: false,
            detail: if was_running {
                format!("{last}. OpenCode's background service was already running and may not have reloaded its configuration: run `opencode service restart` (this ends running sessions) or restart OpenCode, then check `opencode mcp list`")
            } else {
                last
            },
        })
    }
}

/// Whether OpenCode's background service is running. It answers CLI commands with its own,
/// cached configuration.
fn service_running() -> bool {
    capture(
        Path::new("pgrep"),
        &["-f", "opencode serve --service"],
        None,
        Duration::from_secs(5),
    )
    .is_some_and(|(code, _)| code == Some(0))
}

static SERVICE_BEFORE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The line of `opencode mcp list` about our server, whitespace-normalized.
fn eng_line(listing: &str) -> Option<String> {
    listing
        .lines()
        .find(|l| l.split_whitespace().any(|w| w == SERVER))
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn is_connected(line: &str) -> bool {
    line.contains("connected") && !line.contains("disconnected") && !line.contains("failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_codes_are_stripped_before_parsing_the_listing() {
        assert_eq!(
            strip_ansi("\u{1b}[32m✓\u{1b}[0m eng  connected"),
            "✓ eng  connected"
        );
    }

    #[test]
    fn the_listing_is_read_the_way_opencode_prints_it() {
        let listing = "⚠ github                    needs authentication\n✓ eng                       connected\n○ playwright                disabled\n";
        let line = eng_line(listing).unwrap();
        assert_eq!(line, "✓ eng connected");
        assert!(is_connected(&line));
        for not_yet in [
            "○ eng pending",
            "✗ eng failed: spawn error",
            "✗ eng disconnected",
        ] {
            assert!(!is_connected(not_yet), "{not_yet}");
        }
        assert_eq!(eng_line("No MCP servers configured\n"), None);
        assert_eq!(
            eng_line("✓ engine connected\n"),
            None,
            "a different server is not ours"
        );
    }
}
