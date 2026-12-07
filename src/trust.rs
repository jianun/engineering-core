use crate::context::{digest, Context as Project};
use anyhow::{bail, Context, Result};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
fn base() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("HOME").context("HOME missing")?)
            .join(".config/engineering-core/trust"),
    )
}
fn key(c: &Project, base: &Path) -> Result<PathBuf> {
    Ok(base.join(digest(
        c.config
            .to_str()
            .context("non UTF-8 configuration path")?
            .as_bytes(),
    )))
}
pub fn check(c: &Project) -> Result<()> {
    let k = key(c, &base()?)?;
    if fs::read_to_string(k).ok().as_deref() != Some(c.digest.as_str()) {
        bail!("Configuration not trusted; inspect it and run trust explicitly");
    }
    Ok(())
}
pub fn grant(c: &Project) -> Result<()> {
    let b = base()?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&b)?;
    let m = fs::symlink_metadata(&b)?;
    if !m.is_dir() || m.file_type().is_symlink() || m.permissions().mode() & 0o022 != 0 {
        bail!("unsafe trust directory");
    }
    fs::set_permissions(&b, fs::Permissions::from_mode(0o700))?;
    let k = key(c, &b)?;
    let tmp = b.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    ));
    let result = (|| -> Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(c.digest.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &k)?;
        fs::File::open(&b)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
