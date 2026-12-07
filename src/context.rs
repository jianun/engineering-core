use crate::config::Config;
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
    #[serde(skip)]
    pub data: Config,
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
pub fn load(start: &Path) -> Result<Context> {
    let start = start.canonicalize()?;
    let out = Command::new("git")
        .arg("-C")
        .arg(&start)
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !out.status.success() {
        bail!("not a Git repository");
    }
    let repo = PathBuf::from(String::from_utf8(out.stdout)?.trim_end()).canonicalize()?;
    let module = start
        .ancestors()
        .take_while(|p| p.starts_with(&repo))
        .find(|p| p.join(".pi/engineering.json").is_file())
        .context("No project configuration inside repository")?
        .to_path_buf();
    let config = module.join(".pi/engineering.json");
    let raw = fs::read(&config)?;
    let data = Config::parse(&raw)?;
    let workspace = resolve(&module.join(&data.workspace))?;
    let build = resolve(&module.join(&data.build_root))?;
    Ok(Context {
        repository: repo,
        workspace,
        build,
        module,
        config,
        digest: digest(&raw),
        data,
    })
}
