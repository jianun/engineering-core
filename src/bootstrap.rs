//! `eng setup` and `eng agents`: embedded, versioned assets installed idempotently.
//! User-modified files are never overwritten; replacements are backed up first.
use crate::util::{self, atomic_write, flag, json_format, opt, private_dir, sha, tilde};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const NEXT_STEPS: &str = "
Next steps

If you build inside a Docker container (for example AOSP after `source build/envsetup.sh && lunch ...`):
  1. In a terminal on this machine (not in the container), cd to your source checkout,
     the directory you mounted into the container, and run:
         eng env attach phoenix
     (`phoenix` is any name you choose; you will refer to it later.)
  2. eng prints one command. Run it in the container terminal where envsetup/lunch is already done.
     Builds then run with that terminal's setup, so you never repeat envsetup/lunch for eng.
  3. For each module you work on:
         cd <module>; eng init; eng preview build; eng trust

If you build directly on this machine (no container):
         cd <project>; eng init; eng preview build; eng trust
";
pub const RUNNER: &str = include_str!("../scripts/engineering-runner.sh");
pub const RUNNER_WORKER: &str = include_str!("../scripts/engineering-runner-worker.sh");
pub const ATTACH: &str = include_str!("../scripts/eng-attach.sh");
const EXTENSION: &str = include_str!("../extensions/engineering-core.ts");
const MODELS: &str = include_str!("../config/models.example.json");
const ROUTING: &str = include_str!("../config/routing.example.json");
pub const GLOBAL_AGENTS: &str = include_str!("../templates/agents/global.AGENTS.md");
pub const PROJECT_AGENTS: &str = include_str!("../templates/agents/project.AGENTS.md");
/// Instruction block for agents that reach eng through MCP (their tool names differ from Pi's).
pub const MCP_AGENTS: &str = include_str!("../templates/agents/mcp.AGENTS.md");

/// Optional profiles: helper scripts for one platform, installed on request
/// (`eng setup --profile NAME`) so the core stays platform-neutral.
const PROFILES: &[&str] = &["android"];
const ANDROID_DEVICE_TEST: &str = include_str!("../profiles/android/helpers/eng-device-test.sh");

fn profile_assets(name: &str) -> Result<Vec<Asset>> {
    let helpers = crate::registry::helpers_dir()?;
    match name {
        "android" => Ok(vec![Asset {
            dest: helpers.join("eng-device-test.sh"),
            body: ANDROID_DEVICE_TEST,
            mode: 0o700,
        }]),
        _ => bail!(
            "unknown profile {name:?}; available: {}",
            PROFILES.join(", ")
        ),
    }
}

struct Asset {
    dest: PathBuf,
    body: &'static str,
    mode: u32,
}

fn pi_extension_asset() -> Result<Asset> {
    Ok(Asset {
        dest: util::pi_agent_dir()?.join("extensions/engineering-core.ts"),
        body: EXTENSION,
        mode: 0o644,
    })
}

fn assets() -> Result<Vec<Asset>> {
    let cfg = util::config_dir()?;
    let pi = util::pi_agent_dir()?;
    Ok(vec![
        Asset {
            dest: cfg.join("scripts/engineering-runner.sh"),
            body: RUNNER,
            mode: 0o700,
        },
        Asset {
            dest: cfg.join("scripts/engineering-runner-worker.sh"),
            body: RUNNER_WORKER,
            mode: 0o700,
        },
        Asset {
            dest: cfg.join("scripts/eng-attach.sh"),
            body: ATTACH,
            mode: 0o700,
        },
        Asset {
            dest: cfg.join("models.json"),
            body: MODELS,
            mode: 0o600,
        },
        Asset {
            dest: cfg.join("routing.json"),
            body: ROUTING,
            mode: 0o600,
        },
        Asset {
            dest: pi.join("extensions/engineering-core.ts"),
            body: EXTENSION,
            mode: 0o644,
        },
    ])
}

// ---------------------------------------------------------------- manifest

fn manifest_path() -> Result<PathBuf> {
    Ok(util::config_dir()?.join("install-manifest.json"))
}
fn load_manifest() -> Value {
    manifest_path()
        .ok()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({"schema_version": 1, "assets": {}, "agents": {}}))
}
fn save_manifest(m: &mut Value) -> Result<()> {
    m["version"] = json!(VERSION);
    atomic_write(&manifest_path()?, &serde_json::to_vec_pretty(m)?, 0o600)
}

fn backup(path: &Path) -> Result<PathBuf> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let b = PathBuf::from(format!("{}.bak-{ts}", path.display()));
    fs::copy(path, &b)?;
    Ok(b)
}

/// One planned or performed change, for human or JSON output.
struct Line {
    action: &'static str,
    path: PathBuf,
    note: String,
}

fn asset_plan(a: &Asset, manifest: &Value, upgrade: bool) -> Result<(&'static str, String)> {
    let key = a.dest.display().to_string();
    let shipped = sha(a.body.as_bytes());
    match fs::symlink_metadata(&a.dest) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(("install", String::new())),
        Err(e) => Err(e.into()),
        Ok(m) if m.file_type().is_symlink() => Ok((
            "preserved",
            format!(
                "symlink -> {}; not replaced",
                fs::read_link(&a.dest)
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ),
        )),
        Ok(_) => {
            let current = sha(&fs::read(&a.dest)?);
            let recorded = manifest["assets"][&key]["installed"].as_str();
            if current == shipped {
                Ok(("current", String::new()))
            } else if recorded == Some(current.as_str()) {
                Ok(if upgrade {
                    ("upgrade", String::new())
                } else {
                    ("outdated", "run `eng setup --upgrade`".into())
                })
            } else if upgrade {
                Ok((
                    "proposal",
                    format!(
                        "locally modified; new version written to {}.eng-new",
                        tilde(&a.dest)
                    ),
                ))
            } else {
                Ok(("modified", "locally modified; preserved".into()))
            }
        }
    }
}

// ---------------------------------------------------------------- AGENTS managed blocks

const BEGIN: &str = "<!-- engineering-core:begin";
const END: &str = "<!-- engineering-core:end -->";

fn render_block(body: &str) -> String {
    format!("{BEGIN} v{VERSION} -->\n{}\n{END}\n", body.trim_end())
}
/// (start, end) byte range of the whole block and its trimmed inner body.
fn find_block(text: &str) -> Option<(usize, usize, String)> {
    let s = text.find(BEGIN)?;
    let body_start = s + text[s..].find("-->")? + 3;
    let e_rel = text[body_start..].find(END)?;
    let mut e = body_start + e_rel + END.len();
    if text[e..].starts_with('\n') {
        e += 1;
    }
    Some((s, e, text[body_start..body_start + e_rel].trim().to_owned()))
}

/// Plan for a managed AGENTS block. Unrelated user text is preserved byte-for-byte.
fn agents_plan(
    path: &Path,
    body: &str,
    manifest: &Value,
    upgrade: bool,
) -> Result<(&'static str, String)> {
    let base = manifest["agents"][path.display().to_string()]["base"].as_str();
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(("install", String::new())),
        Err(e) => Err(e.into()),
        Ok(m) if m.file_type().is_symlink() => Ok(("preserved", "symlink; not modified".into())),
        Ok(_) => {
            let text = fs::read_to_string(path)?;
            match find_block(&text) {
                None => Ok((
                    "append",
                    "existing text preserved; managed block appended (backup kept)".into(),
                )),
                Some((_, _, inner)) if inner == body.trim() => Ok(("current", String::new())),
                Some((_, _, inner))
                    if base == Some(sha(inner.as_bytes()).as_str())
                        || base.is_none() && !upgrade =>
                {
                    Ok(if upgrade {
                        ("upgrade", String::new())
                    } else {
                        (
                            "outdated",
                            "run `eng setup --upgrade` or `eng agents upgrade`".into(),
                        )
                    })
                }
                Some(_) if upgrade => Ok((
                    "proposal",
                    format!(
                        "managed block edited locally; proposal written to {}.eng-new",
                        tilde(path)
                    ),
                )),
                Some(_) => Ok(("modified", "managed block edited locally; preserved".into())),
            }
        }
    }
}

fn agents_apply(path: &Path, body: &str, action: &str, manifest: &mut Value) -> Result<()> {
    let block = render_block(body);
    let key = path.display().to_string();
    match action {
        "install" => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            atomic_write(path, block.as_bytes(), 0o644)?;
        }
        "append" => {
            let text = fs::read_to_string(path)?;
            backup(path)?;
            let sep = if text.is_empty() || text.ends_with("\n\n") {
                ""
            } else if text.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            atomic_write(path, format!("{text}{sep}{block}").as_bytes(), 0o644)?;
        }
        "upgrade" => {
            let text = fs::read_to_string(path)?;
            let (s, e, _) = find_block(&text).context("managed block disappeared")?;
            backup(path)?;
            atomic_write(
                path,
                format!("{}{}{}", &text[..s], block, &text[e..]).as_bytes(),
                0o644,
            )?;
        }
        "proposal" => {
            let text = fs::read_to_string(path)?;
            let (s, e, _) = find_block(&text).context("managed block disappeared")?;
            atomic_write(
                Path::new(&format!("{}.eng-new", path.display())),
                format!("{}{}{}", &text[..s], block, &text[e..]).as_bytes(),
                0o644,
            )?;
            return Ok(());
        }
        _ => return Ok(()),
    }
    manifest["agents"][key] = json!({"base": sha(body.trim().as_bytes()), "version": VERSION});
    Ok(())
}

/// Install or refresh the project AGENTS.md managed block (used by `eng init`).
pub fn project_agents(module: &Path, dry: bool, upgrade: bool) -> Result<String> {
    let path = module.join("AGENTS.md");
    let mut m = load_manifest();
    let (action, note) = agents_plan(&path, PROJECT_AGENTS, &m, upgrade)?;
    if !dry && !matches!(action, "current" | "preserved" | "modified" | "outdated") {
        agents_apply(&path, PROJECT_AGENTS, action, &mut m)?;
        if manifest_path()?.parent().is_some_and(Path::exists) {
            save_manifest(&mut m)?;
        }
    }
    Ok(format!("{action:<10} {} {note}", tilde(&path)))
}

// ---------------------------------------------------------------- building blocks for agent adapters

/// Carry out the planned `action` for one asset and record it in the manifest.
fn apply_asset(a: &Asset, action: &str, manifest: &mut Value) -> Result<()> {
    let key = a.dest.display().to_string();
    match action {
        "install" => atomic_write(&a.dest, a.body.as_bytes(), a.mode)?,
        "upgrade" => {
            backup(&a.dest)?;
            atomic_write(&a.dest, a.body.as_bytes(), a.mode)?;
        }
        "proposal" => atomic_write(
            Path::new(&format!("{key}.eng-new")),
            a.body.as_bytes(),
            a.mode,
        )?,
        _ => {}
    }
    if matches!(action, "install" | "upgrade" | "current") {
        manifest["assets"][&key] = json!({"shipped": sha(a.body.as_bytes()), "installed": sha(a.body.as_bytes()), "version": VERSION});
    }
    Ok(())
}

/// What installing `body` as the managed block of `path` would do (upgrade semantics: an
/// unmodified older block is replaced, a locally edited one gets a proposal file).
pub(crate) fn block_plan(path: &Path, body: &str) -> Result<(&'static str, String)> {
    agents_plan(path, body, &load_manifest(), true)
}

pub(crate) fn block_apply(path: &Path, body: &str, action: &str) -> Result<()> {
    let mut manifest = load_manifest();
    agents_apply(path, body, action, &mut manifest)?;
    save_manifest(&mut manifest)
}

/// Whether `path` contains a managed block.
pub(crate) fn block_present(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|t| find_block(&t).is_some())
}

/// Remove the managed block from `path`, keeping every other byte (a backup is kept). The file
/// is deleted when nothing else is left in it. Returns whether a block was there.
pub(crate) fn block_remove(path: &Path) -> Result<bool> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(false);
    };
    let Some((start, end, _)) = find_block(&text) else {
        return Ok(false);
    };
    backup(path)?;
    let mut head = text[..start].to_owned();
    while head.ends_with("\n\n") {
        head.pop();
    }
    let out = format!("{head}{}", &text[end..]);
    if out.trim().is_empty() {
        fs::remove_file(path)?;
    } else {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode() & 0o777;
        atomic_write(path, out.as_bytes(), mode)?;
    }
    let mut manifest = load_manifest();
    if let Some(o) = manifest["agents"].as_object_mut() {
        o.remove(&path.display().to_string());
    }
    save_manifest(&mut manifest)?;
    Ok(true)
}

/// The Pi integration: the extension file and the global AGENTS block.
pub(crate) struct PiItem {
    pub what: &'static str,
    pub path: PathBuf,
    pub action: &'static str,
    pub note: String,
}

pub(crate) fn pi_plan() -> Result<Vec<PiItem>> {
    let manifest = load_manifest();
    let ext = pi_extension_asset()?;
    let (action, note) = asset_plan(&ext, &manifest, true)?;
    let mut items = vec![PiItem {
        what: "extension",
        path: ext.dest,
        action,
        note,
    }];
    let agents = util::pi_agent_dir()?.join("AGENTS.md");
    let (action, note) = agents_plan(&agents, GLOBAL_AGENTS, &manifest, true)?;
    items.push(PiItem {
        what: "instructions",
        path: agents,
        action,
        note,
    });
    Ok(items)
}

/// Carry out `pi_plan`: the same code path as `eng setup` for the Pi parts.
pub(crate) fn pi_apply() -> Result<()> {
    let mut manifest = load_manifest();
    let ext = pi_extension_asset()?;
    let (action, _) = asset_plan(&ext, &manifest, true)?;
    apply_asset(&ext, action, &mut manifest)?;
    let agents = util::pi_agent_dir()?.join("AGENTS.md");
    let (action, _) = agents_plan(&agents, GLOBAL_AGENTS, &manifest, true)?;
    agents_apply(&agents, GLOBAL_AGENTS, action, &mut manifest)?;
    if action == "current" {
        manifest["agents"][agents.display().to_string()] =
            json!({"base": sha(GLOBAL_AGENTS.trim().as_bytes()), "version": VERSION});
    }
    save_manifest(&mut manifest)
}

// ---------------------------------------------------------------- dependency checks

fn dependencies() -> Vec<(&'static str, bool, &'static str)> {
    let mut out = vec![("git", util::which("git").is_some(), "required")];
    for t in ["bash", "docker", "flock", "setsid"] {
        out.push((
            t,
            util::which(t).is_some(),
            "optional (Docker / persistent runner)",
        ));
    }
    out
}

fn eng_on_path() -> String {
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    match util::which("eng").and_then(|p| p.canonicalize().ok()) {
        Some(p) if Some(&p) == me.as_ref() => format!("ok ({})", tilde(&p)),
        Some(p) => format!("PATH resolves eng to {} (not this binary); Pi uses PATH or ENG_BIN", tilde(&p)),
        None => "eng is not on PATH; add it or set ENG_BIN for Pi (e.g. `cargo install --locked --path .`)".into(),
    }
}

// ---------------------------------------------------------------- setup

pub fn setup(args: &[String]) -> Result<i32> {
    let dry = flag(args, "--dry-run");
    let upgrade = flag(args, "--upgrade");
    let mut manifest = load_manifest();
    let mut lines = Vec::new();
    if !dry {
        private_dir(&util::config_dir()?)?;
        private_dir(&util::environments_dir()?)?;
        private_dir(&util::config_dir()?.join("trust"))?;
        private_dir(&util::state_dir()?)?;
    }
    let profile = opt(args, "--profile");
    let mut all_assets = assets()?;
    if let Some(p) = profile {
        all_assets.extend(profile_assets(p)?);
    }
    for a in all_assets {
        let (action, note) = asset_plan(&a, &manifest, upgrade)?;
        if !dry {
            apply_asset(&a, action, &mut manifest)?;
        }
        lines.push(Line {
            action,
            path: a.dest,
            note,
        });
    }
    let agents = util::pi_agent_dir()?.join("AGENTS.md");
    let (action, note) = agents_plan(&agents, GLOBAL_AGENTS, &manifest, upgrade)?;
    if !dry {
        agents_apply(&agents, GLOBAL_AGENTS, action, &mut manifest)?;
        if action == "current" {
            manifest["agents"][agents.display().to_string()] =
                json!({"base": sha(GLOBAL_AGENTS.trim().as_bytes()), "version": VERSION});
        }
        save_manifest(&mut manifest)?;
    }
    lines.push(Line {
        action,
        path: agents,
        note,
    });
    let deps = dependencies();
    let path_note = eng_on_path();
    if json_format(args) {
        let data = json!({
            "version": VERSION, "dry_run": dry,
            "changes": lines.iter().map(|l| json!({"action": l.action, "path": l.path, "note": l.note})).collect::<Vec<_>>(),
            "dependencies": deps.iter().map(|(n, ok, kind)| json!({"name": n, "found": ok, "kind": kind})).collect::<Vec<_>>(),
            "eng_on_path": path_note,
        });
        println!(
            "{}",
            serde_json::to_string(
                &json!({"schema_version": 1, "ok": true, "data": data, "diagnostics": []})
            )?
        );
    } else {
        println!(
            "Engineering Core {VERSION} setup{}",
            if dry {
                " (dry run: nothing written)"
            } else {
                ""
            }
        );
        for l in &lines {
            println!("  {:<10} {} {}", l.action, tilde(&l.path), l.note);
        }
        println!("Dependencies:");
        for (n, ok, kind) in &deps {
            println!(
                "  {:<10} {:<8} {kind}",
                n,
                if *ok { "found" } else { "MISSING" }
            );
        }
        println!("  eng        {path_note}");
        if let Some(p) = profile {
            println!(
                "\nProfile {p} installed. Copy its helper scripts into an environment with\n    eng env stage NAME\n(attaching an environment does this as well), then see docs/profiles/{p}.md."
            );
        }
        print!("{NEXT_STEPS}");
    }
    Ok(if deps[0].1 { 0 } else { 1 })
}

// ---------------------------------------------------------------- agents CLI

fn simple_diff(old: &str, new: &str) {
    let (o, n): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    for l in &o {
        if !n.contains(l) {
            println!("- {l}");
        }
    }
    for l in &n {
        if !o.contains(l) {
            println!("+ {l}");
        }
    }
}

pub fn agents(project: &Path, args: &[String]) -> Result<i32> {
    let action = args.first().map(String::as_str).unwrap_or("status");
    let dry = flag(args, "--dry-run");
    let mut targets = vec![(util::pi_agent_dir()?.join("AGENTS.md"), GLOBAL_AGENTS)];
    if !flag(args, "--global") {
        if let Ok((_, module, _)) = crate::context::locate(project) {
            targets.push((module.join("AGENTS.md"), PROJECT_AGENTS));
        }
    }
    let mut manifest = load_manifest();
    for (path, body) in targets {
        match action {
            "status" => {
                let (a, note) = agents_plan(&path, body, &manifest, false)?;
                println!("{a:<10} {} {note}", tilde(&path));
            }
            "diff" => {
                println!("--- {}", tilde(&path));
                let current = fs::read_to_string(&path)
                    .ok()
                    .and_then(|t| find_block(&t))
                    .map(|x| x.2)
                    .unwrap_or_default();
                simple_diff(&current, body.trim());
            }
            "install" | "upgrade" => {
                let (a, note) = agents_plan(&path, body, &manifest, action == "upgrade")?;
                if !dry {
                    agents_apply(&path, body, a, &mut manifest)?;
                }
                println!(
                    "{a:<10} {} {note}{}",
                    tilde(&path),
                    if dry { " (dry run)" } else { "" }
                );
            }
            _ => bail!("Expected eng agents status|diff|install|upgrade [--global] [--dry-run]"),
        }
    }
    if matches!(action, "install" | "upgrade") && !dry {
        save_manifest(&mut manifest)?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn block_roundtrip() {
        let text = format!("user text\n\n{}tail\n", render_block("body"));
        let (s, e, inner) = find_block(&text).unwrap();
        assert_eq!(inner, "body");
        assert_eq!(&text[..s], "user text\n\n");
        assert_eq!(&text[e..], "tail\n");
    }
}
