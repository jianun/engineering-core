//! Files directly referenced by task commands. Their contents are hashed into the
//! approval digest, so editing a build script invalidates `eng trust`.
//! Only direct references are covered; whatever those scripts call is not.
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// Larger files are reported as not covered rather than hashed.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
const SHELLS: &[&str] = &["bash", "sh", "dash", "zsh"];
const SCRIPT_EXT: &[&str] = &[".sh", ".bash", ".py", ".pl", ".mk"];

#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct Input {
    pub path: PathBuf,
    /// None when the file is too large to hash (it is then not covered).
    pub sha256: Option<String>,
}

fn tokens(argv: &[String]) -> Vec<String> {
    let mut out: Vec<String> = argv.to_vec();
    let shell = argv
        .first()
        .and_then(|a| Path::new(a).file_name())
        .is_some_and(|n| SHELLS.contains(&n.to_string_lossy().as_ref()));
    if shell {
        if let Some(i) = argv.iter().position(|a| a == "-c") {
            if let Some(script) = argv.get(i + 1) {
                let words = shlex::split(script)
                    .unwrap_or_else(|| script.split_whitespace().map(str::to_owned).collect());
                out.extend(words);
            }
        }
    }
    out
}

fn looks_like_file(t: &str) -> bool {
    !t.is_empty()
        && !t.starts_with('-')
        && !t.contains(['$', '=', '*', '?', '\0'])
        && (t.contains('/') || SCRIPT_EXT.iter().any(|e| t.ends_with(e)))
}

/// Resolve tokens of every command against `bases` (module first); keep regular files
/// that lie inside one of the bases.
pub fn referenced(bases: &[PathBuf], commands: &[Vec<String>]) -> Vec<Input> {
    let mut found = BTreeSet::new();
    for argv in commands {
        for t in tokens(argv) {
            if !looks_like_file(&t) {
                continue;
            }
            let candidates: Vec<PathBuf> = if Path::new(&t).is_absolute() {
                vec![PathBuf::from(&t)]
            } else {
                bases.iter().map(|b| b.join(&t)).collect()
            };
            if let Some(p) = candidates.iter().find_map(|c| {
                c.canonicalize()
                    .ok()
                    .filter(|p| p.is_file() && bases.iter().any(|b| p.starts_with(b)))
            }) {
                found.insert(p);
            }
        }
    }
    found
        .into_iter()
        .map(|path| {
            let sha256 = fs::metadata(&path)
                .ok()
                .filter(|m| m.len() <= MAX_BYTES)
                .and_then(|_| fs::read(&path).ok())
                .map(|b| crate::context::digest(&b));
            Input { path, sha256 }
        })
        .collect()
}

/// Bytes appended to the approval digest input; empty when nothing is referenced,
/// so configurations without scripts keep their previous digest.
pub fn digest_bytes(inputs: &[Input]) -> Vec<u8> {
    if inputs.is_empty() {
        return Vec::new();
    }
    let mut b = b"\n\0engineering-core-inputs\0".to_vec();
    for i in inputs {
        b.extend_from_slice(i.path.to_string_lossy().as_bytes());
        b.push(0);
        b.extend_from_slice(i.sha256.as_deref().unwrap_or("not-covered").as_bytes());
        b.push(b'\n');
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }
    #[test]
    fn finds_direct_references_only() {
        let root = std::env::temp_dir().join(format!("eng-inputs-{}", uuid::Uuid::new_v4()));
        let m = root.join("vendor/mod");
        fs::create_dir_all(m.join("tools")).unwrap();
        fs::write(root.join("root_test.sh"), "echo root").unwrap();
        fs::write(m.join("build.sh"), "echo b").unwrap();
        fs::write(m.join("tools/gen.py"), "print(1)").unwrap();
        fs::set_permissions(m.join("build.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        let (root, m) = (root.canonicalize().unwrap(), m.canonicalize().unwrap());
        let cmds = vec![
            s(&["./build.sh", "-j8"]),
            s(&["python3", "tools/gen.py", "--out", "build"]),
            s(&[
                "bash",
                "-c",
                "cd -- \"${ANDROID_BUILD_TOP:?x}\" && exec ./root_test.sh",
            ]),
            s(&["make", "all", "missing.sh", "/etc/passwd"]),
        ];
        let got: Vec<PathBuf> = referenced(&[m.clone(), root.clone()], &cmds)
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(
            got,
            vec![
                root.join("root_test.sh"),
                m.join("build.sh"),
                m.join("tools/gen.py")
            ]
        );
        // Content changes change the digest bytes; no references keep them empty.
        let before = digest_bytes(&referenced(&[m.clone(), root.clone()], &cmds));
        fs::write(root.join("root_test.sh"), "echo changed").unwrap();
        assert_ne!(
            before,
            digest_bytes(&referenced(&[m.clone(), root.clone()], &cmds))
        );
        assert!(digest_bytes(&referenced(&[m.clone()], &[s(&["cargo", "build"])])).is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
