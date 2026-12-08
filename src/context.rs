use crate::config::{Config, RuntimeConfig};
use crate::registry::Profile;
use anyhow::{bail, Context as _, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
#[derive(Debug, Serialize)]
pub struct Context {
    pub repository: PathBuf,
    pub module: PathBuf,
    pub workspace: PathBuf,
    pub build: PathBuf,
    pub config: PathBuf,
    pub digest: String,
    /// Registered shared environment, if the project names one.
    pub environment: Option<String>,
    /// Contention domain shared by every module using the same environment.
    pub resource_id: Option<String>,
    pub profile_path: Option<PathBuf>,
    /// Files referenced by task commands whose contents are part of the digest.
    pub trust_inputs: Vec<crate::inputs::Input>,
    #[serde(skip)]
    pub data: Config,
    #[serde(skip)]
    pub profile: Option<Profile>,
}
pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
// Resolve existing ancestors, including symlinks, even for a future build directory.
fn resolve(p: &Path) -> Result<PathBuf> {
    if p.exists() {
        return Ok(p.canonicalize()?);
    }
    let parent = p.parent().context("missing parent")?;
    let mut base = resolve(parent)?;
    match p.file_name() {
        Some(n) => base.push(n),
        None => bail!("invalid path"),
    }
    Ok(base)
}
fn git_root(start: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .arg("-C")
        .arg(start)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    PathBuf::from(String::from_utf8(out.stdout).ok()?.trim_end())
        .canonicalize()
        .ok()
}
/// Nearest `.pi/engineering.json`, bounded by the Git root; outside Git, by HOME
/// (or 32 ancestors). Returns (repository, module, config).
pub fn locate(start: &Path) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let start = start.canonicalize()?;
    let repo = git_root(&start);
    let home = crate::util::home().ok().and_then(|h| h.canonicalize().ok());
    let bound = |p: &Path| match (&repo, &home) {
        (Some(r), _) => p.starts_with(r),
        (None, Some(h)) if start.starts_with(h) => p.starts_with(h),
        _ => true,
    };
    let module = start
        .ancestors()
        .take(32)
        .take_while(|p| bound(p))
        .find(|p| p.join(".pi/engineering.json").is_file())
        .with_context(|| {
            format!(
                "No project configuration (.pi/engineering.json) {}; run `eng init`",
                if repo.is_some() {
                    "inside repository"
                } else {
                    "found"
                }
            )
        })?
        .to_path_buf();
    let config = module.join(".pi/engineering.json");
    Ok((repo.unwrap_or_else(|| module.clone()), module, config))
}
pub fn load(start: &Path) -> Result<Context> {
    let (repo, module, config) = locate(start)?;
    let raw = fs::read(&config)?;
    let mut data =
        Config::parse(&raw).with_context(|| format!("Configuration {}", config.display()))?;
    let workspace = resolve(&module.join(&data.workspace))?;
    let build = resolve(&module.join(&data.build_root))?;
    let (mut profile, mut profile_path, mut resource_id, mut digest_input) =
        (None, None, None, raw.clone());
    if let Some(name) = data.environment.clone() {
        let (p, praw, path) = crate::registry::load(&name)
            .with_context(|| format!("Configuration {}", config.display()))?;
        let workdir = p.map(&module)?;
        data.runtime = match p.execution.as_str() {
            "persistent" => RuntimeConfig::Runner {
                shared_dir: p.shared_dir.clone().context("profile without shared_dir")?,
                workdir,
            },
            _ => RuntimeConfig::Docker {
                container: p
                    .container_ref()
                    .context("profile without container")?
                    .to_owned(),
                workdir,
                setup: p.setup.clone(),
            },
        };
        // Approval binds the project configuration and the environment profile together.
        digest_input.extend_from_slice(b"\n\0engineering-core-profile\0");
        digest_input.extend_from_slice(&praw);
        resource_id = Some(p.resource());
        profile_path = Some(path);
        profile = Some(p);
    }
    // Scripts referenced by the tasks: looked up in the module, the AOSP root and the
    // environment's host root. Editing one of them invalidates the approval.
    let mut bases = vec![module.clone()];
    if let Some(r) = crate::discovery::aosp_root(&module) {
        bases.push(r);
    }
    if let Some(h) = profile
        .as_ref()
        .and_then(|p: &Profile| Path::new(&p.host_root).canonicalize().ok())
    {
        bases.push(h);
    }
    bases.dedup();
    let trust_inputs = crate::inputs::referenced(&bases, &build, &data.all_commands());
    digest_input.extend_from_slice(&crate::inputs::digest_bytes(&trust_inputs));
    Ok(Context {
        repository: repo,
        workspace,
        build,
        module,
        config,
        digest: digest(&digest_input),
        environment: data.environment.clone(),
        resource_id,
        profile_path,
        trust_inputs,
        data,
        profile,
    })
}
