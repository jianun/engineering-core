//! The "engineering_core" section that agents receive for a project: the project's facts
//! (environment, tasks, trust, verification) plus the workflow rules.
//!
//! One implementation for every agent, so the rules cannot drift between adapters. A
//! [`Style`] captures the only things that really differ between agents: whether finished
//! runs are pushed into the conversation, and what the foreground tool is called.
use crate::{task, util::tilde};
use serde_json::Value;
use std::path::Path;

pub struct Style {
    /// The tool that runs a short task and waits for it.
    pub foreground_tool: &'static str,
    /// Whether the agent integration posts a finished run's result into the conversation.
    pub pushes_results: bool,
}

/// Agents that reach eng through MCP: results are polled with `task_wait`.
pub const GENERIC: Style = Style {
    foreground_tool: "task_run",
    pushes_results: false,
};

fn background_rule(style: &Style) -> String {
    if style.pushes_results {
        format!("- Builds: use task_start. It returns immediately; the integration watches the run and posts its result into the conversation when it finishes. If the shared environment is busy, the run waits in a first-in-first-out queue and starts by itself; its approval is re-checked when it starts. After task_start, tell the engineer the run ID and END YOUR TURN; do not call task_wait or poll task_status unless the engineer explicitly asks you to wait. {} blocks until the task ends: use it only for tasks known to take well under a minute.", style.foreground_tool)
    } else {
        format!("- Builds and tests: for a quick task use {fg} (it starts the task and waits up to about a minute). For anything longer use task_start, then call task_wait repeatedly (each call waits at most about a minute; a `pending` result means the run is still going) until the run ends, telling the engineer what is happening between calls. If the shared environment is busy, the run waits in a first-in-first-out queue and starts by itself; its approval is re-checked when it starts. Do not start the same task again while a run of it is active.", fg = style.foreground_tool)
    }
}

/// The workflow rules.
pub fn workflow(style: &Style) -> String {
    [
        "Workflow (classify the request first; classification never authorizes mutation by itself):".to_owned(),
        "- implement / debug / refactor / test: understand the relevant code, state a short plan (request review first for concurrency, lifecycle, protocol or security changes), edit only within the request, then verify with the configured tasks. Read the log on failure; at most 3 repair attempts, then stop and report.".to_owned(),
        background_rule(style),
        "- review / design / explain / docs: read-only by default; no builds unless asked.".to_owned(),
        "- Never run configured build/test commands through the shell. Never run `eng trust`, `eng env attach`, Docker lifecycle commands or SDK initialization yourself; ask the engineer.".to_owned(),
        "- A result counts only for the current code: any edit after a build invalidates it. workflow_status tells you which configured tasks cover the current code. A build script passing does not prove tests ran unless a test task ran. When a test task is configured, the code is verified only after build AND test are verified.".to_owned(),
        "- Run the tasks in dependency order: workflow_status shows a task as `unmet` when it needs another task verified on the same code first (usually test needs build); run the required task first, then the dependent one, each via task_start or task_run (wait for the first result before starting the second). A test that ran before the build on the same code does not count.".to_owned(),
        "- `blocked` (a task exited with code 69) means a prerequisite is unavailable, for example the test device is offline. It is NOT a code failure: report it, ask the engineer to restore the prerequisite, and do not change code or retry in a loop.".to_owned(),
        "- Coverage: if a `coverage` task is configured, run it ONLY when the engineer asks for coverage, never automatically after edits. Run the tasks in order (build, test, then coverage; coverage requires the test verified on the same code first), each via task_start or task_run. Coverage is reported next to the verdict and never changes it: add a separate \"Coverage\" line to your report (report generated / failed / blocked / unmet / stale / not run, with the run ID) and quote the coverage summary and report location from the result log.".to_owned(),
        "- Final report after changing code: what changed, then a \"Verification\" line per configured task taken from workflow_status: verified (run ID) / failed (run ID) / running (run ID) / blocked (say what is unavailable) / unmet (say what must run first) / not run / stale. Never call an uncertain or abandoned run a success, and never retry it automatically.".to_owned(),
    ]
    .join("\n")
}

/// One line per configured task: its state on the current code.
fn describe(evidence: &Value) -> String {
    let Some(tasks) = evidence["tasks"].as_object() else {
        return String::new();
    };
    tasks
        .iter()
        .map(|(name, t)| {
            let run = t["run_id"]
                .as_str()
                .map(|i| format!(" (run {})", &i[..i.len().min(8)]))
                .unwrap_or_default();
            let needs = t["unmet"]
                .as_array()
                .filter(|u| !u.is_empty())
                .map(|u| {
                    let names: Vec<&str> = u.iter().filter_map(Value::as_str).collect();
                    format!(" (needs {} verified first)", names.join(", "))
                })
                .unwrap_or_default();
            let report = if t["report_only"] == true {
                " [report only]"
            } else {
                ""
            };
            format!(
                "{name}: {}{run}{needs}{report}",
                t["state"].as_str().unwrap_or("?").replace('_', " ")
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The section for the project at `project`. Never fails: problems become guidance text.
pub fn section(project: &Path, style: &Style) -> String {
    let ctx = match crate::context_json(project) {
        Ok(v) => v,
        Err(e) => {
            let msg = format!("{e:#}");
            return if msg.contains("No project configuration") {
                "This directory has no Engineering Core configuration. If the engineer wants managed builds/tests, offer engineering_init (it shows the proposed .pi/engineering.json first); the engineer must review it and run `eng trust` before tasks can run.".to_owned()
            } else {
                format!(
                    "Engineering Core configuration is INVALID, so engineering execution is disabled:\n{}\nAsk the engineer to fix it (`eng validate`, `eng config explain`). Do not fall back to raw build commands.",
                    msg.chars().take(1500).collect::<String>()
                )
            };
        }
    };
    let module = ctx["module"].as_str().unwrap_or("?");
    let env = match ctx["environment"].as_str() {
        Some(name) => {
            let state = ctx["environment_status"]["state"]
                .as_str()
                .unwrap_or("unknown");
            let advice = if matches!(state, "stopped" | "stale" | "unavailable") {
                format!(" — runner not usable; ask the engineer to run `eng env attach {name}` and run the printed command in the container terminal where envsetup/lunch is done. Do not restart Docker.")
            } else {
                String::new()
            };
            format!("{name} ({state}){advice}")
        }
        None => format!("none (runtime: {})", ctx["runtime"].as_str().unwrap_or("?")),
    };
    let tasks: Vec<&str> = ctx["tasks"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let no_test = if tasks.contains(&"test") {
        ""
    } else {
        " (no test task: report tests as not run)"
    };
    let trusted = if ctx["trusted"] == true {
        "yes".to_owned()
    } else {
        "NO — task tools will fail; ask the engineer to review `eng preview build` and run `eng trust`".to_owned()
    };
    let mut lines = vec![
        format!("Engineering Core project: {}", tilde(Path::new(module))),
        format!("Environment: {env}"),
        format!(
            "Configured tasks: {}{no_test}; timeout {}s",
            if tasks.is_empty() {
                "none".to_owned()
            } else {
                tasks.join(", ")
            },
            ctx["timeout_seconds"]
        ),
        format!("Trusted: {trusted}"),
        "Run selectors accept a full ID, an 8+ character prefix, or \"latest\".".to_owned(),
    ];
    if let Ok(e) = task::evidence_value(project) {
        lines.push(format!(
            "Verification of the current code: {} ({}).",
            e["verdict"].as_str().unwrap_or("?").replace('_', " "),
            describe(&e)
        ));
    }
    lines.push(workflow(style));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn project(config: Option<&str>) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("eng-prompt-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(d.join(".pi")).unwrap();
        if let Some(c) = config {
            fs::write(d.join(".pi/engineering.json"), c).unwrap();
        }
        d
    }

    #[test]
    fn problems_become_guidance_not_errors() {
        let none = std::env::temp_dir().join(format!("eng-prompt-none-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&none).unwrap();
        assert!(section(&none, &GENERIC).contains("no Engineering Core configuration"));
        let bad = project(Some(r#"{"tasks":{"build":[]}}"#));
        let s = section(&bad, &GENERIC);
        assert!(
            s.contains("INVALID") && s.contains("Do not fall back to raw build commands"),
            "{s}"
        );
        fs::remove_dir_all(none).unwrap();
        fs::remove_dir_all(bad).unwrap();
    }

    #[test]
    fn a_project_section_has_the_facts_and_the_rules() {
        let d = project(Some(
            r#"{"tasks":{"build":[["true"]],"coverage":[["true"]]}}"#,
        ));
        let s = section(&d, &GENERIC);
        for needle in [
            "Engineering Core project:",
            "Configured tasks: build, coverage (no test task: report tests as not run); timeout 900s",
            "Trusted: NO",
            "Run selectors accept a full ID",
            "Verification of the current code:",
            "Workflow (classify the request first",
            "Never run `eng trust`",
            "`blocked` (a task exited with code 69)",
            "Coverage: if a `coverage` task is configured",
            "task_run",
        ] {
            assert!(s.contains(needle), "missing {needle:?} in:\n{s}");
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn the_style_changes_how_results_are_collected() {
        let polling = workflow(&GENERIC);
        assert!(
            polling.contains("call task_wait repeatedly") && !polling.contains("END YOUR TURN")
        );
        let pushed = workflow(&Style {
            foreground_tool: "engineering_task",
            pushes_results: true,
        });
        assert!(
            pushed.contains("END YOUR TURN") && pushed.contains("engineering_task blocks until")
        );
        assert!(!pushed.contains("call task_wait repeatedly"));
        // Everything else is shared.
        for rule in [
            "Never run configured build/test commands",
            "unmet",
            "Final report after changing code",
        ] {
            assert!(polling.contains(rule) && pushed.contains(rule), "{rule}");
        }
    }

    #[test]
    fn evidence_is_described_per_task() {
        let e = serde_json::json!({"tasks": {
            "build": {"state": "verified", "run_id": "0123456789abcdef0123456789abcdef"},
            "test": {"state": "unmet", "unmet": ["build"]},
            "coverage": {"state": "not_run", "report_only": true}}});
        assert_eq!(
            describe(&e),
            "build: verified (run 01234567); coverage: not run [report only]; test: unmet (needs build verified first)"
        );
    }
}
