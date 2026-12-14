# Engineering Core 1.6.0

Engineering Core is a local control plane for AI-assisted development with [Pi](https://github.com/earendil-works). Pi reads requirements and edits code. Engineering Core (`eng`) resolves the project, runs the configured builds and tests in the right environment, records evidence, and enforces approval. The main use case is an AOSP C++ module built in an existing Docker container whose build environment was set up interactively (`source build/envsetup.sh && lunch …`). Plain host projects (Cargo, CMake, Gradle, Maven) work too.

Linux is the supported platform. The CLI builds on macOS, but the runner is Linux-only.

## Install

```bash
cargo install --locked --path . --force     # puts `eng` in ~/.cargo/bin
eng setup                                   # --dry-run to preview, --upgrade after updating eng
```

`eng setup` installs these into `~/.config/engineering-core/`:

- the runner scripts
- the Pi extension (`~/.pi/agent/extensions/engineering-core.ts`)
- model-routing policies
- a managed block in `~/.pi/agent/AGENTS.md`

It never overwrites files you changed. User-modified files and symlinks are preserved, and `--upgrade` writes `*.eng-new` proposals for them and backs up whatever it replaces.

## Set up a project

**Building inside a Docker container (e.g. AOSP).** Do this once per container setup:

```bash
# Host terminal, inside the source checkout that is mounted into the container:
cd ~/workspace/aosp
eng env attach phoenix          # "phoenix" is any name; prints one command and waits
# Container terminal where envsetup/lunch is done: run the printed command, e.g.
bash ~/workspace/aosp/.eng-mailbox/phoenix/bin/eng-attach.sh ~/workspace/aosp/.eng-mailbox/phoenix
```

Then, once per module:

```bash
cd ~/workspace/aosp/vendor/acme/my-module
eng init --build-script my_module_unit_test.sh   # finds scripts in the module or at the AOSP root
eng preview build                                # exact commands, environment, covered files
eng trust
```

**Building on the host.** Run `cd <project>; eng init; eng preview build; eng trust`. Build commands for Cargo, CMake, Gradle and Maven are inferred.

Every module under the checkout shares the attached environment:

- The SDK is initialized once, in your own terminal; eng never runs `lunch` and never starts, stops or restarts containers.
- Modules in one environment build one at a time. A background run (`eng start`, Pi) that finds the environment busy waits in a first-in-first-out queue and starts by itself; a foreground `eng run` fails at once with "busy" unless you add `--queue`.
- When the container restarts or you redo envsetup/lunch, run `eng env attach NAME` again.

A module's configuration (`.pi/engineering.json`) is typically two lines:

```json
{ "environment": "phoenix", "timeout_seconds": 3600,
  "tasks": { "build": [["bash", "-c", "cd -- \"${ANDROID_BUILD_TOP:?...}\" && exec ./my_module_unit_test.sh"]] } }
```

## Daily use

**In Pi**, ask in plain language ("implement …", "start the build", "is this verified?"):

- Pi starts builds in the background and stays usable. The footer shows progress, and the result is posted into the conversation.
- Every final report states which configured tasks cover the current code.
- If Pi changed code without a covering build, it is reminded once.

**On the command line:**

| Command | Purpose |
|---|---|
| `eng run build [--queue]` / `eng start build [--follow]` | Foreground (blocks; Ctrl-C cancels; fails when busy unless `--queue`) / background run (queues when busy; `--queue-timeout N`, default 7200 s, or `--no-queue`) |
| `eng status latest`, `eng list [--all\|--running\|--failed\|--passed]` | State and history; selectors: full ID, 8+ char prefix, `latest` |
| `eng log latest [--follow] [--tail N]`, `eng wait latest` | Logs (follow is live; Ctrl-C stops the viewer only) |
| `eng cancel latest`, `eng recover ID` | Cancellation; conservative recovery of unresolved runs |
| `eng evidence` | Whether build/test results cover the code as it is now |
| `eng env list\|status\|logs\|stop [NAME]` | Environments and runner health |
| `eng config show\|explain`, `eng validate`, `eng doctor` | Effective configuration with provenance; static and runtime checks |
| `eng migrate`, `eng history clean`, `eng agents status\|diff\|upgrade` | Upgrade old configs, prune history, manage AGENTS blocks |
| `eng init --build-cmd "…" --test-cmd "…"`, `eng env stage NAME`, `eng setup --profile NAME` | Tasks from command lines (`helper:NAME` runs a staged helper script); copy helper scripts into an environment; install a platform profile |

Output depends on where it goes:

- **Terminal:** commands print readable text.
- **Pipe:** they print JSON, unchanged since 1.3.
- **`--format json`:** a versioned envelope, `{"schema_version":1,"ok":…,"data":…,"diagnostics":[{"code":…,"message":…}]}`, with stable error codes (`E_UNTRUSTED`, `E_BUSY`, `E_UNKNOWN_ID`, `E_AMBIGUOUS_ID`, `E_UNRESOLVED_RUN`, `E_ENV_UNAVAILABLE`, `E_NO_CONFIG`, `E_NO_TASK`, `E_CONFIG`, `E_FAILED`).

**Exit codes:**

- `passed`: 0
- `failed`: the program's own status
- `timeout`: 124
- `cancelled`: 130
- uncertain, abandoned or an error: 2
- `wait` deadline reached while the run is still active: 3 (`pending`)

## Run states

The **status** of a run is one of:

- `passed`: the only success
- `queued`: waiting for the environment (`queue.position`, `queue.blocked_by`); not started yet
- `failed`, `timeout`, `cancelled`
- `uncertain` or `abandoned`: termination could not be proven, for example because the runner or worker died. These **block** new runs in the same module or environment until a person investigates. `eng recover` resolves only runs where nothing was started.

A separate **termination reason** says why the run ended:

- `exited`: the program ended by itself
- `timeout`, `cancelled`
- `orphaned`: processes outlived the command
- `rejected`: the runner refused the request
- `runner_lost`: the runner is gone (its heartbeat is quiet and its lock is free). A quiet heartbeat alone never counts, because a heavy build can starve it; and a run recorded this way resolves itself when its job later reports a result for that run (`eng status`, `eng recover` or the next run adopts it)
- `queue_timeout`: gave up waiting in the queue; nothing was started

`exit_code` is only ever the program's own status.

## Build and test as separate tasks

A configured `test` task is part of the verdict: the code is verified only when `build` and `test` are both verified on the current code. If the test runs what the build produced, add `"requires": {"test": ["build"]}`: a test result then counts only if a build of the same code passed before it, so a test that ran against an old binary after an edit is shown as `unmet` instead of verified. A task that exits with **69** reports that a prerequisite is unavailable (for example the test device is offline): evidence shows `blocked`, and Pi reports it instead of changing code.

### Coverage

Coverage is the third standard task. It is reported next to the verdict and never part of it. `eng init ... --coverage-script FILE` (or `--coverage-cmd "…"`) writes `"requires": {"coverage": ["test"]}`, so coverage counts only after the tests were verified on the same code. `eng evidence` marks it `[report only]`; a failing or running coverage run does not change the verdict. Pi runs coverage only when you ask for it.

### Examples

**CMake.** `ctest` runs what the build produced, so `eng init` writes the requirement for you:

```json
{ "requires": { "test": ["build"] },
  "tasks": {
    "build": [["cmake", "-S", ".", "-B", "build"], ["cmake", "--build", "build"]],
    "test":  [["ctest", "--test-dir", "build", "--output-on-failure"]] } }
```

**Rust.** A plain `cargo test` compiles what it needs, so `eng init` writes no requirement for Cargo projects. Add one when the test step uses the release binary, for example an end-to-end script:

```json
{ "requires": { "test": ["build"] },
  "tasks": {
    "build": [["cargo", "build", "--release"]],
    "test":  [["cargo", "test"], ["./tests/e2e.sh"]] } }
```

**An unavailable prerequisite.** A test script reports "cannot run here" with exit code 69, so the result is `blocked` and not a code failure:

```bash
#!/usr/bin/env bash
# tests/e2e.sh
pg_isready -q -h localhost || { echo "database not reachable" >&2; exit 69; }
./target/release/mytool --selftest
```

Check the effect with `eng evidence`: a test that was run before any build of the current code shows `unmet`, a test never run shows `not run`, and build then test on the same code gives the verdict `verified`.

## Other AI agents (MCP)

`eng mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server that gives any MCP-capable agent (OpenCode, Claude Code, Codex, …) the same tools as the Pi extension: project context, `workflow_status`, `task_start`/`task_run`/`task_wait`/`task_status`/`task_log`/`task_cancel`, `task_plan`, `engineering_init`. The engine, `eng trust` and the evidence rules are the same for every agent; `eng mcp --read-only` offers only tools that cannot start or change anything, and `eng context --prompt` prints the agent instructions for a project. `eng agent install opencode` wires it into OpenCode (verified with 2.2.5): the MCP server entry in your `opencode.jsonc` (comments and other servers untouched), a managed instruction block, backups, and a check with `opencode mcp list`; `eng agent list|status|uninstall` complete it. Differences from Pi (results are polled with `task_wait`, approval is the client's permission prompt) are in [docs/agents/mcp.md](docs/agents/mcp.md); adding another agent means one adapter file ([docs/agents/adapters.md](docs/agents/adapters.md)).

## Platform profiles

The core knows nothing about adb, `mm` or other platform tools. Platform specifics are optional **profiles** made of helper scripts: `eng setup --profile NAME` installs them into `~/.config/engineering-core/helpers/`, and `eng env attach|register|stage` copies helpers into the environment (private, under your checkout, covered by the approval) so tasks can run them with `helper:NAME`. Available profile: [android](docs/profiles/android.md), a device-test script that returns the test's real exit status and exit 69 when the device is unavailable. You can add your own helpers to the same directory.

## Safety model

- **Approval scope.** Approval (`eng trust`) binds the exact configuration, the environment profile, and the contents of every file a task runs directly (listed as `trust_inputs`). Changing any of them requires approval again. Files those scripts call are not covered.
- **Pi needs your confirmation** for every build, cancellation, configuration write and model switch, unless a project opts out for chosen tasks with `"auto_approve"` in `.pi/engineering.json` (build, test, lint, coverage only; part of the approved configuration, so enabling it requires `eng trust`). It never runs `eng trust`, `eng env attach`, Docker lifecycle commands or SDK setup by itself.
- **Fail-closed.**
  - Missing acknowledgements, corrupt state or unconfirmed termination are never reported as success and are never retried automatically.
  - Docker cancellation is not considered proven just because the client was killed.
  - Processes that escape their process group cannot be detected.
- **Not a sandbox.** Commands run with your privileges. The mailbox is private (0700) but offers no isolation from other processes running as your user.

## Development

```bash
bash scripts/check.sh     # fmt, clippy -D warnings, all tests, runner smoke test, ShellCheck,
                          # Pi extension type-check (pinned SDK, extensions/package.json), release build
```

CI (`.github/workflows/ci.yml`) runs the same gate on Linux, plus an informational macOS build and unit-test job.

## Documentation

- [Migration from 1.3.x](MIGRATION.md)
- [Other AI agents (MCP)](docs/agents/mcp.md) and [writing an agent adapter](docs/agents/adapters.md)
- [Installation guide](docs/INSTALL.md)
- [User guide](docs/USER-GUIDE.md)
- [Detailed design](docs/DESIGN.md) (the original [v1.4 specification](docs/Engineering-Core-v1.4-Design.md) is kept for history)
- [Changelog](CHANGELOG.md)
- Earlier release notes: `docs/V1.3.*.md`, `docs/BETA*.md`, `docs/BASELINE-UPGRADE.md`
