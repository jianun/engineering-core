use crate::config::RuntimeConfig;
use crate::context::Context as Project;
use anyhow::Result;
pub trait Runtime {
    fn wrap(&self, argv: &[String], seconds: u64) -> Result<Vec<String>>;
}
pub struct Host;
impl Runtime for Host {
    fn wrap(&self, argv: &[String], _: u64) -> Result<Vec<String>> {
        Ok(argv.to_vec())
    }
}
pub struct Docker {
    pub container: String,
    pub workdir: String,
    pub setup: Option<String>,
}
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}
impl Runtime for Docker {
    fn wrap(&self, argv: &[String], seconds: u64) -> Result<Vec<String>> {
        let setup = self
            .setup
            .as_ref()
            .map(|s| format!("source {}; ", quote(s)))
            .unwrap_or_default();
        let inner = format!(
            "set -e; {}cd -- {}; exec {}",
            setup,
            quote(&self.workdir),
            argv.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" ")
        );
        Ok(vec![
            "docker".into(),
            "exec".into(),
            "-w".into(),
            self.workdir.clone(),
            self.container.clone(),
            "bash".into(),
            "-lc".into(),
            format!(
                "exec timeout --foreground -k 5 {} bash -c {}",
                seconds,
                quote(&inner)
            ),
        ])
    }
}
pub fn runtime(c: &Project) -> Result<Box<dyn Runtime>> {
    match &c.data.runtime {
        RuntimeConfig::Tmux { .. } | RuntimeConfig::Runner { .. } => Ok(Box::new(Host)),
        RuntimeConfig::Host => Ok(Box::new(Host)),
        RuntimeConfig::Docker {
            container,
            workdir,
            setup,
        } => Ok(Box::new(Docker {
            container: container.clone(),
            workdir: workdir.clone(),
            setup: setup.clone(),
        })),
    }
}
pub fn commands(c: &Project, name: &str) -> Result<Vec<Vec<String>>> {
    c.data.commands(name)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_preserves_args() {
        let a = vec!["echo".into(), "a b".into()];
        assert_eq!(Host.wrap(&a, 1).unwrap(), a);
    }
    #[test]
    fn docker_setup_under_timeout() {
        let d = Docker {
            container: "dev".into(),
            workdir: "/src".into(),
            setup: Some("/sdk env".into()),
        };
        let a = d.wrap(&["make".into()], 20).unwrap();
        assert!(a[7].starts_with("exec timeout --foreground -k 5 20"));
        assert!(a[7].contains("source"));
    }
}
