# Migrating to 1.4.0

## From 1.3.x (1.3.5 to 1.3.7)

1. **Check nothing is running.** Run `eng list --all --running`; it should list nothing. Wait for or cancel active runs, and resolve any `uncertain`/`abandoned` ones first.
2. **Install and set up.**
   ```bash
   cargo install --locked --path . --force
   eng setup --dry-run     # review; your extension symlink and edited files are preserved
   eng setup               # installs the runner scripts and the Pi extension (unless yours is a symlink)
   ```
3. **Register each build container once.** From the mounted source checkout, run `eng env attach NAME`, then run the printed command in the container terminal where envsetup/lunch is done. Attaching restarts the runner from that terminal with protocol 2. It refuses to do so while a task is running, and it never touches the container itself.
4. **Convert each module.**
   ```bash
   cd <module>
   eng migrate --dry-run   # shows the diff and whether the working directory changes
   eng migrate             # keeps tasks, timeout and other fields; writes engineering.json.bak-<time>
   eng preview build && eng trust
   ```
   - Modules without a configuration: run `eng init` instead.
   - Direct-Docker and host configurations: no conversion is needed.
5. **Re-approve once.** Approval now also covers the scripts a task runs, so every module that references a script shows as untrusted once. Run `eng preview build` and `eng trust`.
6. **Stop the old runners.** Once no module uses a 1.3.x mailbox, stop each old runner from its container terminal: `bash <old-scripts>/engineering-runner.sh stop <old-mailbox>`.
7. **Reload Pi** (`/reload`). The extension works with both the new JSON envelope and older `eng` builds.

### Behavior changes to be aware of

- **Exit codes 124, 125 and 130:** a program that really exits with one of them is now reported as `failed` with that code, not as timeout, uncertain or cancelled. Use `termination_reason` to see why a run ended.
- **`exit_code`:** it is `null` for timeouts, cancellations and unconfirmed runs. The CLI exit statuses are unchanged.
- **Pre-dispatch runner checks:** when the runner is not running or its heartbeat is stale, the run is recorded as `failed`, not `uncertain`, and no longer blocks the environment.
- **Runner lost mid-run:** if the runner's heartbeat stops during a run, the host reports `runner_lost` within about 15 s instead of waiting for the task timeout.
- **Verdict with a test task:** `eng evidence` (and Pi's verification report) now reports `verified` only when every configured `build` and `test` task is verified on the current code; before, a configured test that was never run did not prevent `verified`. Exit code 69 is reported as `blocked`.
- **Busy environment:** `eng start` (and Pi's `task_start`) now queue behind the running task instead of failing; the approval is re-verified when the run starts. `eng run` still fails at once unless `--queue` is given.
- **`eng list` scope:** it now shows the current project by default; use `--all` for every project.
- **Selectors:** `status`/`log`/`wait`/`cancel` accept `latest` and ID prefixes of 8 or more characters.
- **`--format json`:** it now returns the versioned envelope (`schema_version`, `ok`, `data`, `diagnostics`) for every command. Scripts that used `--format json` with `status`, `list`, `wait` or `env status` must read `data`. `validate --format json` also keeps its 1.3 top-level `valid`/`file`/`diagnostics` keys. Output without `--format json` is unchanged.
- **Approval scope:** approval covers referenced scripts, and `eng preview` lists them as `trust_inputs`.

## Rollback

1. Wait until no task is running (`eng list --all --running` is empty).
2. Stop the 1.4 runner from the container terminal: `eng env stop NAME`, or the runner script `stop` command.
3. Reinstall the previous `eng`.
4. Restore `.pi/engineering.json.bak-*`.
5. Restart the old runner from its scripts.

Never discard `uncertain` or `abandoned` run records before confirming that their processes have stopped. Run history and trust records stay in place. A 1.3 runner does not understand protocol-2 requests, and a 1.4 host falls back to protocol 1 only when the mailbox advertises no protocol.
