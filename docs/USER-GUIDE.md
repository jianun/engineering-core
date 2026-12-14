# Engineering Core 1.6 — user guide

From setup to daily use. Installation, upgrading and troubleshooting are in [INSTALL.md](INSTALL.md); how it works is in [DESIGN.md](DESIGN.md). The "Status" section at the end lists what is still missing; `docs/ROADMAP.md` lists what comes next.

## Four steps

```bash
# 1. Once per machine: install scripts, Pi extension, policies, global AGENTS block
cargo install --locked --path . --force
eng setup                 # --dry-run to preview, --upgrade to refresh unmodified assets

# 2. Once per SDK environment (e.g. AOSP in Docker, initialized in Tmux)
cd ~/Phoenix_workspace/phx-aosp/vendor/.../soa-proxy
eng env attach phoenix    # discovers the container + bind mount, prints ONE command:
#   bash /workspace/.eng-mailbox/phoenix/bin/eng-attach.sh /workspace/.eng-mailbox/phoenix
# run it in the initialized SDK shell; the host verifies the handshake and registers the profile.

# 3. Once per module
eng init --build-script soa_proxy_unit_test.sh   # environment is auto-selected when unambiguous
eng preview build && eng trust

# 4. Daily
pi    # "Implement exponential backoff for subscription retries."
```

Before 1.4 each module had to repeat the container name, workdir, Host and runtime mailbox paths and the runner script path. Now each module has a two-line `.pi/engineering.json`:

```json
{ "environment": "phoenix", "tasks": { "build": [["./soa_proxy_unit_test.sh"]] } }
```

## Shared environments

A profile (`~/.config/engineering-core/environments/NAME.json`) maps a host root to a runtime root. Every module below the host root uses the same runner. The runtime working directory comes from the module's path relative to that root. The SDK is initialized once, in the user's shell. Modules of one environment share one resource ID, so their tasks run one at a time. A background run that finds the environment busy waits in a queue (see "Runs"); a foreground `eng run` fails at once with "busy".

- `eng env attach NAME` options: `--container C` (when several containers mount the path), `--host-root PATH` / `--runtime-root PATH` (instead of the whole mount), `--mailbox` / `--runtime-mailbox`, `--no-docker` (runner on the host), `--no-wait` and then `--verify`, `--dry-run`.
- The mailbox defaults to `<host_root>/.eng-mailbox/NAME` (0700, git-ignored). The runner scripts are copied into it, so nothing needs to be installed in the container. Helper scripts (see "Helper scripts and platform profiles") are copied into the same folder.
- The handshake proves that the shared directory is reachable from the shell and that a live runner is running. It does not isolate eng from malicious processes running as the same user.
- `eng env stage NAME` re-copies the helper scripts into the environment (attaching does this too).
- `eng env list|status|show|logs [NAME]`, `eng env stop NAME` (stops only the runner, never the container), `eng env remove NAME` (removes only the profile).
- `start`/`restart` on an external environment only prints the reattach procedure. eng never starts Docker or runs `lunch`.
- The approval digest covers both the project configuration and the profile bytes. Changing the profile invalidates trust for every module that uses it. The recorded container ID is checked before each dispatch, and a replaced container requires reattaching.
- Only exported variables are inherited. Aliases and shell functions such as `m`/`mm` are not; build scripts must source what they need.
- The container user must be able to read and write the 0700 mailbox. In practice that means the same UID as the host user, or root.

## Tasks from command lines

Besides `--build-script FILE` and `--test-script FILE`, `eng init` accepts command lines:

```bash
eng init --build-cmd 'mm my.unittests' --test-cmd 'helper:eng-device-test.sh my.unittests' --timeout 3600
```

- The text is split into words like a shell would (quotes only; no `$VAR`, `&&`, pipes or globs). For shell features use an explicit `sh -c '…'`. An unclosed quote is rejected.
- A first word `helper:NAME` runs the helper script `NAME` staged in the selected environment with bash. If it is not staged, `init` stops and tells you to run `eng env stage`.
- Inside an AOSP checkout the commands run from `$ANDROID_BUILD_TOP`, as when typed in the lunch'ed shell; `--from-module` runs them from the module directory. Outside AOSP they run from the module.
- `--build-cmd` excludes `--build-script`, and `--test-cmd` excludes `--test-script`. A test command also gets `"requires": {"test": ["build"]}`.
- `--dry-run` prints the exact argument lists before anything is written. `init` only generates `.pi/engineering.json`; later changes are made by editing it (and trusting again).

## Helper scripts and platform profiles

The core knows nothing about adb, `mm` or other platform tools. Platform specifics live in **helper scripts**: files in `~/.config/engineering-core/helpers/` that `eng env attach`, `eng env register` and `eng env stage NAME` copy into the environment's mailbox (`<mailbox>/bin/`, private, under your checkout), so that tasks inside the container can run them. Runner script names, symlinks, files over 1 MiB and unsafe names are never staged, and a helper you delete is removed from the environment at the next stage. A staged helper that a task runs is hashed into the approval like any referenced script, so editing it requires `eng trust` again.

A **profile** is an optional set of helper scripts shipped with eng: `eng setup --profile NAME` installs it (refresh with `--upgrade`). Available now:

| Profile | Contents | Guide |
|---|---|---|
| `android` | `eng-device-test.sh`: runs a native test binary on an adb device, returns its real exit status, exits 69 when the device is unavailable | [docs/profiles/android.md](profiles/android.md) |

## Configuration

- `eng config show` prints effective values. `eng config explain` shows where each value comes from (file:line, environment profile, default or derived). Add `--format json` for machine output.
- `environment` cannot be combined with `runtime` or `execution`. Existing v1.3.7 configurations work unchanged.
- Projects outside Git are supported. The configuration search stops at HOME.

## Upgrading v1.3.7 modules

`eng migrate --dry-run` shows how a module's own `runtime`/`execution` settings become `"environment": NAME`; `eng migrate` writes it (backup kept), then `eng preview build` and `eng trust`.

## What approval covers

`eng trust` binds the exact configuration, the environment profile and the contents of every file a task refers to directly (listed as `trust_inputs` in `eng preview`). Editing such a script requires trusting again. Files those scripts call are not covered.

**Skipping the Pi approval prompt.** By default the Pi adapter asks before it starts a task. A project can opt out for chosen tasks with `"auto_approve": ["build", "test"]` in `.pi/engineering.json` (only `build`, `test`, `lint` and `coverage` are honored; coverage still runs only when you ask for it). The key is part of the configuration, so it takes effect only after `eng trust`; editing it later makes the project untrusted again. The configuration digest, the trust check and the runner checks are unchanged. Reload Pi after updating the extension.

## Is the current code verified?

`eng evidence` shows, per configured task, whether a result covers the code as it is now: a run counts only if it started on exactly the current source state (Git HEAD, uncommitted changes and new files in the module, excluding the build root). Editing anything makes earlier results stale. Pi uses the same information (`workflow_status`), includes it in its final report, and is reminded once if it changed code without a covering build. Outside Git the state is `unknown`.

### Build and test as separate tasks

A configured `test` task is part of the verdict: the code is **verified** only when `build` and `test` are both verified on the current code (`lint` and other tasks only matter if they fail or block; `coverage` is reported next to the verdict but never part of it, see "Coverage" below).

If the test runs what the build produced, declare it in `.pi/engineering.json`:

```json
{ "tasks": { "build": [["…"]], "test": [["…"]] }, "requires": { "test": ["build"] } }
```

A task with `requires` counts only if each required task passed on the very same code, before it. Otherwise it is shown as `unmet` (for example "test: unmet, needs build verified first"). This stops a test that ran against an old binary, after the source changed, from being reported as verification. `eng init` writes this requirement when you give `--test-script`, and for CMake projects.

**Exit code 69 means "blocked".** A task that exits with 69 (`EX_UNAVAILABLE`) reports that a prerequisite is unavailable, for example the device that runs the tests is offline. The run is recorded as failed with exit code 69, but evidence reports it as `blocked`, and Pi reports it and asks you to restore the prerequisite instead of trying to change code. Use it in your test script for "device not reachable" and similar.

### Coverage

Coverage is the third standard task next to `build` and `test`. It is **reported next to the verdict and never part of it**: a coverage report describes the code, it does not decide whether the code is verified.

```bash
eng init --build-cmd '…' --test-cmd '…' --coverage-script cov.sh      # or --coverage-cmd "…"
```

- `eng init` writes `"requires": {"coverage": ["test"]}`. Coverage counts only if the tests were verified on the same code before it, and, through the chain, the build before that (coverage → test → build). Run in that order.
- `eng evidence` shows coverage as `verified`, `failed`, `unmet`, `stale` or `not run`, marked `[report only]`. A failing, blocked or running coverage run never changes the verdict, and a coverage report cannot make unverified code verified.
- A coverage task usually does its own instrumented build; it does not reuse the output of `build`. Switching between the two builds can cost a rebuild.
- Pi runs coverage only when you ask for it, in the order build, test, coverage. It reports coverage on its own "Coverage" line, with the summary and report location from the result log. It does not run coverage after every edit.

## Runs

`eng log latest --follow` streams the log live (Ctrl-C stops the viewer, not the build); `eng start build --follow` starts and follows. Records carry `status`, `exit_code` (the program's own status only) and `termination_reason` (`exited`, `timeout`, `cancelled`, `orphaned`, `rejected`, `unconfirmed`).

Runner protocol v2 (scripts staged by `eng env attach`): commands are passed as argument lists, never through `eval`; results separate the termination reason from the exit code, so a program that really exits 124 is reported as failed with 124. After upgrading eng, run `eng env attach NAME` again to switch a runner to v2; until then the old runner keeps working with protocol v1.


`eng status|log|wait|cancel|recover` accept a full ID, a unique lowercase hex prefix of at least 8 characters, or `latest`. These selectors are scoped to the current project. `eng list` is also project-scoped; use `--all`, `--running`, `--failed` or `--passed` to change that.

A background run (`eng start`, Pi's `task_start`) that finds the project, build root or shared environment busy waits in a first-in-first-out queue instead of failing. `eng status` shows `QUEUED (position N, waiting for run X)`. When its turn comes the run re-verifies the approval, so a configuration, profile or script changed while it waited fails it without running anything. `eng cancel` cancels a queued run; `--queue-timeout N` (default 7200 s) ends the wait as failed (`queue_timeout`); `--no-queue` restores fail-fast. A foreground `eng run` stays fail-fast unless `--queue` is given.

A run can end `uncertain` with reason `runner_lost` when the runner disappears during a job (its heartbeat is quiet **and** its lock `runner.lock` is free). The job's processes may still be running, so the environment stays blocked. If the runner is in fact alive, or the job later reports a result for that very run and runner generation, `eng status ID`, `eng recover ID`, `eng evidence` and the next run adopt the result by themselves (`late_result: true`, the log is completed from the runner's copy). A quiet heartbeat alone never makes a run lost: a heavy build can starve the heartbeat for tens of seconds while the runner is alive, and the host then keeps waiting and says so in the log. `ENG_RUNNER_LOST_SECS` (default 60) is the silence after which a runner whose lock cannot be checked counts as lost. `eng env status` and the check before each run use the same rule: a quiet heartbeat with the lock held is `busy` (a job runs) or `ready`, not `stale`; `stale` means the runner is gone. `eng env status --format json` shows `runner.lock` (`held`, `free` or `not checked`).

## Using an AI agent

Three ways to work, all backed by the same engine, approval and evidence rules:

| You use | Setup | How tasks and results reach the agent |
|---|---|---|
| a terminal | nothing | `eng run build`, `eng start test --follow`, `eng evidence` |
| Pi | `eng setup` | the extension adds project context every turn, asks you before builds (unless the project sets `auto_approve`, see "What approval covers"), and pushes results into the conversation |
| OpenCode (or another MCP client) | `eng agent install opencode` | the agent calls `eng` tools over MCP; it starts a task with `task_start` and polls `task_wait` (at most 55 s per call) |

Day to day with OpenCode: open it in a configured module and ask for the change. The agent reads the project context from the server's instructions, edits, then runs `task_start build` and `task_wait` until it ends, and reports passed / failed / blocked / not run with the evidence. Things worth knowing:

- Trust stays yours. Agents are told never to run `eng trust`; after a script change you review with `eng preview build` and run `eng trust` yourself.
- Ask OpenCode's `permission` settings to prompt before `task_start`, `task_run` and `task_cancel` if you want a confirmation step like Pi's.
- `eng agent status` shows whether the integration is current; `eng agent uninstall opencode` removes exactly what was added.
- `eng mcp --read-only` (register it with `eng agent install opencode --read-only`) lets an agent look but not start anything.
- Reference: [agents/mcp.md](agents/mcp.md); adding another agent: [agents/adapters.md](agents/adapters.md).

## Pi integration

Each turn, the extension adds an `engineering_core` section to the system prompt. It contains the project, the environment readiness, the configured tasks, the trust state and the workflow policy: classify the request, plan, edit within scope, verify with the configured tasks, use at most three repair attempts, and report passed / failed / blocked / not run. If the directory has no configuration, the section tells the model to offer `engineering_init`. If the configuration is invalid, the section reports the diagnostic and disables engineering execution. This is guidance, not enforcement. The CLI still enforces trust, approval digests and locks independently.

New tools: `engineering_init` (proposes the configuration and writes it only after approval; never trusts it) and `task_list`. The task tools accept selectors. `task_cancel` binds the approval to the resolved full ID.

## AGENTS.md

`eng setup` and `eng init` maintain one managed block delimited by `<!-- engineering-core:begin vX -->` … `<!-- engineering-core:end -->`. Text outside the block is preserved byte for byte, and a backup is kept before every change. A block that the user edited locally is never overwritten; `--upgrade` writes `AGENTS.md.eng-new` instead. Use `eng agents status|diff|install|upgrade [--global] [--dry-run]`.

## Status

Verified here: `cargo test` covers unit tests plus integration tests for setup idempotence and preservation, init discovery, and an end-to-end shared runner. That test runs two modules in one environment, inheriting exports, mapping workdirs, using selectors, enforcing busy serialization and invalidating trust when the profile changes. It uses a host runner; real Docker and Tmux attach have not been run here. The Pi extension type-checks against Pi 1.8 SDK types.

The Android device-test script ran the soa-proxy unit tests on a real device (717 tests, arm64); the automated tests drive it against a fake `adb` (a folder acting as the device).

Housekeeping: `eng history clean --keep 20 --dry-run`, then without `--dry-run`.

Still missing from the design: three-way AGENTS merge, and a recovery journal for interrupted upgrades. See [ROADMAP.md](ROADMAP.md).
