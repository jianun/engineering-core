//! Cooperative remote cancellation. No host PID is used as a container PID.
use anyhow::{bail, Result};
use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

// The private per-command directory is retained as a cancellation tombstone.
// A cancellation arriving before the wrapper starts is therefore not lost.
const WRAPPER: &str = r#"
set -eu
umask 077
p=$1; shift
mkdir -p -- "$p"
if [ -e "$p/cancel" ]; then touch "$p/stopped"; exit 130; fi
setsid "$@" &
child=$!
while kill -0 "$child" 2>/dev/null; do
  if [ -e "$p/cancel" ]; then
    kill -TERM -- "-$child" 2>/dev/null || true
    sleep 2
    kill -KILL -- "-$child" 2>/dev/null || true
    wait "$child" 2>/dev/null || true
    if kill -0 -- "-$child" 2>/dev/null; then exit 125; fi
    touch "$p/stopped"
    exit 130
  fi
  sleep 0.1
done
rc=0
wait "$child" || rc=$?
if kill -0 -- "-$child" 2>/dev/null; then exit 125; fi
touch "$p/stopped"
exit "$rc"
"#;

pub struct Remote {
    pub container: String,
    pub path: String,
}
impl Remote {
    pub fn new(container: &str) -> Result<Self> {
        // Resolve once, so a replacement container with the same name is not targeted.
        let out = Command::new("docker")
            .args([
                "inspect",
                "--type",
                "container",
                "--format",
                "{{.Id}}",
                container,
            ])
            .output()?;
        let id = String::from_utf8(out.stdout)?.trim().to_owned();
        if !out.status.success() || id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("Cannot resolve container identity");
        }
        Ok(Self {
            container: id,
            path: format!("/tmp/eng-task-{}", uuid::Uuid::new_v4().simple()),
        })
    }
    pub fn wrap(&self, mut argv: Vec<String>) -> Vec<String> {
        // Existing runtime argv: docker exec -w WORKDIR CONTAINER bash -lc COMMAND.
        argv[4] = self.container.clone();
        argv.splice(
            5..5,
            [
                "bash".into(),
                "-c".into(),
                WRAPPER.into(),
                "eng-wrapper".into(),
                self.path.clone(),
            ],
        );
        argv
    }
    fn probe(&self, script: &str) -> bool {
        let Ok(mut child) = Command::new("docker")
            .args([
                "exec",
                &self.container,
                "bash",
                "-c",
                script,
                "eng-probe",
                &self.path,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(s)) => return s.success(),
                Ok(None) => {}
                Err(_) => break,
            }
            if Instant::now() >= end {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        false
    }
    pub fn confirmed(&self) -> bool {
        self.probe("test -f \"$1/stopped\"")
    }
    pub fn cancel(&self) -> bool {
        if !self.probe("umask 077; mkdir -p -- \"$1\" && touch \"$1/cancel\"") {
            return false;
        }
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if self.confirmed() {
                return true;
            }
            thread::sleep(Duration::from_millis(100));
        }
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrapper_preserves_command() {
        let r = Remote {
            container: "id".into(),
            path: "/tmp/run".into(),
        };
        let a = r.wrap(
            [
                "docker", "exec", "-w", "/src", "name", "bash", "-lc", "make",
            ]
            .map(String::from)
            .to_vec(),
        );
        assert_eq!(a[4], "id");
        assert_eq!(&a[10..], &["bash", "-lc", "make"]);
    }
}
