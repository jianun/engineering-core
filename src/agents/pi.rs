//! Pi: the extension file and the global AGENTS block, installed by `eng setup` as before.
//! This adapter reports their state and applies them through the same code path.
use super::*;
use crate::bootstrap::{self, PiItem};

pub struct Pi;

fn action_of(item: &PiItem) -> Action {
    match item.action {
        "install" => Action::Create,
        "upgrade" | "append" => Action::Update,
        "current" => Action::Unchanged,
        _ => Action::Preserved,
    }
}

impl Agent for Pi {
    fn id(&self) -> &'static str {
        "pi"
    }
    fn name(&self) -> &'static str {
        "Pi"
    }
    fn detect(&self) -> Detection {
        let extra = crate::util::home()
            .map(|h| vec![h.join(".pi/agent/bin/pi")])
            .unwrap_or_default();
        detect_binary("pi", &extra)
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            pushes_results: true,
            approval_dialog: true,
            injects_prompt: true,
        }
    }
    fn install(&self, ctx: &Ctx) -> Result<Vec<Step>> {
        if ctx.scope == Scope::Project {
            bail!("Pi is configured per user; use --scope user");
        }
        let mut steps: Vec<Step> = bootstrap::pi_plan()?
            .into_iter()
            .map(|i| {
                let action = action_of(&i);
                let note = if i.note.is_empty() {
                    String::new()
                } else {
                    i.note.clone()
                };
                Step::new(i.what, i.path, action, note)
            })
            .collect();
        // Both items are applied together by the code `eng setup` uses; attach it once.
        if let Some(first) = steps.iter_mut().find(|s| s.action.changes()) {
            first.apply = Some(Box::new(bootstrap::pi_apply));
        }
        Ok(steps)
    }
    fn uninstall(&self, _ctx: &Ctx) -> Result<Vec<Step>> {
        let dir = crate::util::pi_agent_dir()?;
        Ok(vec![Step::new(
            "extension",
            dir.join("extensions/engineering-core.ts"),
            Action::Preserved,
            "remove this file and the managed block in AGENTS.md by hand; Pi is installed by `eng setup`",
        )])
    }
}
