//! Shared paths, atomic private writes and argument helpers.
use anyhow::{bail, Context, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

pub fn home() -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("HOME").context("HOME missing")?,
    ))
}
/// Global configuration: profiles, scripts, policies, trust and install manifest.
pub fn config_dir() -> Result<PathBuf> {
    Ok(home()?.join(".config/engineering-core"))
}
pub fn environments_dir() -> Result<PathBuf> {
    Ok(config_dir()?.join("environments"))
}
pub fn state_dir() -> Result<PathBuf> {
    Ok(home()?.join(".local/state/engineering-core"))
}
/// Pi agent directory; honours Pi's documented override.
pub fn pi_agent_dir() -> Result<PathBuf> {
    match std::env::var_os("PI_CODING_AGENT_DIR") {
        Some(p) if !p.is_empty() => Ok(PathBuf::from(p)),
        _ => Ok(home()?.join(".pi/agent")),
    }
}

/// Create a private directory (0700 for newly created components) and reject symlinks.
pub fn private_dir(p: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)?;
    let m = fs::symlink_metadata(p)?;
    if !m.is_dir() || m.file_type().is_symlink() {
        bail!("unsafe directory {}", p.display());
    }
    Ok(())
}

/// Same-directory atomic replacement. Never follows or replaces a symlink.
pub fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().context("path without parent")?;
    if !dir.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("refusing to replace symlink {}", path.display());
    }
    let name = path
        .file_name()
        .context("path without file name")?
        .to_string_lossy();
    let tmp = dir.join(format!(".{}.tmp-{}", name, uuid::Uuid::new_v4().simple()));
    let result = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
        fs::rename(&tmp, path)?;
        File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn sha(bytes: &[u8]) -> String {
    crate::context::digest(bytes)
}

/// Names of environments and tasks: `^[a-z][a-z0-9_-]{0,31}$`.
pub fn valid_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

pub fn opt<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == key).map(|w| w[1].as_str())
}
pub fn flag(args: &[String], key: &str) -> bool {
    args.iter().any(|a| a == key)
}
pub fn json_format(args: &[String]) -> bool {
    opt(args, "--format") == Some("json")
}
/// Positional arguments, skipping `--key value` pairs for the listed value options.
pub fn positional<'a>(args: &'a [String], valued: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if valued.contains(&a) {
            i += 2;
            continue;
        }
        if !a.starts_with("--") {
            out.push(a);
        }
        i += 1;
    }
    out
}

pub fn which(cmd: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(cmd))
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

pub fn interactive() -> bool {
    unsafe { libc::isatty(0) == 1 && libc::isatty(2) == 1 }
}

/// Join a POSIX runtime root with a relative host path, rejecting traversal.
pub fn runtime_join(root: &str, rel: &Path) -> Result<String> {
    let mut out = root.trim_end_matches('/').to_owned();
    for c in rel.components() {
        match c {
            Component::Normal(s) => {
                out.push('/');
                out.push_str(s.to_str().context("non UTF-8 path")?);
            }
            Component::CurDir => {}
            _ => bail!("unsafe relative path {}", rel.display()),
        }
    }
    if out.is_empty() {
        out.push('/');
    }
    Ok(out)
}

/// Display paths below HOME as `~/...`.
pub fn tilde(p: &Path) -> String {
    match home()
        .ok()
        .and_then(|h| p.strip_prefix(&h).ok().map(Path::to_path_buf))
    {
        Some(rel) => format!("~/{}", rel.display()),
        None => p.display().to_string(),
    }
}

// ---------------------------------------------------------------- versioned JSON output
// `--format json` selects the versioned envelope for every command:
//   {"schema_version":1,"ok":bool,"data":...,"diagnostics":[{"code","message"}]}
// Without it, existing output is unchanged (plain JSON when piped, text on a terminal).
static ENVELOPE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_envelope(on: bool) {
    ENVELOPE.store(on, std::sync::atomic::Ordering::Relaxed);
}
pub fn envelope() -> bool {
    ENVELOPE.load(std::sync::atomic::Ordering::Relaxed)
}
pub fn wrap(data: serde_json::Value) -> serde_json::Value {
    serde_json::json!({"schema_version": 1, "ok": true, "data": data, "diagnostics": []})
}
/// Print a JSON value: enveloped under `--format json`, otherwise compact as before.
pub fn print_json(v: &serde_json::Value) -> Result<()> {
    if envelope() {
        println!("{}", serde_json::to_string(&wrap(v.clone()))?);
    } else {
        println!("{}", serde_json::to_string(v)?);
    }
    Ok(())
}
/// Like `print_json`, but pretty-printed when not enveloped (human-facing commands).
pub fn print_json_pretty(v: &serde_json::Value) -> Result<()> {
    if envelope() {
        return print_json(v);
    }
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}
/// Stable error code for an error message. Error texts stay human-readable; machine
/// clients branch on the code.
pub fn error_code(message: &str) -> &'static str {
    const CODES: &[(&str, &str)] = &[
        ("not trusted", "E_UNTRUSTED"),
        ("Approved digest changed", "E_UNTRUSTED"),
        ("busy", "E_BUSY"),
        ("Ambiguous run", "E_AMBIGUOUS_ID"),
        ("No run matches", "E_UNKNOWN_ID"),
        ("Invalid run", "E_UNKNOWN_ID"),
        ("No runs for this project", "E_UNKNOWN_ID"),
        ("Unresolved run", "E_UNRESOLVED_RUN"),
        ("Manual recovery required", "E_UNRESOLVED_RUN"),
        ("Unconfirmed process", "E_UNRESOLVED_RUN"),
        ("is not registered", "E_ENV_UNAVAILABLE"),
        ("not running", "E_ENV_UNAVAILABLE"),
        ("heartbeat stale", "E_ENV_UNAVAILABLE"),
        ("generation", "E_ENV_UNAVAILABLE"),
        ("container", "E_ENV_UNAVAILABLE"),
        ("No project configuration", "E_NO_CONFIG"),
        ("Task not configured", "E_NO_TASK"),
        ("Configuration", "E_CONFIG"),
        ("E_CFG", "E_CONFIG"),
        ("E_JSON", "E_CONFIG"),
    ];
    CODES
        .iter()
        .find(|(needle, _)| message.contains(needle))
        .map(|x| x.1)
        .unwrap_or("E_FAILED")
}
pub fn error_envelope(e: &anyhow::Error) -> serde_json::Value {
    let message = format!("{e:#}");
    serde_json::json!({"schema_version": 1, "ok": false, "data": null,
        "diagnostics": [{"code": error_code(&message), "message": message}]})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert!(valid_name("phoenix-aosp_1"));
        for n in ["", "Phoenix", "1x", "a/b", &"a".repeat(33)] {
            assert!(!valid_name(n));
        }
    }
    #[test]
    fn join() {
        assert_eq!(runtime_join("/w/", Path::new("a/b")).unwrap(), "/w/a/b");
        assert_eq!(runtime_join("/w", Path::new("")).unwrap(), "/w");
        assert!(runtime_join("/w", Path::new("../x")).is_err());
    }
    #[test]
    fn positionals() {
        let a: Vec<String> = ["x", "--container", "c", "y", "--dry-run"]
            .map(String::from)
            .to_vec();
        assert_eq!(positional(&a, &["--container"]), vec!["x", "y"]);
    }
}
