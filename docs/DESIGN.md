# Engineering Core — detailed design

Describes `eng` as of 1.5.2 plus the agent layer (`eng mcp`, `eng agent`) introduced for 1.6. It is written from the source and replaces the v1.3 stub that used to live here. The original v1.4 specification, with its requirements and decision history, is kept as [Engineering-Core-v1.4-Design.md](Engineering-Core-v1.4-Design.md); where this document and that one differ, this one describes the current code. Installation: [INSTALL.md](INSTALL.md). Daily use: [USER-GUIDE.md](USER-GUIDE.md).

## 1. Purpose and principles

Engineering Core is a control plane between an engineer (or an AI agent acting for one) and a slow, stateful build environment such as AOSP inside a Docker container whose shell was initialized by hand. It makes builds and tests **approved, serialized, recorded and attributable to a code state**, and it answers one question reliably: *is the current code verified?*

Principles that shape every module:

1. **Fail closed.** Anything unproven is reported as uncertain, never as success, and is never retried automatically. Recovery is a human decision.
2. **Evidence, not narration.** A result counts only for the exact code it ran on. "The script ran" is not "the tests passed".
3. **Approval is bound to content.** Trust covers a digest of the configuration, the environment profile and the scripts a task runs.
4. **The user owns the environment.** `eng` never starts Docker, runs `lunch`, or builds the SDK shell. It attaches to what the user prepared.
5. **Neutral core, thin edges.** The core knows nothing about adb, `mm`, Pi or OpenCode. Platform knowledge lives in profiles and `discovery/android.rs`; agent knowledge in adapters.
6. **Not a sandbox.** Commands run with the user's privileges. The goal is correctness and accountability, not isolation from a hostile same-user process.

## 2. Architecture

```text
 engineer ──────────── eng CLI (clap-less dispatcher, src/main.rs)
 AI agent ── Pi extension (TypeScript)   ──┐
          ── MCP client ── eng mcp (stdio) ┤  the same engine, by process call or in-process
                                           ▼
   config/context ─ trust ─ task engine ─ evidence
        │                    │  (queue, locks, run records, reconcile)
   discovery/init            ▼
   registry (environments)  transports:  host process | docker exec | file mailbox → runner in the SDK shell
   bootstrap/agents (installs)
```

| Layer | Modules | Role |
|---|---|---|
| Engine | `config`, `context`, `inputs`, `trust`, `task`, `evidence`, `runtime`, `docker_task`, `tmux_task`, `registry` | resolve, approve, execute, record, judge |
| Setup | `bootstrap`, `discovery`, `migrate`, `diagnostic` | install, `eng init`, configuration validation |
| Tool server | `mcp`, `prompt` | the engine's operations over MCP; shared per-project agent instructions |
| Adapters | `agents` (`pi`, `opencode`, `jsonc`) | wire one agent to the above |
| Edges | `extensions/engineering-core.ts`, `scripts/*.sh`, `profiles/*` | Pi integration; runner inside the SDK shell; platform helpers |

Persistent state is files only: no daemon, no database. Concurrency control is `flock`.

## 3. Configuration and resolution

**Module configuration** `.pi/engineering.json` (parsed by `config.rs`, validated with line/column diagnostics by `diagnostic.rs` before deserialization):

| Field | Meaning |
|---|---|
| `environment` | name of a registered environment; excludes `runtime` and `execution` |
| `tasks` | map name → list of commands; a command is an argument list or a text split like a shell (quotes only) |
| `requires` | map task → tasks that must be verified on the same code first; cycles are rejected |
| `timeout_seconds` | budget for the whole task (default 900) |
| `auto_approve` | Pi only: tasks whose start skips Pi's confirmation prompt (`build`, `test`, `lint`, `coverage`); read by the extension, not by the engine |
| `workspace`, `build_root` | module-relative roots (defaults `.` and `build`) |
| `runtime` / `execution` | v1.3.7 inline runtime (host, docker, tmux, runner), accepted for compatibility |

**Resolution** (`context::load`): find the nearest `.pi/engineering.json`, bounded by the Git root (outside Git, by `$HOME`); canonicalize workspace and build root including future directories; if an `environment` is named, load its profile, derive the runtime (`Runner{shared_dir, workdir}` for persistent, `Docker{container, workdir}` otherwise) and map the module path to a runtime working directory; collect **trust inputs**. The result is one `Context` with a `digest`.

**Digest** = SHA-256 over: the raw configuration bytes, then (with an environment) a separator and the raw profile bytes, then the contents of every **trust input**: files that task commands name directly, looked up in the module, the AOSP root and the environment's host root (`inputs.rs`). Scripts those files call are not covered.

**Environment profile** (`registry.rs`, `~/.config/engineering-core/environments/NAME.json`, schema_version 1): `id`, `location` (host|docker), `execution` (direct|persistent), `ownership` (external|managed), `host_root`, `runtime_root`, `shared_dir`, `runtime_shared_dir`, `container`, `container_id`, `setup`, `resource_id`. The module path relative to `host_root` becomes the path relative to `runtime_root`. Modules of one environment share its `resource_id`, which is the unit of serialization.

## 4. Trust and approval

`eng trust` writes the current digest to `~/.config/engineering-core/trust/<sha256 of config path>` (directory 0700, file 0600, written by temp file, `fsync`, rename, directory `fsync`; a symlinked trust directory is refused). `trust::check` compares the stored digest with the freshly computed one.

When approval is checked:

- at dispatch (`eng run|start`),
- again when a queued run finally gets its turn: everything is re-resolved from disk and compared with the digest the run was created with, so a configuration, profile or script changed while it waited fails the run without executing anything,
- by agents through the same CLI: MCP clients and Pi both call into the engine, so approval cannot be skipped by choosing another front end.

What approval does not do: prove the scripts are safe, cover files they call, or isolate them. It proves *the thing you reviewed is the thing that runs*.

Human gates by front end: Pi confirms every build, cancellation, configuration write and model switch in its own dialog, except tasks a project lists in `auto_approve` (only `build`, `test`, `lint`, `coverage` are honored; the key lives in `.pi/engineering.json`, so it is part of the digest: adding or editing it makes the project untrusted until the engineer runs `eng trust`, and the extension falls back to the prompt when the plan or the key cannot be read; this removes only Pi's dialog, not the trust, digest or runner checks); MCP agents rely on the client's permission prompts plus `eng trust`. Neither ever runs `eng trust`, `eng env attach` or Docker lifecycle commands.

## 5. The run engine (`task.rs`)

### 5.1 Records

A run lives in `~/.local/state/engineering-core/native-runs/<id>/` (`state.json`, `output.log`, a `cancel` marker). `state.json` is written atomically (temp + rename) and carries: `id`, `task`, `project`, `build`, `status`, `channel` (canonical mailbox), `environment`, `resource_id`, `digest`, `created`/`created_ns`, `pid` + process `identity` (start time, so PID reuse is detected), `queue`, `waiting`, `source_fingerprint`, `child`, `exit_code`, `termination_reason`, `error`, and later `late_result`.

IDs are 32 hex characters; commands accept a full ID, a unique lowercase prefix of at least 8 characters, or `latest`, always scoped to the current project (`E_UNKNOWN_ID`, `E_AMBIGUOUS_ID`).

### 5.2 States

```text
        eng start
           │
        queued ──cancel──▶ cancelled (nothing ran)
           │  ─ queue_timeout ─▶ failed (nothing ran)
           ▼ locks acquired + approval re-verified
        running ──▶ passed | failed | timeout | cancelled
           │  └──▶ cancelling ─▶ cancelled | timeout | uncertain
           └──────▶ uncertain (termination unproven) | abandoned (controller died)
```

`status` is one of `queued`, `running`, `cancelling`, `passed`, `failed`, `timeout`, `cancelled`, `uncertain`, `abandoned`. `passed` is the only success. `abandoned` is *derived*: an active record whose recorded PID no longer has the recorded identity is reported abandoned when read.

`termination_reason`: `exited`, `timeout`, `cancelled`, `orphaned` (processes outlived the command), `rejected` (runner refused the request), `runner_lost`, `queue_timeout`, `unconfirmed` (result unreadable or not matching). `exit_code` is only ever the program's own status; controller outcomes (124, 130, 2) never appear there.

**Unresolved runs block.** An `uncertain` or `abandoned` run (except a queued one that never started) blocks every new run in the same project, build root, channel or resource until a person inspects it (`E_UNRESOLVED_RUN`). `eng recover ID` resolves only what it can prove.

### 5.3 Locks and queue

Four lock keys are taken in sorted order, each an `flock(LOCK_EX|LOCK_NB)` on a file named by the SHA-256 of the key under `…/state/locks/`: module path, build root, canonical mailbox, and `environment-resource:<id>`. Taking all of them means a module, its build tree and its whole environment are each one contention domain. `flock` is released by the kernel when the holder dies, so there are no stale lock files to clean up.

`acquire` loops: adopt late results of `runner_lost` runs, check for unresolved work, compute the runs **ahead** (queued, conflicting, created earlier by `(created_ns, id)`), and only if none are ahead try the locks. Without `--queue` a busy environment fails at once (`E_BUSY`). With a queue the run waits (FIFO), shows `queue.position` and `blocked_by`, honors cancel, and gives up after `--queue-timeout` (default 7200 s). Background runs (`eng start`, MCP `task_start`) queue by default; foreground `eng run` is fail-fast unless `--queue`.

### 5.4 Execution transports

| Transport | When | Mechanism |
|---|---|---|
| Host | no environment | process group per command, `process_group(0)`, SIGTERM then SIGKILL on cancel/timeout; `uncertain` if the group is still alive after exit |
| Docker exec | `execution: direct` | `docker exec` via a remote wrapper; cancellation is proven only when the container confirms |
| Mailbox | `persistent` environment (the AOSP case) | file protocol below; the runner is a long-lived process inside the user's initialized shell |

### 5.5 Mailbox protocol (v2)

The mailbox (`<host root>/.eng-mailbox/NAME`, 0700) is the only channel. The host never types into a terminal.

Runner-published files: `ready` (runner PID), `protocol` (2), `generation` (random per runner start), `heartbeat` (touched at least every 0.2 s), `runner.lock` (held for the runner's whole life; jobs do not inherit it), `runner.log`.

Request for run `ID` (directory `<mailbox>/ID/`): `argv.N` (NUL-separated arguments, never `eval`ed), `manifest.json` (audit copy: run id, generation, digest, cwd, commands, timeout, resource id), then `request` (written last, by rename). Runner output: `build.log` (streamed to the host log in 1 MiB chunks), `result.json` with `run_id`, `generation`, `termination` (exited|timeout|cancelled|rejected|orphaned), `exit_code`, `message`. The host creates `cancel` to ask for cancellation, also when its own deadline passes (reported `timeout`, not `cancelled`, unless the user asked).

The host accepts a result only when `run_id` and `generation` match; otherwise the run is `uncertain/unconfirmed`. Protocol v1 (legacy runners: a `command.sh`, a bare numeric result with overloaded 124/125/130) is still parsed, with ambiguous codes mapped conservatively.

**Is the runner alive?** (`tmux_task::judge`) A heartbeat newer than 5 s means alive. Otherwise the lock decides: held → alive (a heavy build can starve the heartbeat for tens of seconds), free → lost. If the lock cannot be checked, silence up to `ENG_RUNNER_LOST_SECS` (default 60) is "unsure", beyond it lost. A lost runner during a job makes the run `uncertain/runner_lost`; the environment stays blocked, but if the runner is in fact alive, or a result for exactly that run and generation appears later, `reconcile` adopts it (`late_result: true`, log completed from the runner's copy) the next time `status`, `recover`, `evidence` or a new run looks. `eng env status` and the pre-dispatch check use the same rule, so a busy runner is never reported `stale`.

**Attach** (`eng env attach`): the host writes a random challenge and a pending record to the mailbox and prints one command; `eng-attach.sh`, run in the SDK shell, stops any previous runner (refusing while a task runs), starts a new detached one that inherits the shell's exported variables, and answers `challenge pid generation`. The host completes the attach only if the challenge matches, the runner is `ready` or `busy`, and the container identity holds; it then records the generation. Dispatch re-checks the container ID and the generation, so a replaced container or a runner restarted outside `eng` requires re-attaching.

## 6. Evidence (`evidence.rs`)

**Fingerprint.** When a run starts it records a hash of the module's source state: HEAD, `git diff HEAD --binary` over the module excluding `.pi/` and the build root, and for untracked non-ignored files their path and content hash (size and mtime above 1 MiB). Any edit changes it. Outside Git there is none (`unknown`).

**Per-task state** for the newest relevant run: `not_run`; `running` / `running_stale`; `stale` (finished on other code); `verified` (passed on the current code); `failed` (failed, timeout, cancelled); `blocked` (exit 69, or other states); `unmet` (verified/failed but a `requires` task was not verified on the same fingerprint, earlier, recursively).

**Exit code 69** (`EX_UNAVAILABLE`) means a prerequisite (the test device) is unavailable. The run is recorded `failed` with exit 69, evidence calls it `blocked`, and agents are told to ask for the prerequisite instead of editing code.

**Verdict**, worst first: `unknown` (no Git) → `blocked` → `failed` → `running` → `verified` (every configured `build` and `test` verified) → otherwise `not_verified`. `coverage` is report-only: shown, never part of the verdict. Other tasks (lint) matter only if they fail or block.

## 7. Setup, discovery and profiles

- `eng setup` (`bootstrap.rs`) installs runner scripts, policies, the Pi extension and the global AGENTS block, with an install manifest. Rules: never overwrite a modified file or symlink; `--upgrade` backs up and writes `*.eng-new` proposals. `--profile NAME` installs a platform profile's helpers.
- **Managed blocks** (`<!-- engineering-core:begin vX --> … end`) are the one mechanism for editing instruction files: text outside is preserved byte for byte, a backup precedes every change, a locally edited block is never overwritten (`proposal`). The same functions (`block_plan/apply/remove/present`) serve Pi and OpenCode.
- `eng init` (`discovery`) detects the build system (AOSP root, CMake, scripts), picks the environment when unambiguous, writes the configuration, adds `requires` for test and coverage, and the project AGENTS block. `discovery/android.rs` holds the only Android-specific code.
- **Helpers and profiles:** helper scripts in `~/.config/engineering-core/helpers/` are staged into an environment's mailbox (`bin/`) by attach/register/stage. Staged helpers a task runs are hashed into the approval. Runner script names, symlinks, files over 1 MiB and unsafe names are never staged. `profiles/android/helpers/eng-device-test.sh` runs a native test on an adb device, returns the test's real status and exits 69 when the device does not answer.

## 8. Agent layer

**`eng mcp`** (`mcp/`, hand-written MCP over stdio JSON-RPC, newline-delimited): 12 tools (`project_context`, `environment_status`, `workflow_status`, `task_list`, `task_status`, `task_log`, `task_wait`, `task_plan`, `task_start`, `task_run`, `task_cancel`, `engineering_init`); `--read-only` offers the 8 that cannot start or change anything. Tools call the same engine functions as the CLI, so errors carry the same codes plus `E_INVALID_ARGUMENT` and `E_TIMEOUT`. `task_wait` blocks at most 55 s so clients with short tool timeouts can poll. The server sends `prompt::project_prompt` (the same text as `eng context --prompt`) as its MCP `instructions`: project facts, environment readiness, tasks, trust state and the workflow policy.

**Workflow policy** (agent-neutral text, `prompt.rs`): classify the request, plan, edit within scope, verify with the configured tasks, at most three repair attempts, report passed / failed / blocked / not run; never run configured commands directly; never run trust/attach/Docker lifecycle; edits after a build invalidate it. It is guidance; the engine enforces trust, locks and evidence independently.

**Adapters** (`agents/`): the `Agent` trait (`detect`, `capabilities`, `install`, `uninstall`, `verify`); an install is a list of `Step`s from which `--dry-run`, `status`, JSON output and the exit code are all derived. OpenCode: comment-preserving JSONC insertion of `mcp.eng` (`jsonc.rs`: edits one member, validates before and after, preserves mode and symlinks), managed AGENTS block, backups, verification through `opencode mcp list` with polling. Pi: the existing `eng setup` code path. See [agents/adapters.md](agents/adapters.md).

**Pi extension** (`extensions/engineering-core.ts`): richer than MCP: per-turn system prompt section, approval dialogs, results pushed into the conversation, and a final-report reminder. It type-checks against the pinned Pi SDK in the gate.

## 9. CLI surface and output contract

`eng help` lists commands: `setup`, `env attach|register|stage|list|status|show|logs|stop|remove`, `init`, `preview`, `trust`, `run|start`, `status|wait|log|cancel|recover`, `list`, `evidence`, `context`, `config show|explain`, `validate`, `doctor`, `migrate`, `history clean`, `agents` (AGENTS.md blocks), `agent` (agent adapters), `mcp`, `route`, `route-advanced`. `--project PATH` selects the module. `--format json` prints one envelope `{"schema_version":1,"ok":true,"data":…,"diagnostics":[]}`; on failure `data` is null and `diagnostics` holds `{"code","message"}` entries with the codes of section 11 (`util::wrap`, `util::error_code`). Without `--format json`, JSON-producing commands print the bare value. Exit codes of a run: 0 passed; the program's own status (1–255) when it failed; 124 timeout; 130 cancelled; 2 for uncertain or abandoned. `eng env status` and `eng agent status` exit 1 when the environment is not usable or the agent is not up to date; `eng evidence` always exits 0, so read the verdict from its output (JSON: `data.verdict`).

## 10. Data and security

| Item | Location | Protection |
|---|---|---|
| Trust records | `~/.config/engineering-core/trust/` | 0700 dir, 0600 files, atomic writes |
| Environment profiles | `~/.config/engineering-core/environments/` | digest-bound to modules using them |
| Run records and logs | `~/.local/state/engineering-core/native-runs/` | 0600; cleaned by `eng history clean` |
| Mailbox | `<host root>/.eng-mailbox/NAME` | 0700; contains runner scripts, helpers, requests; git-ignored |
| Agent configs | `~/.config/opencode/`, `~/.pi/agent/` | backups before every edit; edits only by managed block or one JSONC member |

Threat model: protects against accidents and against unreviewed changes (a script edited after approval, a replaced container, a restarted runner, a stale result). It does not defend against a malicious process running as the same user, which can read the mailbox and the trust store. Processes that escape their process group cannot be detected. Network access: none by `eng` itself; agents have their own.

## 11. Error codes

`E_UNTRUSTED` configuration not approved · `E_BUSY` environment busy (fail-fast) · `E_UNKNOWN_ID`, `E_AMBIGUOUS_ID` run selector · `E_UNRESOLVED_RUN` an uncertain/abandoned run blocks reuse · `E_ENV_UNAVAILABLE` runner/container not ready · `E_NO_CONFIG`, `E_NO_TASK`, `E_CONFIG` configuration problems · `E_FAILED` the task failed · MCP only: `E_INVALID_ARGUMENT`, `E_TIMEOUT`. Troubleshooting by message: [INSTALL.md](INSTALL.md) section 11.

## 12. Failure modes

| Failure | Behaviour |
|---|---|
| Runner dies mid-job | `uncertain/runner_lost`; environment blocked; late result adopted automatically if it appears |
| Heavy build starves the heartbeat | not a failure: the runner lock keeps it `busy` |
| Controller (`eng`) killed mid-run | record reads `abandoned`; blocks until inspected |
| Config/script/profile edited while queued | the run fails at its turn without executing |
| Container replaced / runner restarted outside `eng` | dispatch refused until `eng env attach` |
| Result for another run or generation | `uncertain/unconfirmed` |
| Test device offline | exit 69 → `blocked`, not a code failure |
| Corrupt state, unreadable result | uncertain, never success |
| Concurrent `eng` processes | `flock` serializes; the loser queues or gets `E_BUSY` |

## 13. Testing

`bash scripts/check.sh` is the gate (also CI on Linux): `cargo fmt --check`, `clippy -D warnings`, all tests, the runner smoke test (11 checks against the real runner scripts), ShellCheck, the Pi extension type-check (pinned SDK), and a release build. About 100 tests: unit tests (JSONC patcher, judge, protocol parsing, evidence), and integration suites that drive the real binary in temporary homes (native CLI, shared runner end to end, failure injection, queue, evidence and requires, coverage, Android profile against a fake `adb`, JSON envelopes, MCP server with a mock client, agent installer with a fake `opencode`). Test data comes from real logs where possible. Not covered by automation: a real Docker + Tmux attach and a real device; those were exercised by hand on the soa-proxy module (717 tests on a device).

## 14. Extension points and known limits

Extension points: a new agent (one adapter file), a new platform (a profile of helpers plus optional discovery), a new transport (`tmux_task`-like module behind `execute`).

Known limits and planned work are in [ROADMAP.md](ROADMAP.md): failure summaries from real logs, coverage discovery, model routing from live inventory, an OpenCode plugin and hooks, a three-way AGENTS merge, a recovery journal and guided `eng recover`.
