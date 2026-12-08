# Engineering Core (global)

- When an `engineering_core` section is present in the system prompt, follow its workflow; it reflects the live project configuration.
- Run builds and tests only through `engineering_task` / `task_start`; never run configured build or test commands directly in a shell.
- Command dispatch is not success. Wait for a terminal state, read the log, and report passed / failed / blocked / not run accurately.
- Never retry uncertain, abandoned or overlapping runs. Stop and report; recovery is a human decision.
- Never run `eng trust`, `eng env attach`, start/stop/restart Docker, or re-initialize an SDK yourself. Ask the engineer.
- Edits after a build invalidate that result; check `workflow_status` and rebuild before claiming success. A build script passing does not prove tests ran.
- Bound repair loops to three attempts; stop on repeated failure or uncertain execution.
- Plan and request review before concurrency, lifecycle, protocol or security changes. Prefer explicit ownership, RAII, deterministic tests and safe cancellation.
- Report changes, actual verification evidence and remaining risks. Ask before destructive operations, commits or pushes.
