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
#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default = "workspace")]
    pub workspace: String,
    #[serde(default = "build")]
    pub build_root: String,
    #[serde(default = "timeout")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub runtime: RuntimeConfig,
    #[serde(default)]
    pub tasks: BTreeMap<String, Vec<CommandSpec>>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}
impl Config {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        let mut v: serde_json::Value = serde_json::from_slice(raw)?;
        if let Some(r) = v.get_mut("runtime").and_then(|r| r.as_object_mut()) {
            r.entry("type")
                .or_insert(serde_json::Value::String("host".into()));
        }
        let c: Self = serde_json::from_value(v)?;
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
        for (name, items) in &c.tasks {
            if name.is_empty() {
                bail!("empty task name");
            }
            for item in items {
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
