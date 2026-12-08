use anyhow::{bail, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum CommandSpec {
    Text(String),
    Argv(Vec<String>),
}
impl CommandSpec {
    pub fn argv(&self) -> Result<Vec<String>> {
        let a = match self {
            Self::Text(s) => {
                shlex::split(s).ok_or_else(|| anyhow::anyhow!("invalid shell quoting"))?
            }
            Self::Argv(a) => a.clone(),
        };
        if a.is_empty() || a[0].is_empty() || a.iter().any(|s| s.contains('\0')) {
            bail!("invalid command argv");
        }
        Ok(a)
    }
}
#[derive(Debug, Deserialize, Default)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RuntimeConfig {
    #[default]
    Host,
    Docker {
        container: String,
        workdir: String,
        setup: Option<String>,
    },
    Tmux {
        target: String,
        shared_dir: String,
        workdir: String,
    },
    Runner {
        shared_dir: String,
        workdir: String,
    },
}
fn timeout() -> u64 {
    900
}
fn workspace() -> String {
    ".".into()
}
fn build() -> String {
    "build".into()
}
#[derive(Debug, Deserialize, Default)]
pub struct Execution {
    pub mode: Option<String>,
    /// Descriptive label from v1.3.7 configurations; accepted but not used.
    #[allow(dead_code)]
    pub profile: Option<String>,
    pub setup: Option<String>,
    pub shared_dir: Option<String>,
    pub runtime_shared_dir: Option<String>,
    pub runner_script: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default = "workspace")]
    pub workspace: String,
    #[serde(default = "build")]
    pub build_root: String,
    #[serde(default = "timeout")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub execution: Execution,
    #[serde(default)]
    pub tasks: BTreeMap<String, Vec<CommandSpec>>,
    /// `{"test": ["build"]}`: a result of the task counts as verification only if every
    /// listed task was verified on the same code, before it. Used by `eng evidence`.
    #[serde(default)]
    pub requires: BTreeMap<String, Vec<String>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}
impl Config {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        let diagnostics = crate::diagnostic::validate(raw);
        if !diagnostics.is_empty() {
            bail!(
                "{}",
                diagnostics
                    .iter()
                    .map(|d| format!(
                        "{}:{} {} {}: {}",
                        d.line, d.column, d.code, d.field, d.message
                    ))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        let mut v: serde_json::Value = serde_json::from_slice(raw)?;
        if let Some(r) = v.get_mut("runtime").and_then(|r| r.as_object_mut()) {
            r.entry("type")
                .or_insert(serde_json::Value::String("host".into()));
        }
        let mut c: Self = serde_json::from_value(v)?;
        if c.execution.mode.as_deref() == Some("direct") {
            if let RuntimeConfig::Docker { setup, .. } = &mut c.runtime {
                if c.execution.setup.is_some() {
                    *setup = c.execution.setup.clone();
                }
            }
        }
        if c.timeout_seconds == 0 || c.timeout_seconds > i64::MAX as u64 {
            bail!("invalid timeout");
        }
        for p in [&c.workspace, &c.build_root] {
            if p.is_empty() || p.contains('\0') {
                bail!("invalid path");
            }
        }
        if let RuntimeConfig::Docker {
            container,
            workdir,
            setup,
        } = &c.runtime
        {
            if container.is_empty()
                || container.starts_with('-')
                || container.contains('\0')
                || !workdir.starts_with('/')
                || workdir.contains('\0')
                || setup.as_ref().is_some_and(|s| s.contains('\0'))
            {
                bail!("invalid Docker configuration");
            }
        }
        if let RuntimeConfig::Tmux {
            target,
            shared_dir,
            workdir,
        } = &c.runtime
        {
            if target.is_empty()
                || target.starts_with('-')
                || !shared_dir.starts_with('/')
                || !workdir.starts_with('/')
                || [target, shared_dir, workdir]
                    .iter()
                    .any(|s| s.contains('\0'))
            {
                bail!("invalid Tmux configuration");
            }
        }
        for (name, items) in &c.tasks {
            if name.is_empty() || items.is_empty() {
                bail!("empty task name or commands");
            }
            for item in items {
                if matches!(item, CommandSpec::Text(_)) {
                    bail!(
                        "tasks.{}: expected nested command arrays, e.g. [[\"make\",\"-j8\"]]",
                        name
                    );
                }
                item.argv()?;
            }
        }
        for name in ["build", "test", "lint", "clean"] {
            if let Some(v) = c.extra.get(name) {
                let items: Vec<CommandSpec> = serde_json::from_value(v.clone())?;
                for item in items {
                    item.argv()?;
                }
            }
        }
        Ok(c)
    }
    pub fn mailbox(&self) -> Option<(&str, &str)> {
        match &self.runtime {
            RuntimeConfig::Tmux {
                shared_dir,
                workdir,
                ..
            }
            | RuntimeConfig::Runner {
                shared_dir,
                workdir,
            } => Some((shared_dir, workdir)),
            RuntimeConfig::Docker { workdir, .. }
                if self.execution.mode.as_deref() == Some("persistent") =>
            {
                self.execution
                    .shared_dir
                    .as_deref()
                    .map(|s| (s, workdir.as_str()))
            }
            _ => None,
        }
    }
    /// Names of all configured tasks (nested `tasks` plus legacy top-level forms).
    pub fn task_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.tasks.keys().cloned().collect();
        for k in ["build", "test", "lint", "clean"] {
            if self.extra.contains_key(k) && !names.iter().any(|n| n == k) {
                names.push(k.into());
            }
        }
        names
    }
    pub fn all_commands(&self) -> Vec<Vec<String>> {
        self.task_names()
            .iter()
            .filter_map(|n| self.commands(n).ok())
            .flatten()
            .collect()
    }
    pub fn commands(&self, name: &str) -> Result<Vec<Vec<String>>> {
        let a = if let Some(items) = self.tasks.get(name) {
            items
                .iter()
                .map(CommandSpec::argv)
                .collect::<Result<Vec<_>>>()?
        } else if let Some(v) = self.extra.get(name) {
            let items: Vec<CommandSpec> = serde_json::from_value(v.clone())?;
            items
                .iter()
                .map(CommandSpec::argv)
                .collect::<Result<Vec<_>>>()?
        } else {
            bail!("Task not configured");
        };
        if a.is_empty() {
            bail!("Task not configured");
        }
        Ok(a)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_override() {
        let c =
            Config::parse(br#"{"build":["make -j4"],"tasks":{"build":[["echo","a b"]]}}"#).unwrap();
        assert_eq!(c.commands("build").unwrap()[0], vec!["echo", "a b"]);
    }
    #[test]
    fn invalid_config() {
        for s in [
            r#"{"timeout_seconds":0}"#,
            r#"{"runtime":{"type":"docker","container":"-x","workdir":"/src"}}"#,
            r#"{"tasks":{"build":[[]]}}"#,
        ] {
            assert!(Config::parse(s.as_bytes()).is_err());
        }
    }
}
