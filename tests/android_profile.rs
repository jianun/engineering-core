//! Helper staging, the Android profile and `eng init --build-cmd/--test-cmd`.
//! The device-test script is exercised against a fake `adb` (a "device" is a directory).
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/profiles/android/helpers/eng-device-test.sh"
);

/// Stand-in for adb. `$FAKE_DEVICE` is the device; /data/local/tmp maps to $FAKE_DEVICE/tmp.
/// FAKE_STATE=offline: wait-for-device never returns. FAKE_CONNECT=fail: `adb connect` fails.
/// FAKE_DROP=1: the connection is lost after the test ran, before its status arrives.
const FAKE_ADB: &str = r#"#!/usr/bin/env bash
echo "adb $*" >> "$FAKE_DEVICE/calls.log"
[[ ${1:-} == -s ]] && shift 2
cmd=${1:-}; shift
map() { echo "${1//\/data\/local\/tmp/$FAKE_DEVICE/tmp}"; }
case $cmd in
  connect) if [[ ${FAKE_CONNECT:-ok} == ok ]]; then echo "connected to $1"; else echo "failed to connect to $1"; exit 1; fi ;;
  wait-for-device) if [[ ${FAKE_STATE:-device} == device ]]; then [[ ${1:-} == get-state ]] && echo device; else sleep 30; fi ;;
  push) mkdir -p "$(dirname "$(map "$2")")"; cp "$1" "$(map "$2")" ;;
  shell)
    c="$*"   # real adb joins the words of a shell command with spaces
    if [[ $c == "getprop ro.product.cpu.abi" ]]; then printf '%s\r\n' "${FAKE_ABI:-arm64-v8a}"; exit 0; fi
    mapped=$(map "$c")
    if [[ ${FAKE_DROP:-} == 1 && $c == *__ENG_EXIT* ]]; then bash -c "${mapped%%; echo __ENG_EXIT*}"; exit 0; fi
    bash -c "$mapped" | sed 's/$/\r/' ;;
  *) echo "fake adb: unsupported command $cmd" >&2; exit 1 ;;
esac
"#;

struct Sandbox {
    root: PathBuf,
}
impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("eng-ap-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&root).unwrap();
        Self {
            root: root.canonicalize().unwrap(),
        }
    }
    fn eng(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_eng"))
            .env("HOME", &self.root)
            .env_remove("PI_CODING_AGENT_DIR")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap()
    }
    fn ok(&self, cwd: &Path, args: &[&str]) -> String {
        let o = self.eng(cwd, args);
        assert!(
            o.status.success(),
            "eng {args:?}:\n{}\n{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }
    fn err(&self, cwd: &Path, args: &[&str]) -> String {
        let o = self.eng(cwd, args);
        assert!(!o.status.success(), "eng {args:?} unexpectedly succeeded");
        String::from_utf8_lossy(&o.stderr).into_owned()
    }
    fn helpers(&self) -> PathBuf {
        self.root.join(".config/engineering-core/helpers")
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn write_exec(p: &Path, body: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
}

// ------------------------------------------------------------ the device-test script

/// A fake device, a fake `adb`, and a build output with test binaries.
struct Rig {
    sb: Sandbox,
    device: PathBuf,
    out: PathBuf,
    bin: PathBuf,
}
impl Rig {
    fn new() -> Self {
        let sb = Sandbox::new();
        let device = sb.root.join("device");
        let out = sb.root.join("out/product");
        let bin = sb.root.join("bin");
        fs::create_dir_all(&device).unwrap();
        write_exec(&bin.join("adb"), FAKE_ADB);
        let rig = Self {
            sb,
            device,
            out,
            bin,
        };
        rig.binary("arm64", "my.unittests", "arm64");
        rig
    }
    /// Build output for `name` on `arch`; the "test" echoes its arguments and exits $TEST_EXIT.
    fn binary(&self, arch: &str, name: &str, tag: &str) {
        write_exec(
            &self.out.join(format!("testcases/{name}/{arch}/{name}")),
            &format!("#!/bin/sh\necho \"arch={tag} args: $*\"\nexit ${{TEST_EXIT:-0}}\n"),
        );
    }
    /// A PATH holding only the tools the script needs (and the fake adb when `with_adb`).
    fn path(&self, with_adb: bool) -> String {
        let tools = self.sb.root.join("tools");
        fs::create_dir_all(&tools).unwrap();
        for t in [
            "timeout", "tr", "sed", "mktemp", "basename", "dirname", "tee", "rm", "tail", "cat",
            "bash", "mkdir", "cp", "sleep",
        ] {
            let found = ["/usr/bin", "/bin"]
                .iter()
                .map(|d| Path::new(d).join(t))
                .find(|p| p.exists());
            let link = tools.join(t);
            if let (Some(f), false) = (found, link.exists()) {
                std::os::unix::fs::symlink(f, link).unwrap();
            }
        }
        if with_adb {
            format!("{}:{}", self.bin.display(), tools.display())
        } else {
            tools.display().to_string()
        }
    }
    fn run(&self, args: &[&str], envs: &[(&str, &str)], with_adb: bool) -> Output {
        let mut c = Command::new("bash");
        c.arg(SCRIPT)
            .args(args)
            .env_clear()
            .env("PATH", self.path(with_adb))
            .env("FAKE_DEVICE", &self.device)
            .env("ANDROID_PRODUCT_OUT", &self.out)
            .env("ANDROID_SERIAL", "10.1.0.10:5555")
            .env("ENG_DEVICE_WAIT", "1");
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().unwrap()
    }
    fn calls(&self) -> String {
        fs::read_to_string(self.device.join("calls.log")).unwrap_or_default()
    }
}
fn text(o: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&o.stdout).into_owned(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn the_real_exit_status_of_the_test_is_returned() {
    let r = Rig::new();
    for code in [0, 1, 7, 124, 130] {
        let o = r.run(&["my.unittests"], &[("TEST_EXIT", &code.to_string())], true);
        let (out, err) = text(&o);
        assert_eq!(o.status.code(), Some(code), "{out}\n{err}");
        assert!(out.contains("arch=arm64 args:"), "{out}");
        assert!(
            !out.contains("__ENG_EXIT"),
            "the status marker is not shown: {out}"
        );
    }
    assert!(
        !r.device.join("tmp/eng-device-test/my.unittests").exists(),
        "device cleaned up"
    );
    // A binary can also be given by path.
    let o = r.run(
        &[r.out
            .join("testcases/my.unittests/arm64/my.unittests")
            .to_str()
            .unwrap()],
        &[],
        true,
    );
    assert_eq!(o.status.code(), Some(0));
}

#[test]
fn test_arguments_arrive_unchanged() {
    let r = Rig::new();
    let o = r.run(
        &["my.unittests", "--", "--gtest_filter=Suite.*", "it's here"],
        &[],
        true,
    );
    let (out, err) = text(&o);
    assert_eq!(o.status.code(), Some(0), "{err}");
    assert!(
        out.contains("args: --gtest_filter=Suite.* it's here"),
        "{out}"
    );
}

#[test]
fn network_device_is_connected_and_an_offline_device_is_unavailable() {
    let r = Rig::new();
    assert_eq!(r.run(&["my.unittests"], &[], true).status.code(), Some(0));
    assert!(
        r.calls().contains("adb connect 10.1.0.10:5555"),
        "{}",
        r.calls()
    );
    // A failing `adb connect` is tolerated when the device is reachable anyway.
    assert_eq!(
        r.run(&["my.unittests"], &[("FAKE_CONNECT", "fail")], true)
            .status
            .code(),
        Some(0)
    );
    // Offline: exit 69 (blocked, not a code failure), and nothing is pushed.
    let r2 = Rig::new();
    let o = r2.run(&["my.unittests"], &[("FAKE_STATE", "offline")], true);
    let (_, err) = text(&o);
    assert_eq!(o.status.code(), Some(69), "{err}");
    assert!(err.contains("device unavailable"), "{err}");
    assert!(
        !r2.calls().contains("adb push") && !r2.calls().contains("adb -s 10.1.0.10:5555 push"),
        "{}",
        r2.calls()
    );
}

#[test]
fn missing_adb_and_lost_connection_are_unavailable() {
    let r = Rig::new();
    let o = r.run(&["my.unittests"], &[], false);
    assert_eq!(o.status.code(), Some(69));
    assert!(text(&o).1.contains("adb is not on PATH"));
    let o = r.run(&["my.unittests"], &[("FAKE_DROP", "1")], true);
    assert_eq!(o.status.code(), Some(69), "{:?}", text(&o));
    assert!(text(&o).1.contains("connection lost"));
}

#[test]
fn an_unbuilt_binary_is_a_usage_error_and_the_architecture_follows_the_device() {
    let r = Rig::new();
    let o = r.run(&["other.unittests"], &[], true);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o).1.contains("run the build first"));
    assert_eq!(r.run(&[], &[], true).status.code(), Some(2), "usage error");
    // Both architectures built: the device's ABI decides.
    r.binary("arm", "my.unittests", "arm");
    assert!(text(&r.run(&["my.unittests"], &[], true))
        .0
        .contains("arch=arm64"));
    assert!(
        text(&r.run(&["my.unittests"], &[("FAKE_ABI", "armeabi-v7a")], true))
            .0
            .contains("arch=arm ")
    );
}

// ------------------------------------------------------------ profile, staging, init

#[test]
fn profile_install_and_helper_staging() {
    let sb = Sandbox::new();
    assert!(sb
        .err(&sb.root, &["setup", "--profile", "nope"])
        .contains("available: android"));
    sb.ok(&sb.root, &["setup", "--profile", "android"]);
    let installed = sb.helpers().join("eng-device-test.sh");
    assert_eq!(
        fs::metadata(&installed).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::read_to_string(&installed).unwrap(),
        fs::read_to_string(SCRIPT).unwrap()
    );
    assert!(sb
        .ok(&sb.root, &["setup", "--profile", "android"])
        .contains("current    ~/.config/engineering-core/helpers/eng-device-test.sh"));

    // Other helpers are staged too; reserved names and symlinks never are.
    fs::write(sb.helpers().join("custom.sh"), "#!/bin/sh\necho custom\n").unwrap();
    fs::write(sb.helpers().join("engineering-runner.sh"), "evil").unwrap();
    std::os::unix::fs::symlink("/etc/passwd", sb.helpers().join("linked.sh")).unwrap();
    let ws = sb.root.join("ws");
    fs::create_dir_all(&ws).unwrap();
    let w = ws.display().to_string();
    let out = sb.ok(
        &ws,
        &[
            "env",
            "register",
            "phx",
            "--host-root",
            &w,
            "--runtime-root",
            &w,
        ],
    );
    assert!(
        out.contains("Staged helpers: custom.sh, eng-device-test.sh"),
        "{out}"
    );
    let bin = ws.join(".eng-mailbox/phx/bin");
    assert_eq!(
        fs::metadata(bin.join("custom.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert!(!bin.join("linked.sh").exists());
    assert_ne!(
        fs::read_to_string(bin.join("engineering-runner.sh")).unwrap(),
        "evil",
        "runner scripts are not replaceable"
    );

    // `eng env stage` picks up edits and removals; the runner scripts stay.
    fs::write(sb.helpers().join("custom.sh"), "#!/bin/sh\necho changed\n").unwrap();
    fs::remove_file(sb.helpers().join("eng-device-test.sh")).unwrap();
    sb.ok(&ws, &["env", "stage", "phx"]);
    assert_eq!(
        fs::read_to_string(bin.join("custom.sh")).unwrap(),
        "#!/bin/sh\necho changed\n"
    );
    assert!(!bin.join("eng-device-test.sh").exists());
    assert!(
        bin.join("engineering-runner-worker.sh").exists() && bin.join("eng-attach.sh").exists()
    );
    assert!(sb
        .err(&ws, &["env", "stage", "unknown"])
        .contains("not registered"));
}

/// A fake AOSP checkout `ws` with module `ws/vendor/acme/mod`, environment `phx` registered
/// over it, and the android profile staged.
fn aosp(sb: &Sandbox) -> (PathBuf, PathBuf) {
    let ws = sb.root.join("ws");
    let m = ws.join("vendor/acme/mod");
    fs::create_dir_all(ws.join(".repo")).unwrap();
    fs::create_dir_all(ws.join("build")).unwrap();
    fs::write(ws.join("build/envsetup.sh"), "").unwrap();
    fs::create_dir_all(&m).unwrap();
    fs::write(m.join("Android.bp"), "").unwrap();
    sb.ok(&sb.root, &["setup", "--profile", "android"]);
    let w = ws.display().to_string();
    sb.ok(
        &ws,
        &[
            "env",
            "register",
            "phx",
            "--host-root",
            &w,
            "--runtime-root",
            &w,
        ],
    );
    (ws, m)
}

#[test]
fn init_builds_tasks_from_commands_and_staged_helpers() {
    let sb = Sandbox::new();
    let (ws, m) = aosp(&sb);
    sb.ok(
        &m,
        &[
            "init",
            "--build-cmd",
            "mm my.target",
            "--test-cmd",
            "helper:eng-device-test.sh my.target -- --gtest_filter=A.*",
            "--yes",
            "--no-agents",
            "--timeout",
            "3600",
        ],
    );
    let cfg: Value =
        serde_json::from_slice(&fs::read(m.join(".pi/engineering.json")).unwrap()).unwrap();
    assert_eq!(cfg["environment"], "phx");
    assert_eq!(cfg["requires"], serde_json::json!({"test": ["build"]}));
    let build = cfg["tasks"]["build"][0][2].as_str().unwrap();
    assert!(
        build.contains("ANDROID_BUILD_TOP") && build.ends_with("exec 'mm' 'my.target'"),
        "{build}"
    );
    let helper = format!("{}/.eng-mailbox/phx/bin/eng-device-test.sh", ws.display());
    let test = cfg["tasks"]["test"][0][2].as_str().unwrap();
    assert!(
        test.contains(&format!(
            "exec 'bash' '{helper}' 'my.target' '--' '--gtest_filter=A.*'"
        )),
        "{test}"
    );
    // The staged helper is covered by the approval.
    sb.ok(&m, &["trust"]);
    let preview: Value = serde_json::from_str(&sb.ok(&m, &["preview", "test"])).unwrap();
    assert!(
        preview["trust_inputs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["path"] == helper.as_str()),
        "{preview}"
    );
    fs::write(Path::new(&helper), "#!/bin/sh\necho swapped\n").unwrap();
    assert!(
        sb.err(&m, &["plan", "test"]).contains("not trusted"),
        "editing the staged helper needs new approval"
    );
}

#[test]
fn init_command_options_and_their_errors() {
    let sb = Sandbox::new();
    let (_, m) = aosp(&sb);
    // Plain argv from the module directory when asked.
    let out = sb.ok(
        &m,
        &[
            "init",
            "--build-cmd",
            "make -j4",
            "--from-module",
            "--dry-run",
        ],
    );
    assert!(
        out.contains("\"make\"") && out.contains("\"-j4\"") && !out.contains("ANDROID_BUILD_TOP"),
        "{out}"
    );
    assert!(sb
        .err(
            &m,
            &["init", "--build-cmd", "mm x", "--build-script", "b.sh"]
        )
        .contains("mutually exclusive"));
    assert!(sb
        .err(
            &m,
            &[
                "init",
                "--build-cmd",
                "mm x",
                "--test-cmd",
                "t",
                "--test-script",
                "t.sh"
            ]
        )
        .contains("mutually exclusive"));
    assert!(sb
        .err(
            &m,
            &[
                "init",
                "--build-cmd",
                "mm x",
                "--test-cmd",
                "helper:missing.sh"
            ]
        )
        .contains("is not staged"));
    assert!(sb
        .err(&m, &["init", "--build-cmd", "mm 'unclosed"])
        .contains("badly quoted"));
    // Outside any environment a helper has nowhere to live.
    let host = sb.root.join("host");
    fs::create_dir_all(&host).unwrap();
    assert!(sb
        .err(
            &host,
            &[
                "init",
                "--build-cmd",
                "make",
                "--test-cmd",
                "helper:eng-device-test.sh x"
            ]
        )
        .contains("registered environment"));
    let out = sb.ok(&host, &["init", "--build-cmd", "make -j2", "--dry-run"]);
    assert!(
        out.contains("\"-j2\"") && !out.contains("requires"),
        "{out}"
    );
}
