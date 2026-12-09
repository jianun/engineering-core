//! Shared environment registry: profiles under ~/.config/engineering-core/environments.
//! One registered SDK environment is shared by every module below its host root;
//! modules map into it by relative path and serialize on its resource ID.
use crate::util::{self, atomic_write, flag, json_format, opt, private_dir, tilde, valid_name};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn one() -> u32 {
    1
}
fn docker() -> String {
    "docker".into()
}
fn persistent() -> String {
    "persistent".into()
}
fn external() -> String {
    "external".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default = "one")]
    pub schema_version: u32,
    pub id: String,
    /// host | docker
    #[serde(default = "docker")]
    pub location: String,
    /// direct | persistent
    #[serde(default = "persistent")]
    pub execution: String,
    /// external (user owns SDK/container) | managed
    #[serde(default = "external")]
    pub ownership: String,
    pub host_root: String,
    pub runtime_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_shared_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_id: Option<String>,
    /// Direct Docker only: script sourced before each command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
}

impl Profile {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!(
                "environment {}: unsupported schema_version {}",
                self.id,
                self.schema_version
            );
        }
        if !valid_name(&self.id) {
            bail!(
                "invalid environment name {:?}; expected ^[a-z][a-z0-9_-]{{0,31}}$",
                self.id
            );
        }
        if !["host", "docker"].contains(&self.location.as_str()) {
            bail!("environment {}: location must be host or docker", self.id);
        }
        if !["direct", "persistent"].contains(&self.execution.as_str()) {
            bail!(
                "environment {}: execution must be direct or persistent",
                self.id
            );
        }
        if !["external", "managed"].contains(&self.ownership.as_str()) {
            bail!(
                "environment {}: ownership must be external or managed",
                self.id
            );
        }
        let abs =
            |s: &str| s.starts_with('/') && !s.contains('\0') && !s.split('/').any(|c| c == "..");
        if !abs(&self.host_root) || !abs(&self.runtime_root) {
            bail!(
                "environment {}: host_root and runtime_root must be absolute paths without '..'",
                self.id
            );
        }
        if self.execution == "persistent" {
            match (&self.shared_dir, &self.runtime_shared_dir) {
                (Some(a), Some(b)) if abs(a) && abs(b) => {}
                _ => bail!("environment {}: persistent execution requires absolute shared_dir and runtime_shared_dir", self.id),
            }
        }
        if self.location == "docker" && self.execution == "direct" && self.container_ref().is_none()
        {
            bail!(
                "environment {}: direct Docker execution requires a container",
                self.id
            );
        }
        if self.location == "host" && self.execution == "direct" {
            bail!(
                "environment {}: host direct execution needs no environment; omit \"environment\"",
                self.id
            );
        }
        Ok(())
    }
    /// Prefer the immutable full ID over the mutable container name.
    pub fn container_ref(&self) -> Option<&str> {
        self.container_id.as_deref().or(self.container.as_deref())
    }
    pub fn resource(&self) -> String {
        self.resource_id.clone().unwrap_or_else(|| {
            format!(
                "{}:{}:{}",
                self.location,
                self.container_id.as_deref().unwrap_or("host"),
                self.runtime_root
            )
        })
    }
    /// Map a host module directory into the runtime file system.
    pub fn map(&self, module: &Path) -> Result<String> {
        let host = Path::new(&self.host_root).canonicalize().with_context(|| {
            format!(
                "environment {}: host_root {} is not accessible",
                self.id, self.host_root
            )
        })?;
        let rel = module.strip_prefix(&host).map_err(|_| {
            anyhow::anyhow!(
                "module {} is outside environment {} (host_root {})",
                module.display(),
                self.id,
                host.display()
            )
        })?;
        util::runtime_join(&self.runtime_root, rel)
    }
}

fn profile_path(name: &str) -> Result<PathBuf> {
    if !valid_name(name) {
        bail!("invalid environment name {name:?}; expected ^[a-z][a-z0-9_-]{{0,31}}$");
    }
    Ok(util::environments_dir()?.join(format!("{name}.json")))
}
fn pending_path(name: &str) -> Result<PathBuf> {
    Ok(util::environments_dir()?.join(format!(".{name}.pending.json")))
}

/// Load a published profile and its raw bytes (the bytes feed the approval digest).
pub fn load(name: &str) -> Result<(Profile, Vec<u8>, PathBuf)> {
    let path = profile_path(name)?;
    let raw = fs::read(&path).with_context(|| {
        format!("environment {name} is not registered; run `eng env attach {name}` or `eng env register {name}`")
    })?;
    let p: Profile = serde_json::from_slice(&raw)
        .with_context(|| format!("invalid profile {}", path.display()))?;
    if p.id != name {
        bail!("profile {} declares id {:?}", path.display(), p.id);
    }
    p.validate()?;
    Ok((p, raw, path))
}

pub fn list() -> Result<Vec<Profile>> {
    let dir = util::environments_dir()?;
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(&dir) else {
        return Ok(out);
    };
    for e in rd {
        let n = e?.file_name().to_string_lossy().into_owned();
        if let Some(name) = n.strip_suffix(".json").filter(|s| !s.starts_with('.')) {
            match load(name) {
                Ok((p, _, _)) => out.push(p),
                Err(e) => eprintln!("warning: skipping {n}: {e:#}"),
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

fn publish(p: &Profile) -> Result<PathBuf> {
    p.validate()?;
    private_dir(&util::environments_dir()?)?;
    let path = profile_path(&p.id)?;
    atomic_write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(p)?).as_bytes(),
        0o600,
    )?;
    Ok(path)
}

// ---------------------------------------------------------------- Docker inspection

pub struct Container {
    pub id: String,
    pub name: String,
    pub running: bool,
    /// Bind mounts: canonical host source, container destination.
    pub mounts: Vec<(PathBuf, String)>,
}

pub fn inspect(reference: &str) -> Result<Container> {
    if reference.is_empty() || reference.starts_with('-') {
        bail!("invalid container reference");
    }
    let out = Command::new("docker")
        .args([
            "inspect",
            "--type",
            "container",
            "--format",
            "{{json .}}",
            reference,
        ])
        .output()
        .context("docker is not available")?;
    if !out.status.success() {
        bail!(
            "container {reference} not found: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let v: Value = serde_json::from_slice(&out.stdout)?;
    let id = v["Id"].as_str().unwrap_or("").to_owned();
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("cannot resolve container identity for {reference}");
    }
    let mounts = v["Mounts"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|m| m["Type"] == "bind")
                .filter_map(|m| {
                    let src = PathBuf::from(m["Source"].as_str()?).canonicalize().ok()?;
                    Some((src, m["Destination"].as_str()?.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Container {
        id,
        name: v["Name"]
            .as_str()
            .unwrap_or("")
            .trim_start_matches('/')
            .to_owned(),
        running: v["State"]["Running"].as_bool().unwrap_or(false),
        mounts,
    })
}

impl Container {
    /// Longest bind mount containing `path`: (mount source, runtime path of `path`).
    pub fn map(&self, path: &Path) -> Option<(PathBuf, String)> {
        self.mounts
            .iter()
            .filter(|(src, _)| path.starts_with(src))
            .max_by_key(|(src, _)| src.as_os_str().len())
            .and_then(|(src, dst)| {
                Some((
                    src.clone(),
                    util::runtime_join(dst, path.strip_prefix(src).ok()?).ok()?,
                ))
            })
    }
}

/// Running containers whose bind mounts contain `path`.
fn containers_for(path: &Path) -> Result<Vec<Container>> {
    let out = Command::new("docker")
        .args(["ps", "-q", "--no-trunc"])
        .output()
        .context("docker is not available")?;
    if !out.status.success() {
        bail!(
            "docker ps failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let mut found = Vec::new();
    for id in String::from_utf8(out.stdout)?.split_whitespace() {
        if let Ok(c) = inspect(id) {
            if c.map(path).is_some() {
                found.push(c);
            }
        }
    }
    Ok(found)
}

/// Verify a profile's container still has the recorded identity and is running.
pub fn verify_container(p: &Profile) -> Result<()> {
    if p.location != "docker" {
        return Ok(());
    }
    let Some(r) = p.container_ref() else {
        return Ok(());
    };
    let c = inspect(r)?;
    if let Some(id) = &p.container_id {
        if &c.id != id {
            bail!(
                "environment {}: container identity changed; reattach with `eng env attach {}`",
                p.id,
                p.id
            );
        }
    }
    if !c.running {
        bail!("environment {}: container {} is not running", p.id, c.name);
    }
    Ok(())
}

// ---------------------------------------------------------------- runner readiness

/// Read-only runner probe over the host side of the mailbox.
pub fn runner_state(shared: &Path) -> (&'static str, Value) {
    let ready = fs::read_to_string(shared.join("ready")).unwrap_or_default();
    let age = fs::metadata(shared.join("heartbeat"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok());
    let busy = fs::read_dir(shared).ok().is_some_and(|rd| {
        rd.flatten().any(|e| {
            e.path().join("claimed").exists()
                && !e.path().join("result").exists()
                && !e.path().join("result.json").exists()
        })
    });
    // A quiet heartbeat alone is not "stale": a heavy build can starve it for tens of seconds
    // while the runner is alive. The runner's lock (held for its whole life) decides.
    let quiet = age.is_none_or(|a| a > Duration::from_secs(5));
    let lock = if !ready.trim().is_empty() && quiet {
        crate::tmux_task::runner_lock_held(shared)
    } else {
        None
    };
    let alive = matches!(
        crate::tmux_task::judge(age, lock, Duration::ZERO),
        crate::tmux_task::Judgement::Alive
    );
    let state = match (ready.trim().is_empty(), alive) {
        (true, _) => "stopped",
        (false, true) if busy => "busy",
        (false, true) => "ready",
        _ => "stale",
    };
    (
        state,
        json!({"runner_pid": ready.trim(), "heartbeat_age_ms": age.map(|a| a.as_millis() as u64),
               "lock": match lock { Some(true) => "held", Some(false) => "free", None => "not checked" }}),
    )
}

pub fn status(p: &Profile) -> Value {
    let container = if p.location == "docker" {
        match verify_container(p) {
            Ok(()) => json!("verified"),
            Err(e) => json!(format!("{e:#}")),
        }
    } else {
        Value::Null
    };
    let (state, runner) = match (&p.execution[..], &p.shared_dir) {
        ("persistent", Some(s)) => {
            let (st, r) = runner_state(Path::new(s));
            (st, r)
        }
        _ => ("direct", Value::Null),
    };
    let state = if container.is_string() && container != "verified" {
        "unavailable"
    } else {
        state
    };
    json!({"name": p.id, "state": state, "execution": p.execution, "location": p.location,
           "container": container, "runner": runner, "resource_id": p.resource()})
}

// ---------------------------------------------------------------- attach

fn attach_instructions(p: &Profile) -> String {
    let rs = p.runtime_shared_dir.as_deref().unwrap_or("");
    let place = match &p.container {
        Some(c) => format!("the terminal inside container {c} where you already ran your build setup (e.g. `source build/envsetup.sh && lunch ...`)"),
        None => "the terminal where you already ran your build setup (e.g. `source build/envsetup.sh && lunch ...`)".into(),
    };
    format!("In {place}, run:\n\n    bash {rs}/bin/eng-attach.sh {rs}\n")
}

/// Names the runner scripts use in `bin/`; a helper may not replace them.
const RESERVED: [&str; 3] = [
    "engineering-runner.sh",
    "engineering-runner-worker.sh",
    "eng-attach.sh",
];
const HELPER_MAX_BYTES: u64 = 1024 * 1024;
const HELPER_MANIFEST: &str = ".helpers";

pub fn helper_name_ok(n: &str) -> bool {
    let b = n.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
        && !RESERVED.contains(&n)
}

/// Directory the user (or an installed profile) keeps helper scripts in.
pub fn helpers_dir() -> Result<PathBuf> {
    Ok(util::config_dir()?.join("helpers"))
}

/// Copy the helper scripts from `~/.config/engineering-core/helpers/` into the
/// environment's `bin/` (private, 0700), so tasks can run them inside the container.
/// Symlinks, oversized files and unsafe names are skipped with a warning. Helpers staged
/// earlier and since removed are deleted again (only those recorded in the manifest).
fn stage_helpers(bin: &Path) -> Result<Vec<String>> {
    let mut staged = Vec::new();
    let src = helpers_dir()?;
    if let Ok(rd) = fs::read_dir(&src) {
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for n in names {
            let path = src.join(&n);
            let md = fs::symlink_metadata(&path)?;
            if !helper_name_ok(&n) {
                if !n.starts_with('.') {
                    eprintln!("warning: helper {n} skipped (unsafe or reserved name)");
                }
            } else if !md.is_file() {
                eprintln!(
                    "warning: helper {n} skipped (not a regular file; symlinks are not followed)"
                );
            } else if md.len() > HELPER_MAX_BYTES {
                eprintln!("warning: helper {n} skipped (larger than 1 MiB)");
            } else {
                atomic_write(&bin.join(&n), &fs::read(&path)?, 0o700)?;
                staged.push(n);
            }
        }
    }
    let manifest = bin.join(HELPER_MANIFEST);
    if let Ok(old) = fs::read_to_string(&manifest) {
        for n in old
            .lines()
            .filter(|n| helper_name_ok(n) && !staged.iter().any(|s| s == n))
        {
            let p = bin.join(n);
            if fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()) {
                let _ = fs::remove_file(p);
            }
        }
    }
    atomic_write(
        &manifest,
        format!("{}\n", staged.join("\n")).as_bytes(),
        0o600,
    )?;
    Ok(staged)
}

fn stage(shared: &Path) -> Result<Vec<String>> {
    private_dir(shared)?;
    let bin = shared.join("bin");
    private_dir(&bin)?;
    for (n, body) in [
        ("engineering-runner.sh", crate::bootstrap::RUNNER),
        (
            "engineering-runner-worker.sh",
            crate::bootstrap::RUNNER_WORKER,
        ),
        ("eng-attach.sh", crate::bootstrap::ATTACH),
    ] {
        atomic_write(&bin.join(n), body.as_bytes(), 0o700)?;
    }
    stage_helpers(&bin)
}

fn canon(s: &str) -> Result<PathBuf> {
    Path::new(s)
        .canonicalize()
        .with_context(|| format!("path {s} is not accessible"))
}

fn attach(name: &str, project: &Path, args: &[String]) -> Result<i32> {
    if flag(args, "--verify") {
        return verify_pending(name).map(|_| 0);
    }
    let existing = load(name).ok().map(|x| x.0);
    let no_docker =
        flag(args, "--no-docker") || existing.as_ref().is_some_and(|p| p.location == "host");
    let explicit_host = opt(args, "--host-root");
    let target = match (explicit_host, &existing) {
        (Some(h), _) => canon(h)?,
        (None, Some(p)) => canon(&p.host_root)?,
        (None, None) => project.canonicalize()?,
    };
    let (location, container, host_root, runtime_root) = if no_docker {
        let rt = opt(args, "--runtime-root")
            .map(str::to_owned)
            .or_else(|| existing.as_ref().map(|p| p.runtime_root.clone()))
            .unwrap_or_else(|| target.display().to_string());
        ("host", None, target, rt)
    } else {
        let c = match opt(args, "--container")
            .or(existing.as_ref().and_then(|p| p.container.as_deref()))
        {
            Some(r) => inspect(r)?,
            None => {
                let mut found = containers_for(&target)?;
                match found.len() {
                    1 => found.remove(0),
                    0 => bail!(
                        "no running container bind-mounts {}; pass --container NAME (and --runtime-root PATH if not a bind mount) or --no-docker",
                        target.display()
                    ),
                    _ => bail!(
                        "several containers mount {}: {}; pass --container NAME",
                        target.display(),
                        found.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                }
            }
        };
        if !c.running {
            bail!(
                "container {} is not running; start it and initialize the SDK first",
                c.name
            );
        }
        if let Some(prev) = existing.as_ref().and_then(|p| p.container_id.as_deref()) {
            if prev != c.id {
                eprintln!("note: container {} was replaced (new ID {}); the profile will be updated after verification", c.name, &c.id[..12]);
            }
        }
        let (host_root, runtime_root) = match opt(args, "--runtime-root") {
            Some(rt) => (target, rt.to_owned()),
            None => {
                let (src, mapped) = c.map(&target).with_context(|| {
                    format!(
                        "{} is not inside a bind mount of {}; pass --runtime-root PATH",
                        target.display(),
                        c.name
                    )
                })?;
                // Default to the whole mount, so every module below it shares the environment.
                if explicit_host.is_some() || existing.is_some() {
                    (target, mapped)
                } else {
                    let root = c.map(&src).map(|x| x.1).unwrap_or(mapped);
                    (src, root)
                }
            }
        };
        ("docker", Some(c), host_root, runtime_root)
    };
    let shared = match (
        opt(args, "--mailbox"),
        existing.as_ref().and_then(|p| p.shared_dir.clone()),
    ) {
        (Some(m), _) => PathBuf::from(m),
        (None, Some(s)) => PathBuf::from(s),
        (None, None) => host_root.join(".eng-mailbox").join(name),
    };
    let runtime_shared = match (
        opt(args, "--runtime-mailbox"),
        shared.strip_prefix(&host_root),
    ) {
        (Some(r), _) => r.to_owned(),
        (None, Ok(rel)) => util::runtime_join(&runtime_root, rel)?,
        (None, Err(_)) => bail!(
            "mailbox {} is outside host_root; pass --runtime-mailbox PATH",
            shared.display()
        ),
    };
    let profile = Profile {
        schema_version: 1,
        id: name.to_owned(),
        location: location.into(),
        execution: "persistent".into(),
        ownership: "external".into(),
        host_root: host_root.display().to_string(),
        runtime_root,
        shared_dir: Some(shared.display().to_string()),
        runtime_shared_dir: Some(runtime_shared),
        container: container.as_ref().map(|c| c.name.clone()),
        container_id: container.as_ref().map(|c| c.id.clone()),
        setup: None,
        resource_id: opt(args, "--resource-id")
            .map(str::to_owned)
            .or(existing.and_then(|p| p.resource_id)),
    };
    profile.validate()?;
    if flag(args, "--dry-run") {
        println!("{}", serde_json::to_string_pretty(&profile)?);
        print!("{}", attach_instructions(&profile));
        return Ok(0);
    }
    let created_parent = shared
        .parent()
        .is_some_and(|p| p.file_name() == Some(".eng-mailbox".as_ref()) && !p.exists());
    let helpers = stage(&shared)?;
    if created_parent {
        let _ = fs::write(shared.parent().unwrap().join(".gitignore"), "*\n");
    }
    let challenge = uuid::Uuid::new_v4().simple().to_string();
    let _ = fs::remove_file(shared.join("attach-response"));
    atomic_write(&shared.join("challenge"), challenge.as_bytes(), 0o600)?;
    private_dir(&util::environments_dir()?)?;
    atomic_write(
        &pending_path(name)?,
        serde_json::to_vec_pretty(&json!({"profile": profile, "challenge": challenge}))?.as_slice(),
        0o600,
    )?;
    println!("Prepared environment {name}:");
    println!("  host root     {}", tilde(&host_root));
    println!("  runtime root  {}", profile.runtime_root);
    println!("  mailbox       {}", tilde(&shared));
    if !helpers.is_empty() {
        println!("  helpers       {}", helpers.join(", "));
    }
    if let Some(c) = &container {
        println!("  container     {} ({})", c.name, &c.id[..12]);
    }
    println!();
    print!("{}", attach_instructions(&profile));
    if flag(args, "--no-wait") {
        println!("\nThen confirm on the host with: eng env attach {name} --verify");
        return Ok(0);
    }
    let timeout: u64 = opt(args, "--timeout")
        .map(str::parse)
        .transpose()?
        .unwrap_or(600);
    println!("\nWaiting up to {timeout}s for the runner handshake (Ctrl-C to stop waiting; resume with --verify)...");
    let end = Instant::now() + Duration::from_secs(timeout);
    loop {
        if shared.join("attach-response").exists() {
            return verify_pending(name).map(|_| 0);
        }
        if Instant::now() >= end {
            bail!("no handshake within {timeout}s; run the command above, then `eng env attach {name} --verify`");
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// Complete an attach: challenge, runner liveness and container identity must all hold.
fn verify_pending(name: &str) -> Result<Profile> {
    let pending_file = pending_path(name)?;
    let pending: Value =
        serde_json::from_slice(&fs::read(&pending_file).with_context(|| {
            format!("no pending attach for {name}; run `eng env attach {name}`")
        })?)?;
    let profile: Profile = serde_json::from_value(pending["profile"].clone())?;
    let challenge = pending["challenge"]
        .as_str()
        .context("corrupt pending attach")?;
    let shared = PathBuf::from(profile.shared_dir.as_deref().context("missing mailbox")?);
    let response = fs::read_to_string(shared.join("attach-response"))
        .context("runner has not answered yet; run the printed eng-attach.sh command in the container terminal where envsetup/lunch is done")?;
    let mut parts = response.split_whitespace();
    if parts.next() != Some(challenge) {
        bail!("attach challenge mismatch; the mailbox is not the one prepared for {name}. Re-run `eng env attach {name}`");
    }
    let pid = parts.next().unwrap_or("").to_owned();
    let generation = parts.next().unwrap_or("").to_owned();
    let (state, runner) = runner_state(&shared);
    if state != "ready" && state != "busy" {
        bail!(
            "runner answered but is {state}; inspect {}/runner.log",
            shared.display()
        );
    }
    verify_container(&profile)?;
    let path = publish(&profile)?;
    let runtime_state = util::state_dir()?.join("environments");
    private_dir(&runtime_state)?;
    atomic_write(
        &runtime_state.join(format!("{name}.json")),
        serde_json::to_vec(&json!({"generation": generation, "runner_pid": pid, "runner": runner,
            "attached_at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs()}))?
        .as_slice(),
        0o600,
    )?;
    let _ = fs::remove_file(shared.join("challenge"));
    let _ = fs::remove_file(&pending_file);
    println!(
        "Environment {name} attached and registered: {}",
        tilde(&path)
    );
    println!("Runner pid {pid}, generation {generation}. Use it from a module with: eng init --environment {name}");
    Ok(profile)
}

// ---------------------------------------------------------------- register (explicit)

fn register(name: &str, args: &[String]) -> Result<i32> {
    let pos = util::positional(
        args,
        &[
            "--host-root",
            "--runtime-root",
            "--mailbox",
            "--runtime-mailbox",
            "--container",
            "--execution",
            "--setup",
            "--resource-id",
            "--format",
        ],
    );
    // Legacy positional form: NAME HOST_ROOT RUNTIME_ROOT HOST_MAILBOX
    let host = opt(args, "--host-root")
        .or(pos.get(1).copied())
        .context("missing --host-root")?;
    let execution = opt(args, "--execution").unwrap_or("persistent");
    let container = match opt(args, "--container") {
        Some(c) => Some(inspect(c)?),
        None => None,
    };
    let host_root = canon(host)?;
    let runtime_root = match (
        opt(args, "--runtime-root").or(pos.get(2).copied()),
        &container,
    ) {
        (Some(r), _) => r.to_owned(),
        (None, Some(c)) => c
            .map(&host_root)
            .map(|x| x.1)
            .context("host root is not bind-mounted; pass --runtime-root")?,
        (None, None) => bail!("missing --runtime-root"),
    };
    let (shared, runtime_shared) = if execution == "persistent" {
        let s = opt(args, "--mailbox")
            .or(pos.get(3).copied())
            .map(PathBuf::from)
            .unwrap_or(host_root.join(".eng-mailbox").join(name));
        let rs = match (opt(args, "--runtime-mailbox"), s.strip_prefix(&host_root)) {
            (Some(r), _) => r.to_owned(),
            (None, Ok(rel)) => util::runtime_join(&runtime_root, rel)?,
            (None, Err(_)) => bail!("mailbox is outside host_root; pass --runtime-mailbox"),
        };
        (Some(s.display().to_string()), Some(rs))
    } else {
        (None, None)
    };
    let p = Profile {
        schema_version: 1,
        id: name.into(),
        location: if container.is_some() {
            "docker"
        } else {
            "host"
        }
        .into(),
        execution: execution.into(),
        ownership: "external".into(),
        host_root: host_root.display().to_string(),
        runtime_root,
        shared_dir: shared,
        runtime_shared_dir: runtime_shared,
        container: container.as_ref().map(|c| c.name.clone()),
        container_id: container.as_ref().map(|c| c.id.clone()),
        setup: opt(args, "--setup").map(str::to_owned),
        resource_id: opt(args, "--resource-id").map(str::to_owned),
    };
    p.validate()?;
    if flag(args, "--dry-run") {
        println!("{}", serde_json::to_string_pretty(&p)?);
        return Ok(0);
    }
    let mut helpers = Vec::new();
    if let Some(s) = &p.shared_dir {
        helpers = stage(Path::new(s))?;
    }
    let path = publish(&p)?;
    println!("Registered environment {name}: {}", tilde(&path));
    if !helpers.is_empty() {
        println!("Staged helpers: {}", helpers.join(", "));
    }
    if p.execution == "persistent" {
        println!("Start its runner in the terminal where your build setup (envsetup/lunch) is done:\n\n    bash {}/bin/engineering-runner.sh start {}\n", p.runtime_shared_dir.as_deref().unwrap(), p.runtime_shared_dir.as_deref().unwrap());
        println!("(or use `eng env attach {name}` for a verified handshake)");
    }
    Ok(0)
}

// ---------------------------------------------------------------- CLI

fn print_list(args: &[String]) -> Result<i32> {
    let rows: Vec<Value> = list()?
        .iter()
        .map(|p| {
            let mut s = status(p);
            s["host_root"] = json!(p.host_root);
            s["runtime_root"] = json!(p.runtime_root);
            s["container_name"] = json!(p.container);
            s
        })
        .collect();
    if json_format(args) {
        util::print_json(&json!(rows))?;
        return Ok(0);
    }
    if rows.is_empty() {
        println!("No build environments registered. If you build inside a Docker container: cd to the source checkout mounted into it and run `eng env attach NAME`.");
        return Ok(0);
    }
    println!(
        "{:<16} {:<11} {:<11} {:<20} HOST ROOT",
        "NAME", "STATE", "EXECUTION", "CONTAINER"
    );
    for r in rows {
        println!(
            "{:<16} {:<11} {:<11} {:<20} {}",
            r["name"].as_str().unwrap_or(""),
            r["state"].as_str().unwrap_or(""),
            r["execution"].as_str().unwrap_or(""),
            r["container_name"].as_str().unwrap_or("-"),
            tilde(Path::new(r["host_root"].as_str().unwrap_or("")))
        );
    }
    Ok(0)
}

fn profile_action(p: &Profile, action: &str, args: &[String]) -> Result<i32> {
    match action {
        "status" => {
            let s = status(p);
            let ok = matches!(s["state"].as_str(), Some("ready" | "busy" | "direct"));
            if json_format(args) {
                util::print_json(&s)?;
            } else {
                println!("{}: {}", p.id, s["state"].as_str().unwrap_or("?"));
                if s["state"] == "stopped" || s["state"] == "stale" {
                    print!("{}", attach_instructions(p));
                }
            }
            Ok(if ok { 0 } else { 1 })
        }
        "show" => {
            println!("{}", serde_json::to_string_pretty(p)?);
            Ok(0)
        }
        "logs" => {
            let s = p
                .shared_dir
                .as_deref()
                .context("direct environment has no runner log")?;
            let text = fs::read_to_string(Path::new(s).join("runner.log")).unwrap_or_default();
            let lines: Vec<_> = text.lines().collect();
            for l in &lines[lines.len().saturating_sub(100)..] {
                println!("{l}");
            }
            Ok(0)
        }
        // External ownership: only the attached runner may be stopped; never the container.
        "stop" => {
            let s = p
                .shared_dir
                .as_deref()
                .context("direct environment has no runner")?;
            fs::write(Path::new(s).join("stop-request"), b"")?;
            println!("Stop requested for runner of {} (it finishes the current task first). The container is untouched.", p.id);
            Ok(0)
        }
        "start" | "restart" => {
            eprintln!("Environment {} is externally owned: eng never initializes the SDK or restarts the container.", p.id);
            eprint!("{}", attach_instructions(p));
            eprintln!(
                "Prepare a new handshake first with: eng env attach {}",
                p.id
            );
            Ok(1)
        }
        _ => bail!("unknown env action {action}"),
    }
}

const USAGE: &str = "eng env attach NAME [--container C] [--host-root PATH] [--runtime-root PATH] [--no-docker] [--no-wait|--verify] [--dry-run]
eng env register NAME --host-root PATH [--runtime-root PATH] [--container C] [--execution direct|persistent] [--setup FILE] [--mailbox PATH]
eng env stage NAME                 (re-copy helper scripts from ~/.config/engineering-core/helpers/ into the environment)
eng env list [--format json]
eng env show|status|logs|stop|start|restart [NAME] [--format json]
eng env remove NAME";

pub fn dispatch(project: &Path, args: &[String]) -> Result<i32> {
    let action = args.first().map(String::as_str).unwrap_or("status");
    let rest = &args[args.len().min(1)..];
    let name = rest
        .first()
        .filter(|s| !s.starts_with("--"))
        .map(String::as_str);
    match action {
        "--help" | "-h" | "help" => {
            println!("{USAGE}");
            Ok(0)
        }
        "list" => print_list(rest),
        "attach" => attach(name.context("missing environment name")?, project, rest),
        "register" => register(name.context("missing environment name")?, rest),
        "stage" => {
            let n = name.context("missing environment name")?;
            let (p, _, _) = load(n)?;
            let shared = p
                .shared_dir
                .as_deref()
                .context("a direct environment has no mailbox to stage helpers into")?;
            let helpers = stage(Path::new(shared))?;
            if helpers.is_empty() {
                println!(
                    "No helpers in {} (nothing staged). Runner scripts are up to date.",
                    tilde(&helpers_dir()?)
                );
            } else {
                println!(
                    "Staged {} helper(s) into {}/bin: {}",
                    helpers.len(),
                    tilde(Path::new(shared)),
                    helpers.join(", ")
                );
            }
            Ok(0)
        }
        "remove" => {
            let n = name.context("missing environment name")?;
            let path = profile_path(n)?;
            fs::remove_file(&path).with_context(|| format!("environment {n} is not registered"))?;
            println!(
                "Removed profile {} (mailbox and runner untouched).",
                tilde(&path)
            );
            Ok(0)
        }
        "show" | "status" | "logs" | "stop" | "start" | "restart" => {
            if let Some(n) = name {
                return profile_action(&load(n)?.0, action, rest);
            }
            let c = crate::context::load(project)?;
            match &c.profile {
                Some(p) => profile_action(p, action, rest),
                None if action == "show" => bail!("project does not use a registered environment"),
                None => crate::environment::dispatch(&c, action),
            }
        }
        _ => bail!("unknown env action {action}\n{USAGE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p() -> Profile {
        serde_json::from_value(
            json!({"id":"phx","host_root":"/","runtime_root":"/workspace",
            "shared_dir":"/m","runtime_shared_dir":"/workspace/m"}),
        )
        .unwrap()
    }
    #[test]
    fn legacy_profile_defaults() {
        let p = p();
        p.validate().unwrap();
        assert_eq!(
            (p.location.as_str(), p.execution.as_str()),
            ("docker", "persistent")
        );
        assert_eq!(p.resource(), "docker:host:/workspace");
    }
    #[test]
    fn mapping() {
        let p = p();
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        let rt = p.map(&tmp).unwrap();
        assert!(rt.starts_with("/workspace/"));
    }
    #[test]
    fn rejects_invalid() {
        let mut q = p();
        q.runtime_shared_dir = None;
        assert!(q.validate().is_err());
        let mut q = p();
        q.host_root = "/a/../b".into();
        assert!(q.validate().is_err());
        assert!(serde_json::from_value::<Profile>(
            json!({"id":"x","host_root":"/","runtime_root":"/","bogus":1})
        )
        .is_err());
    }
    #[test]
    fn mount_selection_prefers_longest() {
        let c = Container {
            id: "x".into(),
            name: "c".into(),
            running: true,
            mounts: vec![
                (PathBuf::from("/a"), "/w".into()),
                (PathBuf::from("/a/b"), "/deep".into()),
            ],
        };
        assert_eq!(c.map(Path::new("/a/b/c")).unwrap().1, "/deep/c");
        assert_eq!(c.map(Path::new("/a/x")).unwrap().1, "/w/x");
        assert!(c.map(Path::new("/z")).is_none());
    }

    #[test]
    fn a_quiet_heartbeat_with_a_held_lock_is_alive_not_stale() {
        use std::os::fd::AsRawFd;
        let d = std::env::temp_dir().join(format!("eng-rs-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        let state = || runner_state(&d);
        assert_eq!(state().0, "stopped", "no runner registered");
        fs::write(d.join("ready"), "4242\n").unwrap();
        let hb = d.join("heartbeat");
        fs::write(&hb, "").unwrap();
        assert_eq!(state().0, "ready", "fresh heartbeat");
        // The heartbeat goes quiet for a minute (a heavy build starving the runner).
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&hb)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let lock = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(d.join("runner.lock"))
            .unwrap();
        assert_eq!(
            state().0,
            "stale",
            "quiet and nobody holds the lock: the runner is gone"
        );
        assert_eq!(
            unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        let (st, info) = state();
        assert_eq!(
            (st, info["lock"].as_str()),
            ("ready", Some("held")),
            "quiet but alive"
        );
        // A claimed job without a result makes it busy.
        fs::create_dir_all(d.join("0123456789abcdef0123456789abcdef")).unwrap();
        fs::write(d.join("0123456789abcdef0123456789abcdef/claimed"), "").unwrap();
        assert_eq!(state().0, "busy");
        drop(lock);
        // The lock is released when the last copy of the open file goes away. A child forked by a
        // parallel test thread holds one until it execs, so wait (briefly) instead of expecting
        // the release to be instant.
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while state().0 != "stale" && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(state().0, "stale", "the runner died: its lock is free");
        fs::remove_dir_all(d).unwrap();
    }
}
