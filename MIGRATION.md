# Migration

## From 1.5.x to 1.6.0

Reinstall (`cargo install --locked --path . --force`); nothing else is needed. The Pi extension and the managed AGENTS block are unchanged in this release (`eng setup --dry-run` reports them as current), so Pi users do nothing; the runner protocol, configuration format, trust records and run history are unchanged, so do not re-attach or re-trust because of this upgrade. To use another agent, see `eng agent install opencode` (docs/INSTALL.md section 6).

## From 1.5.1 (or 1.5.0) to 1.5.2

Reinstall (`cargo install --locked --path . --force`); nothing else is needed. Do not run `eng env attach` because of a `stale` report during a long build: with 1.5.2 `stale` means the runner is really gone. See the 1.5.1 note below for runs left `uncertain` by earlier versions.

## From 1.5.0 to 1.5.1

Reinstall (`cargo install --locked --path . --force`); nothing else is needed. A run that 1.5.0 recorded as `uncertain` / `runner_lost` although its build finished is resolved by `eng status ID` (or `eng recover ID`, or simply the next run): the runner's own report of the job is adopted. If its job really never reported (the runner or the container died), it stays `uncertain` and still needs investigation.

## From 1.4.0 to 1.5.0

1. **Check nothing is running.** `eng list --all --running` should list nothing (queued runs count as running).
2. **Install and refresh.**
   ```bash
   cargo install --locked --path . --force
   eng setup --upgrade      # refreshes unmodified assets and the managed AGENTS block; edited files get a *.eng-new proposal
   ```
   Then run `/reload` in Pi. The runner scripts did not change, so **no re-attach is needed**, and existing approvals stay valid.
3. **Optional: a platform profile.** For Android device tests: `eng setup --profile android`, then `eng env stage NAME` (see `docs/profiles/android.md`).
4. **Modules with a test task.** Existing configurations keep working. To make a test count only after a build of the same code, add `"requires": {"test": ["build"]}` (or re-create the configuration with `eng init`), then check `eng evidence`.

### Behavior changes to be aware of

- **Busy environment:** `eng start` (and Pi's `task_start`) now wait in a first-in-first-out queue instead of failing; the approval is re-verified when the run starts. `eng run` still fails at once unless `--queue` is given. A run waiting in the queue has status `queued` (it appears in `eng list --running`).
- **Verdict with a test task:** `eng evidence` (and Pi's verification report) reports `verified` only when every configured `build` and `test` task is verified on the current code; before, a configured test that was never run did not prevent `verified`. A project with only a `build` task behaves as before.
- **Exit code 69 means blocked:** a task that exits with 69 is reported as `blocked` (a prerequisite such as the test device is unavailable), not as a code failure.
- **`requires`:** a task with requirements counts only if each required task passed on the same code before it; otherwise it is shown as `unmet`.
- **Coverage:** a `coverage` task is reported next to the verdict and never changes it.
- **Pi:** it runs build, then test, in order; it runs coverage only when you ask.

### Rolling back to 1.4.0

Wait until no run is queued or running, then reinstall the previous `eng`. A 1.4.0 `eng` ignores the `requires` setting and runs every task normally, but it does not understand `queued` runs (let them finish or cancel them first), `eng evidence` no longer reports `unmet` or `blocked`, and the `helper:` tasks written by `eng init` still work because they are ordinary commands.

## From 1.3.x (1.3.5 to 1.3.7) to 1.4.0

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
- **Runner lost mid-run:** if the runner is gone during a run, the host reports `runner_lost` (within seconds since 1.5.1; 1.4.0 and 1.5.0 used 15 s of heartbeat silence alone, which wrongly fired on a busy but alive runner) instead of waiting for the task timeout.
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
