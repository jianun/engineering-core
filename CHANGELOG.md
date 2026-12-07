# Changes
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
