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

const INTERPRETERS: &[&str] = &[
    "bash", "sh", "dash", "zsh", "python", "python3", "perl", "node", "ruby",
];
/// Words after which the next shell word is a command again.
const SEPARATORS: &[&str] = &[
    "&&", "||", ";", "|", "exec", "then", "do", "else", "time", "nohup", "!",
];

fn base(a: &str) -> String {
    Path::new(a)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
fn is_script_name(t: &str) -> bool {
    SCRIPT_EXT.iter().any(|e| t.ends_with(e))
}

/// Words of one command that name a program or script it runs: the executable, the
/// first operand of an interpreter, and any `*.sh`/`*.py`/... word. Other path-like
/// arguments (outputs, inputs) are ignored, so build products never become inputs.
fn executed(words: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at_command = true;
    let mut interp_operand = false;
    for w in words {
        let w = w.trim_end_matches(';');
        if SEPARATORS.contains(&w) {
            at_command = true;
            interp_operand = false;
            continue;
        }
        if at_command {
            out.push(w.to_owned());
            interp_operand = INTERPRETERS.contains(&base(w).as_str());
            at_command = false;
            continue;
        }
        if interp_operand && !w.starts_with('-') {
            out.push(w.to_owned());
            interp_operand = false;
            continue;
        }
        if is_script_name(w) {
            out.push(w.to_owned());
        }
    }
    out
}

fn tokens(argv: &[String]) -> Vec<String> {
    let shell = argv
        .first()
        .is_some_and(|a| SHELLS.contains(&base(a).as_str()));
    if shell {
        if let Some(script) = argv
            .iter()
            .position(|a| a == "-c")
            .and_then(|i| argv.get(i + 1))
        {
            let words = shlex::split(script)
                .unwrap_or_else(|| script.split_whitespace().map(str::to_owned).collect());
            return executed(&words);
        }
    }
    executed(argv)
}

fn looks_like_file(t: &str) -> bool {
    !t.is_empty()
        && !t.starts_with('-')
        && !t.contains(['$', '=', '*', '?', '\0'])
        && (t.contains('/') || is_script_name(t))
}

/// Resolve tokens of every command against `bases` (module first); keep regular files
/// that lie inside one of the bases.
pub fn referenced(bases: &[PathBuf], exclude: &Path, commands: &[Vec<String>]) -> Vec<Input> {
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
                c.canonicalize().ok().filter(|p| {
                    p.is_file() && !p.starts_with(exclude) && bases.iter().any(|b| p.starts_with(b))
                })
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
        let got: Vec<PathBuf> = referenced(&[m.clone(), root.clone()], &m.join("build"), &cmds)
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
        let before = digest_bytes(&referenced(
            &[m.clone(), root.clone()],
            &m.join("build"),
            &cmds,
        ));
        fs::write(root.join("root_test.sh"), "echo changed").unwrap();
        assert_ne!(
            before,
            digest_bytes(&referenced(
                &[m.clone(), root.clone()],
                &m.join("build"),
                &cmds
            ))
        );
        assert!(digest_bytes(&referenced(
            std::slice::from_ref(&m),
            &m.join("build"),
            &[s(&["cargo", "build"])]
        ))
        .is_empty());
        // Outputs and data files named in commands are not inputs, even once they exist.
        fs::create_dir_all(m.join("build")).unwrap();
        fs::write(m.join("build/run.sh"), "x").unwrap();
        fs::write(m.join("data.txt"), "x").unwrap();
        let outs = vec![
            s(&[
                "sh",
                "-c",
                "mkdir -p build && echo obj > build/a.o && cp data.txt build/",
            ]),
            s(&["./build/run.sh"]),
            s(&["cp", "./data.txt", "out/"]),
        ];
        assert!(referenced(std::slice::from_ref(&m), &m.join("build"), &outs).is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
