//! `eng init`: read-only discovery, then one confirmed write of a minimal
//! `.pi/engineering.json`. Markers are evidence, never authorization to execute.
use crate::{
    registry,
    util::{self, flag, opt, tilde},
};
use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use std::{
    fs,
    io::{BufRead, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

const MARKERS: &[(&str, &str)] = &[
    ("Cargo.toml", "Rust (Cargo)"),
    ("CMakePresets.json", "CMake presets"),
    ("CMakeLists.txt", "CMake"),
    ("Android.bp", "AOSP Soong module"),
    ("Android.mk", "AOSP Make module"),
    ("gradlew", "Gradle wrapper"),
    ("build.gradle", "Gradle"),
    ("build.gradle.kts", "Gradle (Kotlin)"),
    ("pom.xml", "Maven"),
    ("pyproject.toml", "Python"),
];

pub struct Discovery {
    pub module: PathBuf,
    pub repository: Option<PathBuf>,
    pub markers: Vec<(&'static str, &'static str)>,
    pub scripts: Vec<String>,
    pub aosp_workspace: Option<PathBuf>,
    /// Scripts at the AOSP root whose name matches the module name (e.g. soa-proxy ~ soa_proxy_unit_test.sh).
    pub root_scripts: Vec<String>,
}

fn shell_scripts(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    (n.ends_with(".sh") && !n.starts_with('.') && e.path().is_file()).then_some(n)
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}
fn normalized(s: &str) -> String {
    s.to_ascii_lowercase().replace('-', "_")
}

/// Bounded ancestor walk for an AOSP checkout (`.repo` + `build/envsetup.sh`); never scans the tree.
pub fn aosp_root(module: &Path) -> Option<PathBuf> {
    module
        .ancestors()
        .take(16)
        .find(|p| p.join(".repo").is_dir() && p.join("build/envsetup.sh").is_file())
        .map(Path::to_path_buf)
}

pub fn discover(module: &Path) -> Result<Discovery> {
    let module = module.canonicalize()?;
    let markers = MARKERS
        .iter()
        .copied()
        .filter(|(f, _)| module.join(f).exists())
        .collect();
    let scripts = shell_scripts(&module);
    let repository = std::process::Command::new("git")
        .arg("-C")
        .arg(&module)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| PathBuf::from(s.trim_end()));
    // Bounded ancestor walk for an AOSP checkout; never scans the tree.
    let aosp_workspace = aosp_root(&module);
    let key = module
        .file_name()
        .map(|n| normalized(&n.to_string_lossy()))
        .unwrap_or_default();
    let root_scripts = match &aosp_workspace {
        Some(w) if key.len() >= 3 && w != &module => shell_scripts(w)
            .into_iter()
            .filter(|n| normalized(n).contains(&key))
            .collect(),
        _ => Vec::new(),
    };
    Ok(Discovery {
        module,
        repository,
        markers,
        scripts,
        aosp_workspace,
        root_scripts,
    })
}

fn run_script(dir_rel: &Path, name: &str, executable: bool) -> String {
    let q = crate::runtime::quote;
    let target = dir_rel.join(name).to_string_lossy().into_owned();
    if executable {
        format!("./{}", target.trim_start_matches("./"))
    } else {
        format!("bash {}", q(&target))
    }
}

/// Build-task argv for a script. Scripts inside the module run from the module.
/// In an AOSP checkout, a script may also live at (or below) the AOSP root; it then
/// runs from `$ANDROID_BUILD_TOP`, exactly as when typed in the lunch'ed shell.
fn script_argv(d: &Discovery, given: &str) -> Result<Vec<String>> {
    let module = &d.module;
    let mut tried = vec![module.join(given)];
    if let Some(w) = &d.aosp_workspace {
        tried.push(w.join(given));
    }
    let full = tried
        .iter()
        .find_map(|p| p.canonicalize().ok().filter(|f| f.is_file()))
        .with_context(|| {
            format!(
                "script {given} not found in the module{}",
                if d.aosp_workspace.is_some() {
                    " or at the AOSP root"
                } else {
                    ""
                }
            )
        })?;
    let executable = fs::metadata(&full)?.permissions().mode() & 0o111 != 0;
    let name = full
        .file_name()
        .context("script without name")?
        .to_string_lossy()
        .into_owned();
    if let Ok(rel) = full.strip_prefix(module) {
        let rel = rel.to_string_lossy().into_owned();
        return Ok(if executable {
            vec![format!("./{rel}")]
        } else {
            vec!["bash".into(), rel]
        });
    }
    match &d.aosp_workspace {
        Some(w) if full.starts_with(w) => {
            let dir_rel = full
                .parent()
                .and_then(|p| p.strip_prefix(w).ok())
                .unwrap_or(Path::new(""));
            let cd_sub = if dir_rel.as_os_str().is_empty() {
                String::new()
            } else {
                format!(
                    " && cd -- {}",
                    crate::runtime::quote(&dir_rel.to_string_lossy())
                )
            };
            let run = run_script(Path::new(""), &name, executable);
            Ok(vec![
                "bash".into(),
                "-c".into(),
                // The :? message must not contain quotes or braces: inside "${...}" bash would parse them.
                format!("cd -- \"${{ANDROID_BUILD_TOP:?is not set - run lunch in the runner shell, then eng env attach again}}\"{cd_sub} && exec {run}"),
            ])
        }
        _ => bail!(
            "script {given} must be inside the module{}",
            if d.aosp_workspace.is_some() {
                " or the AOSP checkout"
            } else {
                ""
            }
        ),
    }
}

/// Inferred tasks for well-known build systems. AOSP modules are never inferred.
fn infer(d: &Discovery) -> Option<(Value, &'static str)> {
    let has = |f: &str| d.markers.iter().any(|(m, _)| *m == f);
    if has("Cargo.toml") {
        return Some((
            json!({"build": [["cargo", "build"]], "test": [["cargo", "test"]]}),
            "Cargo.toml",
        ));
    }
    if has("CMakeLists.txt") && !has("Android.bp") && !has("Android.mk") {
        return Some((
            json!({"build": [["cmake", "-S", ".", "-B", "build"], ["cmake", "--build", "build"]],
                            "test": [["ctest", "--test-dir", "build", "--output-on-failure"]]}),
            "CMakeLists.txt",
        ));
    }
    if has("gradlew") {
        return Some((
            json!({"build": [["./gradlew", "build"]], "test": [["./gradlew", "test"]]}),
            "gradlew",
        ));
    }
    if has("pom.xml") {
        return Some((
            json!({"build": [["mvn", "-q", "package", "-DskipTests"]], "test": [["mvn", "-q", "test"]]}),
            "pom.xml",
        ));
    }
    None
}

fn ask(prompt: &str) -> Result<String> {
    eprint!("{prompt}");
    std::io::stderr().flush()?;
    let mut s = String::new();
    std::io::stdin().lock().read_line(&mut s)?;
    Ok(s.trim().to_owned())
}

fn choose_script(d: &Discovery) -> Result<Option<String>> {
    // (value passed to script_argv, label)
    let mut cands: Vec<(String, String)> = d
        .scripts
        .iter()
        .map(|s| (s.clone(), format!("{s}  (module; runs from the module)")))
        .collect();
    if let Some(w) = &d.aosp_workspace {
        for s in &d.root_scripts {
            cands.push((
                w.join(s).display().to_string(),
                format!("{s}  (AOSP root; runs from $ANDROID_BUILD_TOP)"),
            ));
        }
    }
    if cands.is_empty() {
        return Ok(None);
    }
    let list = cands
        .iter()
        .enumerate()
        .map(|(i, c)| format!("  {}) {}", i + 1, c.1))
        .collect::<Vec<_>>()
        .join("\n");
    if !util::interactive() {
        bail!("cannot infer the build command; candidate scripts:\n{list}\nre-run with --build-script FILE (and --test-script FILE if one runs tests)");
    }
    eprintln!("Candidate build scripts for {}:\n{list}", tilde(&d.module));
    let a = ask("Select the BUILD script number (empty to cancel): ")?;
    if a.is_empty() {
        bail!("cancelled");
    }
    let i: usize = a.parse().context("expected a number")?;
    cands
        .get(i.wrapping_sub(1))
        .map(|c| Some(c.0.clone()))
        .context("no such script")
}

fn select_environment(module: &Path, args: &[String]) -> Result<Option<(String, String)>> {
    if flag(args, "--no-environment") {
        return Ok(None);
    }
    if let Some(name) = opt(args, "--environment") {
        let (p, _, _) = registry::load(name)?;
        let rt = p.map(module)?;
        return Ok(Some((name.to_owned(), rt)));
    }
    let matches: Vec<_> = registry::list()?
        .into_iter()
        .filter_map(|p| p.map(module).ok().map(|rt| (p.id, rt)))
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => bail!(
            "several registered environments contain this module: {}; pass --environment NAME or --no-environment",
            matches.iter().map(|m| m.0.as_str()).collect::<Vec<_>>().join(", ")
        ),
    }
}

pub fn init(project: &Path, args: &[String]) -> Result<i32> {
    let d = discover(project)?;
    let cfg = d.module.join(".pi/engineering.json");
    if cfg.exists() {
        bail!(
            "{} already exists; edit it (see `eng config explain`) instead of re-running init",
            cfg.display()
        );
    }
    let mut rationale = Vec::new();
    for (m, what) in &d.markers {
        rationale.push(format!("found {m} ({what})"));
    }
    if let Some(w) = &d.aosp_workspace {
        rationale.push(format!(
            "AOSP workspace at {} (build commands are not inferred)",
            tilde(w)
        ));
    }
    let mut tasks = Map::new();
    let mut needs_build = false;
    let build_script = match opt(args, "--build-script") {
        Some(s) => Some(s.to_owned()),
        None if infer(&d).is_none() => choose_script(&d)?,
        None => None,
    };
    if let Some(s) = &build_script {
        let argv = script_argv(&d, s)?;
        let place = if argv.len() == 3 && argv[1] == "-c" {
            "from the AOSP root ($ANDROID_BUILD_TOP in the runner)"
        } else {
            "from the module directory"
        };
        tasks.insert("build".into(), json!([argv]));
        rationale.push(format!(
            "build task runs {s} {place}; it is not treated as a test task"
        ));
    } else if let Some((t, why)) = infer(&d) {
        // ctest runs the build output; cargo/gradle/maven tests build what they need.
        needs_build = why == "CMakeLists.txt";
        tasks = t.as_object().cloned().unwrap_or_default();
        rationale.push(format!(
            "build/test tasks inferred from {why}; review before trusting"
        ));
    }
    if let Some(s) = opt(args, "--test-script") {
        tasks.insert("test".into(), json!([script_argv(&d, s)?]));
        needs_build = true;
    }
    if tasks.is_empty() {
        bail!("no build system detected and no scripts found; pass --build-script FILE");
    }
    let env = select_environment(&d.module, args)?;
    let mut config = Map::new();
    if let Some((name, rt)) = &env {
        config.insert("environment".into(), json!(name));
        rationale.push(format!(
            "environment {name}: module runs at {rt}{}",
            if opt(args, "--environment").is_none() {
                " (discovered)"
            } else {
                ""
            }
        ));
    }
    if let Some(t) = opt(args, "--timeout") {
        let n: u64 = t.parse().context("--timeout expects seconds")?;
        config.insert("timeout_seconds".into(), json!(n));
    }
    if needs_build && tasks.contains_key("build") && tasks.contains_key("test") {
        config.insert("requires".into(), json!({"test": ["build"]}));
        rationale.push(
            "test requires a verified build on the same code (it runs the build output); \
             remove \"requires\" if your test builds by itself"
                .into(),
        );
    }
    config.insert("tasks".into(), Value::Object(tasks));
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(config))?
    );
    crate::config::Config::parse(text.as_bytes())?;
    if d.repository.is_none() {
        rationale
            .push("not a Git repository: the module directory is used as the project root".into());
    }
    println!("Discovery for {}:", tilde(&d.module));
    for r in &rationale {
        println!("  - {r}");
    }
    println!("\n{} :\n{text}", tilde(&cfg));
    let dry = flag(args, "--dry-run");
    if dry {
        println!("(dry run: nothing written)");
        return Ok(0);
    }
    if util::interactive()
        && !flag(args, "--yes")
        && !ask("Write this configuration? [y/N] ")?.eq_ignore_ascii_case("y")
    {
        println!("Not written.");
        return Ok(1);
    }
    fs::create_dir_all(cfg.parent().unwrap())?;
    util::atomic_write(&cfg, text.as_bytes(), 0o644)?;
    println!("Wrote {}", tilde(&cfg));
    if !flag(args, "--no-agents") {
        println!(
            "{}",
            crate::bootstrap::project_agents(&d.module, false, false)?
        );
    }
    println!("\nNext: review `eng preview build`, then `eng trust` (approval is bound to this exact configuration{}).", if env.is_some() { " and environment profile" } else { "" });
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn script_paths_are_confined() {
        let d = std::env::temp_dir().join(format!("eng-disc-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("b.sh"), "echo").unwrap();
        let d = d.canonicalize().unwrap();
        let disc = discover(&d).unwrap();
        assert_eq!(script_argv(&disc, "b.sh").unwrap(), vec!["bash", "b.sh"]);
        fs::set_permissions(d.join("b.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(script_argv(&disc, "./b.sh").unwrap(), vec!["./b.sh"]);
        assert!(script_argv(&disc, "../b.sh").is_err());
        assert!(script_argv(&disc, "/etc/passwd").is_err());
        assert_eq!(disc.scripts, vec!["b.sh"]);
        assert!(infer(&disc).is_none());
        fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn aosp_root_script_runs_from_build_top() {
        let w = std::env::temp_dir().join(format!("eng-aosp-{}", uuid::Uuid::new_v4()));
        let m = w.join("vendor/ford/soa-proxy");
        fs::create_dir_all(w.join(".repo")).unwrap();
        fs::create_dir_all(w.join("build")).unwrap();
        fs::create_dir_all(&m).unwrap();
        fs::write(w.join("build/envsetup.sh"), "").unwrap();
        fs::write(m.join("Android.bp"), "").unwrap();
        for n in ["soa_proxy_unit_test.sh", "other.sh"] {
            fs::write(w.join(n), "#!/bin/bash\necho \"ran-in=$PWD\"\nexit 7\n").unwrap();
            fs::set_permissions(w.join(n), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let disc = discover(&m).unwrap();
        assert_eq!(
            disc.root_scripts,
            vec!["soa_proxy_unit_test.sh"],
            "only name-matching root scripts are suggested"
        );
        let argv = script_argv(&disc, "soa_proxy_unit_test.sh").unwrap();
        assert_eq!(&argv[..2], &["bash", "-c"]);
        assert!(
            argv[2].starts_with("cd -- \"${ANDROID_BUILD_TOP:?"),
            "{}",
            argv[2]
        );
        assert!(
            argv[2].ends_with("&& exec ./soa_proxy_unit_test.sh"),
            "{}",
            argv[2]
        );
        // Escaping the checkout is still refused.
        assert!(script_argv(&disc, "../../../../etc/passwd").is_err());
        // Execute the generated command exactly as the runner would (from the module dir).
        let run = |top: Option<&Path>| {
            let mut c = std::process::Command::new(&argv[0]);
            c.args(&argv[1..]).current_dir(&m);
            match top {
                Some(t) => c.env("ANDROID_BUILD_TOP", t),
                None => c.env_remove("ANDROID_BUILD_TOP"),
            };
            c.output().unwrap()
        };
        let w = w.canonicalize().unwrap();
        let o = run(Some(&w));
        assert_eq!(
            o.status.code(),
            Some(7),
            "script exit code propagates: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&o.stdout).trim(),
            format!("ran-in={}", w.display())
        );
        let o = run(None);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            !o.status.success()
                && err.contains("ANDROID_BUILD_TOP: is not set")
                && !err.contains("syntax error"),
            "{err}"
        );
        crate::config::Config::parse(
            serde_json::to_string(&json!({"tasks": {"build": [argv]}}))
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        fs::remove_dir_all(w).unwrap();
    }
}
