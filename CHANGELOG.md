# Changes
## 1.6.0 — AI agents beyond Pi
Highlights: `eng mcp` (an MCP server any MCP-capable agent can use), `eng agent` (one-command installation, OpenCode first), a full set of documents (installation guide, detailed design), and an opt-in `auto_approve` for Pi.
- Pi: `"auto_approve": ["build", "test"]` in `.pi/engineering.json` skips Pi's confirmation prompt for the listed tasks. Only `build`, `test`, `lint` and `coverage` are honored (anything else, such as `clean`, still prompts). The key is part of the configuration digest, so adding or editing it makes the project untrusted until `eng trust`: enabling it is an explicit engineer decision, and an agent that edits the file cannot use it without your approval. Trust, digest and runner checks are unchanged; coverage still runs only when asked and never changes the verdict; Pi falls back to the prompt when the plan or the key cannot be read; auto-approved starts show an info notice. Checked with the real `eng`: the key is accepted by `eng validate`, editing it makes `eng plan` refuse until `eng trust`, and `plan` returns the module `cwd` and digest the extension relies on. Not exercised inside a running Pi. No change to the engine, the runner protocol or the configuration format; existing modules and environments keep working.
- Documentation: new `docs/INSTALL.md` (prerequisites, install, environment attach, per-module setup, Pi and OpenCode, verification, upgrade, uninstall, file locations, troubleshooting by message); `docs/DESIGN.md` rewritten from the source as the current detailed design (architecture, configuration and digest, trust, run states, locks and queue, mailbox protocol v2 and runner liveness, evidence, setup and profiles, MCP and adapters, output contract, failure modes, tests); `docs/USER-GUIDE.md` gains "Using an AI agent". The v1.4 specification is kept as history.
- `eng agent list|install|status|uninstall` and an adapter framework (`src/agents`): the engine and `eng mcp` are agent-neutral, an adapter is one small file that wires one agent to them (trait: `detect`, `capabilities`, `install`, `uninstall`, `verify`; an install is a list of steps that `--dry-run`, `status`, the JSON output and the exit code are all derived from). Adapters: **OpenCode** (new) and **Pi** (the existing `eng setup` files, through the same code path). OpenCode: adds `eng` under `mcp` in `opencode.jsonc`/`opencode.json` with a comment-preserving JSONC patcher (one inserted entry, every other byte kept, file mode kept, symlinked dotfiles followed, parsed before and after, unparsable files never rewritten), appends the managed instruction block (`templates/agents/mcp.AGENTS.md`) to `~/.config/opencode/AGENTS.md`, keeps `*.bak-<time>` backups, preserves a different existing `eng` entry unless `--force`, supports `--scope project`, `--read-only`, `--dry-run`, and verifies with `opencode mcp list` (polling, because the first listing after OpenCode's service starts can be empty). `uninstall` removes exactly what was added; checked against a copy of a real `opencode.jsonc` and `AGENTS.md`: install then uninstall restores both byte for byte. Docs: docs/agents/adapters.md (including how to write an adapter).
- `eng mcp`: a Model Context Protocol server over stdio, so any MCP-capable agent (OpenCode, Claude Code, Codex, ...) can use eng with the same tools as the Pi extension: `project_context`, `environment_status`, `workflow_status`, `task_list`, `task_status`, `task_log`, `task_wait`, `task_plan`, `task_start`, `task_run`, `task_cancel`, `engineering_init`. The tools run this binary with `--format json` (one place enforces trust, digests, locking and evidence); `task_start` plans first and starts with the approved digest; errors carry the stable code plus what only the engineer can do; arguments are validated, every subprocess has a deadline, results are bounded (oldest log lines trimmed first). `--read-only` offers only the 8 read-only tools; `--list-tools` prints the definitions. Protocol: newline-delimited JSON-RPC, versions 2025-06-18, 2025-03-26 and 2024-11-05, batches, empty `resources`/`prompts` lists, tool calls on their own threads (a waiting call never blocks `ping`), a 10 s grace for calls in flight when stdin closes. Verified with a real OpenCode 2.2.5 (`opencode mcp list`: connected). Documentation: docs/agents/mcp.md.
- `eng context --prompt` prints the per-project agent instructions (project facts, environment state, tasks, trust, verification and the workflow rules) from one shared implementation (`src/prompt.rs`) with a style for how an agent collects results (polling for MCP agents; the Pi extension still carries its own copy until it moves to the shared one). The MCP server sends it as its `instructions`.
- Found while testing OpenCode 2.2.5: it reads both `mcp.<name>` and the `mcp.servers.<name>` shape that `opencode mcp add` writes; `opencode mcp list` right after the background service starts can say "No MCP servers configured" for a few seconds; a server added while the service runs was picked up within seconds, a removed one stayed listed until a service restart (documented).

## 1.5.2 — a busy runner is no longer reported stale
- Fix: 1.5.1 stopped declaring a busy runner lost, but `eng env status` and the check before each dispatch still judged the runner by its heartbeat alone. During a long AOSP build (Soong's analysis phase starves the heartbeat) they reported the environment `stale`, and Pi told the engineer to run `eng env attach` in the container terminal while the build was running fine. Both now use the same rule as the lost-run detection: a quiet heartbeat makes them check the runner's lock; lock held means the runner is alive (`busy` while a job runs, otherwise `ready`), lock free means it is gone (`stale`). `eng env status --format json` adds `runner.lock` (`held`, `free` or `not checked`). The message when the runner really is gone now says so ("is gone (its heartbeat is quiet and its lock is free); reattach with `eng env attach NAME`").
- Tests: with the runner frozen for more than the quiet limit, `eng env status` reports `busy` with the lock held and `eng doctor` passes (the same test fails on 1.5.1 at the first check); a unit test covers the status decision for no runner, fresh heartbeat, quiet heartbeat with and without the lock, and a claimed job.

## 1.5.1 — a busy runner is no longer declared lost
- Fix: during a long AOSP build the runner's heartbeat file can go quiet for tens of seconds (heavy I/O) while the runner is perfectly alive. 1.5.0 gave up on heartbeat silence alone after 15 s, recorded the run `uncertain` / `runner_lost`, and blocked the environment, although the build finished successfully (seen on a real `mm` build: "build completed successfully (05:32)", exit 0, 2 minutes after eng had given up). A quiet heartbeat now only makes the host check the runner's lock (`runner.lock`, held by the runner for its whole life and not inherited by jobs): lock held means alive (the host keeps waiting and notes it in the log), lock free means the runner is gone (declared lost after 5 s of silence). If the lock cannot be checked, the old heartbeat rule applies with a longer limit (60 s, `ENG_RUNNER_LOST_SECS`). The log line now says how long the heartbeat was quiet and what the lock said.
- Late results are adopted: a run recorded `uncertain` / `runner_lost` whose job later reported `result.json` for the same run and the runner generation in the request is resolved from that report (status, exit code, reason; `late_result: true`) and its log is completed from the runner's copy. `eng status`/`wait`, `eng recover`, `eng evidence` and the next run do this by themselves. A report for another run or generation, an unreadable one, or one that is itself uncertain (for example orphaned processes) changes nothing. This also resolves the stuck runs 1.5.0 left behind.
- Tests: a runner frozen with SIGSTOP for 18 s (longer than the old limit) keeps its run `running` and the run passes (this test fails on 1.5.0 with the signature of the incident); adoption of a matching late result (passed and failed), refusal of a mismatching generation, run, orphaned or garbage report, and an unresolved run blocking until its result arrives; unit tests for the decision table and the lock probe.

## 1.5.0 — queue, test evidence, helpers and platform profiles, coverage
- Verified on a real device: the Android device-test helper ran the soa-proxy unit tests (717 tests, arm64, `10.1.0.10:5555`) through the `phoenix` runner; `eng evidence` reported build and test verified on the current code. The automated tests drive the script against a fake `adb`.
- Build queue: a background run (`eng start`, Pi `task_start`) that finds the project, build root or shared environment busy waits in FIFO order per contention domain (oldest queued run first) instead of failing. While waiting the record is `queued` with `queue.position`, `queue.ahead` and `queue.blocked_by`; `eng status` shows "QUEUED (position N, waiting for run X)". When its turn comes the run re-resolves the context and re-verifies trust and the approved digest, so a configuration, profile or script changed in the meantime fails it without running anything. `eng cancel` cancels a queued run (nothing started); `--queue-timeout N` (default 7200 s) ends the wait as failed/`queue_timeout`; `--no-queue` restores fail-fast. `eng run` stays fail-fast (also when older runs are queued) unless `--queue`. A queued run whose worker died never started anything: it does not block the environment and `eng recover` resolves it. `eng list --running` includes queued runs. Pi footer shows queued position; the prompt says busy builds queue.
- Test evidence: `"requires": {"test": ["build"]}` in `.pi/engineering.json` (validated, cycles rejected). A task with requirements counts only if each required task passed on the same code and before it (run creation order, which is execution order inside an environment); otherwise `eng evidence` reports `unmet` with the missing tasks, so a test that passed against a stale build output is not verification. The verdict is `verified` only when every configured `build`/`test` task is verified (a configured test that never ran is `not_verified`; `lint` and other tasks only matter when they fail, block or run). A run exiting with code 69 (`EX_UNAVAILABLE`, e.g. test device offline) is reported as `blocked`, not `failed`, in `eng evidence`, `eng status` and Pi. `eng init` writes the requirement for `--test-script` and CMake projects. Pi prompt: run tasks in dependency order, never treat `blocked` as a code failure; the end-of-request reminder asks for build then test.
- Helpers and platform profiles: files in `~/.config/engineering-core/helpers/` are staged by `eng env attach|register` and the new `eng env stage NAME` into the environment's `bin/` (private, 0700; reserved runner names, symlinks, >1 MiB files and unsafe names are skipped; helpers removed from the directory are removed again). `eng setup --profile NAME` installs an optional profile; the first one is `android` (`eng-device-test.sh`: adb connect for host:port serials, device wait, ABI-matched binary from `$ANDROID_PRODUCT_OUT/testcases`, push, run, the test's real exit status in-band, exit 69 when the device is unavailable, exit 2 when the binary is not built). `eng init` gains `--build-cmd` / `--test-cmd` (quote-split command lines; `helper:NAME` runs a staged helper with bash; inside an AOSP checkout commands run from `$ANDROID_BUILD_TOP` unless `--from-module`) and still writes `requires` for a test command. Staged helpers are hashed into the approval like any referenced script.
- Refactor: the Android-specific parts of `eng init` (AOSP root detection, `$ANDROID_BUILD_TOP` wrappers, root-script suggestions, Android markers) moved from `src/discovery.rs` to `src/discovery/android.rs`; no behavior change. The core discovery is platform-neutral, and another platform adds a sibling module.
- Coverage as the third standard task: `eng init --coverage-cmd "…"` / `--coverage-script FILE` write a `coverage` task and `"requires": {"coverage": ["test"]}`. Requirements now hold transitively (coverage counts only after a test that itself followed a verified build). Coverage is report-only: `eng evidence` marks it `report_only` (`[report only]` in text and Pi), and it never changes, blocks or delays the verdict, whether it passed, failed, was blocked or is running. Pi runs coverage only when asked, in order build, test, coverage, and reports it on its own line with the summary and report location. Refactor: `eng init` task planning split into `plan_build`, `plan_task` and `plan_requires` (the generic `--NAME-cmd/--NAME-script` handling now serves test and coverage; a test script also gets a "test task runs …" line).
- Small changes: `eng --help` and the setup banner take the version from the build; `eng evidence` prints state names with spaces (`not run`) instead of underscores (JSON is unchanged); the user guide moved from `docs/V1.4.0.md` to `docs/USER-GUIDE.md`.
- Upgrading from 1.4.0: see MIGRATION.md (no re-attach is needed; `eng setup --upgrade`, `/reload` in Pi).
## 1.4.0 — convention over configuration
- `eng setup [--dry-run] [--upgrade]`: installs embedded runner scripts, attach helper, Pi extension, model/routing policies and a managed global AGENTS block. Idempotent; install manifest with hashes; user-modified files and symlinks are preserved (upgrade writes `*.eng-new` proposals and backs up replaced files).
- Shared environment registry (`~/.config/engineering-core/environments/NAME.json`): `eng env attach NAME` discovers the container and bind mount, stages the runner into the mailbox, and verifies a challenge-response handshake from the initialized SDK shell before publishing the profile. `env register|list|show|status|logs|stop|remove`; external environments are never started, restarted or re-initialized by eng.
- Projects reference an environment with `"environment": "NAME"`; the module path is mapped below the runtime root, so several modules share one SDK initialization. All modules of an environment serialize on its resource ID. Approval digest covers the configuration and the profile bytes; container identity is verified before dispatch.
- `eng init`: read-only discovery (Cargo, CMake, Gradle, Maven, AOSP markers, candidate scripts), auto-selects the single matching environment, writes a minimal `.pi/engineering.json` after confirmation, never overwrites, adds the project AGENTS block.
- `eng init` in AOSP checkouts also offers root-level scripts whose name matches the module (e.g. `soa-proxy` ~ `soa_proxy_unit_test.sh`); `--build-script` falls back to the AOSP root, and such scripts run from `$ANDROID_BUILD_TOP`.
- `eng config show|explain` with per-field provenance (file and line, environment profile, default, derived).
- Run selectors `latest` and unique 8+ hex prefixes, scoped to the current project; `list` is project-scoped by default (`--all`, `--running`, `--failed`, `--passed`). Nanosecond creation ordering fixes same-second `latest` ambiguity.
- Projects outside Git are supported (bounded by HOME).
- `eng agents status|diff|install|upgrade` manages versioned AGENTS blocks without touching unrelated text.
- Release hardening: `cargo fmt` and `clippy -D warnings` clean; ShellCheck clean (`scripts/*.sh`, smoke test); the Pi extension type-checks against a pinned SDK (`extensions/package.json`: pi-coding-agent 1.8.0, typebox 1.3.27, TypeScript 5.9.3); `scripts/check.sh` runs the full local gate; CI runs the same gate on Linux plus an informational macOS build.
- Versioned JSON: `--format json` returns `{"schema_version":1,"ok","data","diagnostics":[{"code","message"}]}` for every command, with stable error codes; run records carry the log tail as `data.log_tail`; `wait` reports `pending` on its own deadline. Output without `--format json` is unchanged. The Pi extension accepts both shapes.
- Runner loss: if the runner's heartbeat stops for 15 s during a run, the host stops waiting. An unclaimed request is withdrawn atomically (nothing ran: `failed`, `runner_lost`); a claimed one becomes `uncertain` (`runner_lost`) and blocks the environment. The runner skips a request withdrawn while it was claiming it instead of exiting.
- Failure-injection tests: worker killed mid-run (abandoned, blocks, recovery refused), runner killed during a job (uncertain within seconds, blocks), runner lost before start (nothing executed; re-attach recovers).
- README rewritten as one current guide; MIGRATION.md covers 1.3.x to 1.4.0 and rollback.
- Verification evidence: each run records a `source_fingerprint` of the module when it starts (Git HEAD, tracked diff and untracked non-ignored files; build root and `.pi/` excluded). `eng evidence [--format json]` reports per configured task whether a result covers the current code (verified / failed / running / blocked / stale / not run; the newest run on identical code counts, e.g. after reverting) and an overall verdict.
- Pi: `workflow_status` tool; the per-turn `engineering_core` section states the verification of the current code; final reports list verification per task. End-of-request check (`agent_before_settle`): if the code changed during the request and no configured build covers it (and no build is pending), Pi is asked once per code state, at most twice per request, to start the build or report the change as not verified.
- Fix: only files a command executes (the program, an interpreter's script operand, `*.sh`/`*.py`/... names) are trust inputs, and never files below the build root; build outputs named in commands (e.g. `build/a.o`) previously became inputs once they existed and invalidated approval after the first build.
- Approval covers referenced scripts: files a task command refers to directly (`./x.sh`, `bash x.sh`, paths inside `bash -c` strings, resolved in the module, AOSP root and environment root) are hashed into the digest, so editing a build script requires `eng trust` again. `eng preview`/`eng context` list them as `trust_inputs`. Files those scripts call are not covered. Configurations that reference no files keep their digest; others must be trusted once after upgrading.
- `eng migrate [--environment NAME] [--dry-run] [--yes] [--accept-workdir-change]`: converts a v1.3 `runtime`/`execution` (tmux, runner, persistent Docker) configuration to `"environment": NAME`, keeping tasks, timeout and other fields; shows a diff, refuses a silent working-directory change, backs up the old file, and requires a new `eng trust`.
- `eng history clean [--keep N] [--all] [--dry-run] [--yes]`: removes finished runs beyond the newest N per project (default 20), plus their mailbox job folders; never active, abandoned or uncertain runs; re-checks each run under a maintenance lock.
- Mailbox protocol v2: argv passed as NUL-separated files (never eval'ed), versioned request, atomic claim by rename, `result.json` with `termination` (exited/timeout/cancelled/orphaned/rejected) separate from the real `exit_code`; a program exiting 124/125/130 is now reported as failed with that code instead of timeout/uncertain/cancelled. The runner publishes `protocol` and a per-start `generation`; requests for another generation are rejected unexecuted, and dispatch refuses a runner restarted outside `eng env attach`. Hosts negotiate: mailboxes without a `protocol` file keep the v1 `command.sh` format (legacy tmux runners).
- Run records gain `termination_reason`; `exit_code` holds only a program's own status (null for timeout/cancel/unconfirmed). CLI exit codes are unchanged.
- Mailbox preflight failures (runner stopped, stale heartbeat, generation mismatch) are recorded as failed instead of uncertain, so they no longer block the environment until `eng recover`.
- `eng log ID --follow [--tail N]` streams a run's log until it ends and exits with its status; `eng start TASK --follow` starts and follows. Ctrl-C stops only the viewer.
- `eng-attach.sh` restarts the runner from the current shell (refuses while a task is running) and reports the runner's own generation.
- Pi extension: `task_start` no longer requires `task_wait`. The extension watches background runs (footer progress, picks up runs already running at session start) and posts the result with the log tail into the conversation when they finish; prompt guidance tells the model to end its turn after starting a build. `task_wait` is for explicit waits only (default 60 s); `engineering_task` is documented as blocking.
- Pi extension: injects an `engineering_core` system-prompt section each turn (project, environment readiness, tasks, trust state, workflow policy); new `engineering_init` and `task_list` tools; selectors in task tools; cancel binds approval to the resolved full ID; default policy paths from `eng setup`; current `@earendil-works/pi-coding-agent` and `typebox` imports.
## 1.3.1 prototype
- Failed runs return the log tail; new `log` command and `task_log` tool.
- Approval dialog shows the exact expanded commands (new `plan` command; untrusted or missing tasks fail before prompting).
- Explicit run status instead of exit-code mapping (a command exiting 124/130 is no longer reported as timeout/cancelled on host).
- Docker commands run under in-container `timeout -k`; host wait has a grace period.
- Run state records pid and times; dead controllers report `abandoned`.
- Unit tests for status mapping, timeout, docker wrapping, tail and abandoned state.
## 1.3.0 prototype
- Git-aware context resolver with nested module configuration.
- Explicit configuration hash trust.
- Foreground host/Docker task execution with per-run logs and status.
- Pi adapter with context and approved build/test/lint tools.
- Initial integration test for context, trust, execution and trust invalidation.

## 1.3.3
- Record child pid/identity; abandoned runs report `orphan_running`, block new runs, and `cancel` reaps them with identity verification.
- Docker cancel holds the lock in `cancelling` until the remote deadline plus grace.
- `wait` and `status` accept `--tail`; `wait` accepts `--timeout` (exit 3 while running); `task_wait` defaults to 120 s.
- `start` reports an immediate failure (busy, digest change) and exits 2.
- `list` is sorted and limited; old finished runs are pruned (newest 50 kept).
- One `runs_dir`, module docstrings and imports cleaned up; task names validated in the Pi tools; approval helper shared; `task_cancel` shows the task.
- Six new tests (busy via start, worker digest, wait/tail/timeout, orphan, Docker cancel lock, list/prune).

## 1.3.2
- Split context, controller, registry and lock modules.
- Add detached start, wait, list and cooperative cancellation.
- Bind approval to configuration digest and recheck in worker.
- Add local module/build-root locks and process identity checks.
- Include Docker SDK setup in command timeout.
- Add three regression tests. Remote cancellation and crash recovery remain deferred.

## 1.3.4-preview
- Add Rust context, runtime planning and compatibility CLI. Task execution remains Python. See MIGRATION.md.

## 1.3.4-alpha.2
- Typed Rust configuration and task validation.
- Native compatible trust records with atomic replacement.
- Native JSON planning and digest forwarding to legacy execution.
- Added configuration unit tests; not executed in packaging environment.

## 1.3.4-alpha.3
- Native task dispatch, file registry, advisory resource locks, background worker, log/status/wait/cancel.
- Pi adapter calls eng directly and parses JSON plan.
- Legacy Python moved to legacy/ for reference; native history is isolated.
- Fail closed on uncertain cancellation and abandoned work; recovery remains manual.
- Uncompiled migration preview; no claim of test success.

## 1.3.4-beta.1
- Cooperative SIGINT/SIGTERM/SIGHUP cancellation during native execution.
- Persist execution failures; retain uncertain state when child termination is unverified.
- Reserve direct child PID during cancellation escalation; never signal a group after reaping its leader.
- Validate worker registration and classify missing process identity as abandoned.
- Add regression scenarios for cancellation and execution failure.
- Rust compilation and real runtime integration remain unverified.

## 1.3.4-beta.2

- Add cooperative container-side cancellation wrapper and acknowledgement.
- Pin container identity and persist remote command metadata.
- Preserve uncertain state when acknowledgement is missing.

## 1.3.5 development candidate
- Add conservative recovery command and advisory policy router.
- Add Pi recommendation tool, Linux/macOS CI and routing test.
- Remove bundled legacy Python. Compilation and integration remain unverified.

## 1.3.5.1 candidate

External ordered routing rules, capability matching, inventory filtering, bounded caller-driven escalation and optional approved Pi model switch. See docs/V1.3.5.1.md.

## 1.3.6 candidate

Managed Tmux mailbox runner, nested task argv validation, validate/doctor, global and project AGENTS.md templates and non-overwriting installer. See docs/V1.3.6.md for limitations.

## 1.3.6.1 candidate
- Source-position configuration diagnostics and managed background runner. See docs/V1.3.6.1.md.

## 1.3.7 persistent environments
See docs/V1.3.7.md. Prefer direct Docker for cheap setup; use persistent Docker for expensive setup. Tmux is optional. Check readiness before tasks, restart after setup changes, and avoid overlapping manual builds. Never trust or start an environment without user approval.
