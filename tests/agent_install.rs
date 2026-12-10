//! `eng agent`: installing Engineering Core into AI agents.
//! OpenCode is driven through a fake `opencode` that behaves like the real one (it lists the
//! server as connected once the configuration contains it); Pi through its real file layout.
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Stand-in for the opencode CLI: `--version`, and `mcp list` reading the user or project config.
const FAKE_OPENCODE: &str = r#"#!/usr/bin/env bash
case "$1" in
  --version) echo "opencode v9.9.9"; exit 0 ;;
  mcp)
    [[ "$2" == list ]] || exit 1
    for f in "$HOME/.config/opencode/opencode.jsonc" "$HOME/.config/opencode/opencode.json" "$PWD/opencode.jsonc" "$PWD/opencode.json"; do
      if [[ -f $f ]] && grep -q '"eng"' "$f" && [[ -z ${FAKE_NEVER:-} ]]; then echo "✓ eng                       connected"; exit 0; fi
    done
    echo "No MCP servers configured"; exit 0 ;;
esac
exit 1
"#;

struct Sandbox {
    root: PathBuf,
    bin: PathBuf,
}
impl Sandbox {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("eng-agent-{}", uuid::Uuid::new_v4().simple()));
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let o = bin.join("opencode");
        fs::write(&o, FAKE_OPENCODE).unwrap();
        fs::set_permissions(&o, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            root: root.canonicalize().unwrap(),
            bin,
        }
    }
    fn home(&self) -> PathBuf {
        self.root.join("home")
    }
    fn oc(&self) -> PathBuf {
        self.home().join(".config/opencode")
    }
    fn eng(&self, cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
        fs::create_dir_all(self.home()).unwrap();
        let mut c = Command::new(env!("CARGO_BIN_EXE_eng"));
        c.env("HOME", self.home())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("PI_CODING_AGENT_DIR")
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("ENG_AGENT_VERIFY_SECS", "2")
            .current_dir(cwd)
            .args(args);
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let o = self.eng(&self.root, args, &[]);
        assert!(
            o.status.success(),
            "eng {args:?}:\n{}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn baks(dir: &Path, stem: &str) -> usize {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(&format!("{stem}.bak-"))
                })
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn list_dry_run_install_status_and_json() {
    let s = Sandbox::new();
    let list = s.ok(&["agent", "list"]);
    assert!(
        list.contains("opencode")
            && list.contains("opencode v9.9.9")
            && list.contains("not installed"),
        "{list}"
    );
    assert!(
        list.contains("polled") && list.contains("client prompt"),
        "capabilities are shown: {list}"
    );

    // A dry run shows the steps and writes nothing.
    let dry = s.ok(&["agent", "install", "opencode", "--dry-run"]);
    assert!(
        dry.contains("create")
            && dry.contains("mcp-entry")
            && dry.contains("instructions")
            && dry.contains("nothing written"),
        "{dry}"
    );
    assert!(!s.oc().exists());

    let out = s.ok(&["agent", "install", "opencode"]);
    assert!(
        out.contains("verified: `opencode mcp list`: ✓ eng connected"),
        "{out}"
    );
    let cfg: Value =
        serde_json::from_slice(&fs::read(s.oc().join("opencode.json")).unwrap()).unwrap();
    assert_eq!(cfg["mcp"]["eng"]["type"], "local");
    assert_eq!(cfg["mcp"]["eng"]["enabled"], true);
    assert_eq!(cfg["mcp"]["eng"]["command"][1], "mcp");
    assert!(Path::new(cfg["mcp"]["eng"]["command"][0].as_str().unwrap()).is_absolute());
    assert_eq!(
        fs::metadata(s.oc().join("opencode.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600,
        "a new config is private"
    );
    let agents = fs::read_to_string(s.oc().join("AGENTS.md")).unwrap();
    assert!(
        agents.contains("engineering-core:begin")
            && agents.contains("# Engineering Core (MCP tools)"),
        "{agents}"
    );

    // Idempotent; status agrees; JSON has the documented shape.
    let again = s.ok(&["agent", "install", "opencode"]);
    assert!(
        again.contains("unchanged") && !again.contains("create") && !again.contains("update"),
        "{again}"
    );
    s.ok(&["agent", "status", "opencode"]);
    let json: Value = serde_json::from_str(
        s.ok(&["agent", "install", "opencode", "--format", "json"])
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    let data = &json["data"][0];
    assert_eq!(
        (
            json["ok"].as_bool(),
            data["agent"].as_str(),
            data["up_to_date"].as_bool()
        ),
        (Some(true), Some("opencode"), Some(true)),
        "{json}"
    );
    assert_eq!(data["verification"]["ok"], true);
    assert!(s.ok(&["agent", "list"]).contains("installed"));
}

#[test]
fn an_existing_config_keeps_every_byte_and_uninstall_restores_it() {
    let s = Sandbox::new();
    fs::create_dir_all(s.oc()).unwrap();
    let jsonc = "{\n  // my servers\n  \"$schema\": \"https://opencode.ai/config.json\",\n  \"mcp\": {\n    \"github\": { \"type\": \"remote\", \"url\": \"https://a.test/mcp\", /* keep */ \"enabled\": true },\n  },\n  \"lsp\": {},\n}\n";
    let mine = "# My own rules\n\n- keep me exactly\n";
    fs::write(s.oc().join("opencode.jsonc"), jsonc).unwrap();
    fs::write(s.oc().join("AGENTS.md"), mine).unwrap();
    fs::set_permissions(
        s.oc().join("opencode.jsonc"),
        fs::Permissions::from_mode(0o640),
    )
    .unwrap();

    s.ok(&["agent", "install", "opencode"]);
    assert!(
        !s.oc().join("opencode.json").exists(),
        "the existing .jsonc is the file that is edited"
    );
    let edited = fs::read_to_string(s.oc().join("opencode.jsonc")).unwrap();
    assert!(
        edited.contains("// my servers")
            && edited.contains("/* keep */")
            && edited.contains("\"eng\""),
        "{edited}"
    );
    assert!(fs::read_to_string(s.oc().join("AGENTS.md"))
        .unwrap()
        .starts_with(mine));
    assert_eq!(
        fs::metadata(s.oc().join("opencode.jsonc"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640,
        "mode kept"
    );
    assert_eq!(
        (baks(&s.oc(), "opencode.jsonc"), baks(&s.oc(), "AGENTS.md")),
        (1, 1),
        "a backup of each file"
    );

    let out = s.ok(&["agent", "uninstall", "opencode"]);
    assert!(out.contains("remove"), "{out}");
    assert_eq!(
        fs::read_to_string(s.oc().join("opencode.jsonc")).unwrap(),
        jsonc,
        "byte for byte"
    );
    assert_eq!(
        fs::read_to_string(s.oc().join("AGENTS.md")).unwrap(),
        mine,
        "byte for byte"
    );
    // Nothing left to remove the second time.
    assert!(s.ok(&["agent", "uninstall", "opencode"]).contains("absent"));
}

#[test]
fn a_different_entry_is_kept_unless_forced_and_bad_input_is_refused() {
    let s = Sandbox::new();
    fs::create_dir_all(s.oc()).unwrap();
    let old = "{\n  \"mcp\": { \"eng\": { \"type\": \"local\", \"command\": [\"/old/eng\", \"mcp\"], \"enabled\": true } }\n}\n";
    fs::write(s.oc().join("opencode.json"), old).unwrap();
    let out = s.ok(&["agent", "install", "opencode", "--no-verify"]);
    assert!(
        out.contains("preserved") && out.contains("/old/eng") && out.contains("--force"),
        "{out}"
    );
    assert_eq!(
        fs::read_to_string(s.oc().join("opencode.json")).unwrap(),
        old,
        "left alone"
    );
    s.ok(&["agent", "install", "opencode", "--force", "--no-verify"]);
    let cfg: Value =
        serde_json::from_slice(&fs::read(s.oc().join("opencode.json")).unwrap()).unwrap();
    assert_ne!(cfg["mcp"]["eng"]["command"][0], "/old/eng");
    assert_eq!(baks(&s.oc(), "opencode.json"), 1);
    // --read-only registers the read-only server.
    s.ok(&[
        "agent",
        "install",
        "opencode",
        "--force",
        "--read-only",
        "--no-verify",
    ]);
    assert!(fs::read_to_string(s.oc().join("opencode.json"))
        .unwrap()
        .contains("--read-only"));

    // An unparsable configuration is never rewritten.
    let broken = "{ \"mcp\": ";
    fs::write(s.oc().join("opencode.json"), broken).unwrap();
    let o = s.eng(&s.root, &["agent", "install", "opencode"], &[]);
    assert!(!o.status.success());
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("cannot be parsed"),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(
        fs::read_to_string(s.oc().join("opencode.json")).unwrap(),
        broken
    );
    // Unknown agents and scopes are named in the error.
    let o = s.eng(&s.root, &["agent", "install", "nope"], &[]);
    assert!(String::from_utf8_lossy(&o.stderr).contains("known agents: pi, opencode"));
    assert!(!s
        .eng(
            &s.root,
            &["agent", "install", "opencode", "--scope", "galaxy"],
            &[]
        )
        .status
        .success());
}

#[test]
fn project_scope_symlinked_config_and_failed_verification() {
    let s = Sandbox::new();
    // Project scope: only the project's opencode.json; the user's AGENTS.md is not touched.
    let proj = s.root.join("proj");
    fs::create_dir_all(&proj).unwrap();
    let o = s.eng(
        &proj,
        &[
            "--project",
            proj.to_str().unwrap(),
            "agent",
            "install",
            "opencode",
            "--scope",
            "project",
        ],
        &[],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(proj.join("opencode.json").is_file() && !s.oc().exists());
    assert!(String::from_utf8_lossy(&o.stdout).contains("✓ eng connected"));

    // A dotfile-managed symlink: the real file is edited and the link stays.
    let s2 = Sandbox::new();
    fs::create_dir_all(s2.oc()).unwrap();
    let real = s2.root.join("dotfiles/opencode.jsonc");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::write(&real, "{\n  \"lsp\": {}\n}\n").unwrap();
    std::os::unix::fs::symlink(&real, s2.oc().join("opencode.jsonc")).unwrap();
    s2.ok(&["agent", "install", "opencode", "--no-verify"]);
    assert!(
        fs::symlink_metadata(s2.oc().join("opencode.jsonc"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "still a link"
    );
    assert!(fs::read_to_string(&real).unwrap().contains("\"eng\""));

    // OpenCode does not list the server: the installation stays, the exit status says so.
    let s3 = Sandbox::new();
    let o = s3.eng(
        &s3.root,
        &["agent", "install", "opencode"],
        &[("FAKE_NEVER", "1")],
    );
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(
        out.contains("NOT verified") && out.contains("not listed yet"),
        "{out}"
    );
    assert!(
        s3.oc().join("opencode.json").is_file(),
        "the files were written"
    );
    assert!(s3
        .eng(
            &s3.root,
            &["agent", "install", "opencode", "--no-verify"],
            &[("FAKE_NEVER", "1")]
        )
        .status
        .success());
}

#[test]
fn the_pi_adapter_reports_and_applies_what_setup_installs() {
    let s = Sandbox::new();
    let pi = s.home().join(".pi/agent");
    // Before anything is installed: not up to date.
    let o = s.eng(&s.root, &["agent", "status", "pi"], &[]);
    assert_eq!(
        o.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("create")
            && String::from_utf8_lossy(&o.stdout).contains("extension")
    );
    let dry = s.ok(&["agent", "install", "pi", "--dry-run"]);
    assert!(dry.contains("nothing written") && !pi.exists(), "{dry}");
    s.ok(&["agent", "install", "pi"]);
    assert!(pi.join("extensions/engineering-core.ts").is_file());
    assert!(fs::read_to_string(pi.join("AGENTS.md"))
        .unwrap()
        .contains("engineering-core:begin"));
    s.ok(&["agent", "status", "pi"]);
    // `eng setup` and the adapter agree: setup afterwards changes nothing about Pi.
    let setup = s.ok(&["setup"]);
    assert!(
        setup.contains("current")
            && !setup.contains("install    ~/.pi")
            && !setup.contains("upgrade"),
        "{setup}"
    );
    // Pi is per user; uninstall is explained, not guessed.
    assert!(!s
        .eng(
            &s.root,
            &["agent", "install", "pi", "--scope", "project"],
            &[]
        )
        .status
        .success());
    assert!(s.ok(&["agent", "uninstall", "pi"]).contains("by hand"));
}
