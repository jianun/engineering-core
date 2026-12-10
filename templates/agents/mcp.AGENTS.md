# Engineering Core (MCP tools)

- When the `eng` MCP server is connected, its instructions describe the current project (environment, tasks, trust, verification); follow them. The tools may be listed with a prefix such as `eng_`.
- Run builds and tests only through the eng tools (`task_run` for quick tasks, `task_start` then `task_wait` for longer ones); never run configured build or test commands directly in a shell.
- Command dispatch is not success. Wait for a terminal state, read the log, and report passed / failed / blocked / not run accurately.
- Never retry uncertain, abandoned or overlapping runs. Stop and report; recovery is a human decision.
- Never run `eng trust`, `eng env attach`, start/stop/restart Docker, or re-initialize an SDK yourself. Ask the engineer.
- Edits after a build invalidate that result; check `workflow_status` and rebuild before claiming success. A build script passing does not prove tests ran.
- Run coverage only when the engineer asks for it.
- Bound repair loops to three attempts; stop on repeated failure or uncertain execution.
- Report changes, actual verification evidence and remaining risks. Ask before destructive operations, commits or pushes.
