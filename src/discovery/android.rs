//! Android (AOSP) specifics for `eng init`.
//!
//! They are kept apart from the generic discovery so that the core stays
//! platform-neutral; another platform adds a module like this one. Nothing here
//! executes anything: it recognizes an AOSP checkout and builds argument lists.
use crate::{runtime::quote, util::tilde};
use std::path::{Path, PathBuf};

/// Build markers that identify an AOSP module.
pub const MARKERS: &[(&str, &str)] = &[
    ("Android.bp", "AOSP Soong module"),
    ("Android.mk", "AOSP Make module"),
];

/// An AOSP checkout that contains the module, plus the scripts at its root whose name
/// matches the module (e.g. `soa-proxy` ~ `soa_proxy_unit_test.sh`).
pub struct Workspace {
    pub root: PathBuf,
    pub scripts: Vec<String>,
}

/// Bounded ancestor walk for an AOSP checkout (`.repo` + `build/envsetup.sh`); never scans the tree.
pub fn aosp_root(module: &Path) -> Option<PathBuf> {
    module
        .ancestors()
        .take(16)
        .find(|p| p.join(".repo").is_dir() && p.join("build/envsetup.sh").is_file())
        .map(Path::to_path_buf)
}

/// Whether any of the found markers is an Android one.
pub fn is_module(markers: &[(&str, &str)]) -> bool {
    markers
        .iter()
        .any(|(m, _)| MARKERS.iter().any(|(a, _)| a == m))
}

fn normalized(s: &str) -> String {
    s.to_ascii_lowercase().replace('-', "_")
}

pub fn detect(module: &Path) -> Option<Workspace> {
    let root = aosp_root(module)?;
    let key = module
        .file_name()
        .map(|n| normalized(&n.to_string_lossy()))
        .unwrap_or_default();
    let scripts = if key.len() >= 3 && root != module {
        super::shell_scripts(&root)
            .into_iter()
            .filter(|n| normalized(n).contains(&key))
            .collect()
    } else {
        Vec::new()
    };
    Some(Workspace { root, scripts })
}

impl Workspace {
    pub fn rationale(&self) -> String {
        format!(
            "AOSP workspace at {} (build commands are not inferred)",
            tilde(&self.root)
        )
    }
    /// (value for `--build-script`, label) of the root scripts that look like the module's.
    pub fn candidates(&self) -> Vec<(String, String)> {
        self.scripts
            .iter()
            .map(|s| {
                (
                    self.root.join(s).display().to_string(),
                    format!("{s}  (AOSP root; runs from $ANDROID_BUILD_TOP)"),
                )
            })
            .collect()
    }
    /// Argument list for a script that lives at or below the AOSP root, run from there.
    pub fn script_from_root(&self, full: &Path, executable: bool) -> Option<Vec<String>> {
        if !full.starts_with(&self.root) {
            return None;
        }
        let dir_rel = full
            .parent()
            .and_then(|p| p.strip_prefix(&self.root).ok())
            .unwrap_or(Path::new(""));
        let name = full.file_name()?.to_string_lossy().into_owned();
        let run = if executable {
            format!("./{name}")
        } else {
            format!("bash {}", quote(&name))
        };
        Some(from_root(dir_rel, &run))
    }
}

/// `bash -c` argument list that runs `exec <inner>` from `$ANDROID_BUILD_TOP` (below
/// `subdir`, if any), exactly as when typed in the lunch'ed shell. The `:?` message must not
/// contain quotes or braces: inside `"${...}"` bash would parse them.
pub fn from_root(subdir: &Path, inner: &str) -> Vec<String> {
    let cd_sub = if subdir.as_os_str().is_empty() {
        String::new()
    } else {
        format!(" && cd -- {}", quote(&subdir.to_string_lossy()))
    };
    vec![
        "bash".into(),
        "-c".into(),
        format!("cd -- \"${{ANDROID_BUILD_TOP:?is not set - run lunch in the runner shell, then eng env attach again}}\"{cd_sub} && exec {inner}"),
    ]
}

/// A plain command (for example `mm my.target`) run from `$ANDROID_BUILD_TOP`.
pub fn command_from_root(argv: &[String]) -> Vec<String> {
    from_root(
        Path::new(""),
        &argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "),
    )
}

/// Whether `argv` was produced by `from_root`.
pub fn is_from_root(argv: &[String]) -> bool {
    argv.len() == 3 && argv[1] == "-c" && argv[2].contains("ANDROID_BUILD_TOP")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn plain_commands_run_from_the_build_top() {
        let top = std::env::temp_dir().join(format!("eng-and-{}", uuid::Uuid::new_v4()));
        let bin = top.join("fakebin");
        fs::create_dir_all(&bin).unwrap();
        // A stand-in for AOSP's `mm`: report where it runs and what it was asked to build.
        fs::write(
            bin.join("mm"),
            "#!/bin/sh\necho \"mm in $PWD: $*\"\nexit 3\n",
        )
        .unwrap();
        fs::set_permissions(bin.join("mm"), fs::Permissions::from_mode(0o755)).unwrap();
        let top = top.canonicalize().unwrap();
        let argv = command_from_root(&["mm".into(), "my.target".into(), "it's ok".into()]);
        assert!(is_from_root(&argv));
        let path = format!(
            "{}:{}",
            top.join("fakebin").display(),
            std::env::var("PATH").unwrap()
        );
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .env("PATH", &path)
            .env("ANDROID_BUILD_TOP", &top)
            .current_dir(std::env::temp_dir())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "exit status propagates");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("mm in {}: my.target it's ok", top.display()),
            "arguments arrive unchanged, from the AOSP root"
        );
        let out = std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .env("PATH", &path)
            .env_remove("ANDROID_BUILD_TOP")
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("ANDROID_BUILD_TOP: is not set"));
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn markers_are_recognized() {
        assert!(is_module(&[("Cargo.toml", "Rust"), ("Android.bp", "x")]));
        assert!(!is_module(&[("Cargo.toml", "Rust")]));
    }
}
