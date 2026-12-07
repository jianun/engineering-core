# Engineering Core v1.4.0 — Software Design Specification

**Status:** Proposed complete-release design; candidate implementation reviewed  
**Revision:** 1.0 | 2026-12-07  
**Audience:** Maintainers, software engineers, AI coding agents and reviewers  
**Baseline:** `engineering-core-v1.4.0-candidate.zip`  
**Primary objective:** Convention over configuration, with explicit authorization and verifiable execution.

## 1. Executive summary

Engineering Core is a local engineering control plane for AI-assisted software development. Pi interprets requirements and edits code; Engineering Core resolves project context, controls execution, records evidence and enforces execution boundaries. Version 1.4 must reduce the number of user-maintained configuration files without sacrificing reproducibility or safety. The principal use case is an Android Automotive C++ module built inside an existing Docker container whose SDK environment was initialized interactively in Tmux.

The target experience is `eng setup` once, environment attachment after SDK initialization, `eng init` once per module, and `pi` for daily work. Discovery must be read-only until the user confirms changes. No automatic Docker restart, SDK initialization, trust grant, model switch, commit or push is implied by discovery.

This specification describes the intended completed release, not a claim that every feature exists in the candidate. Normative requirements use MUST, SHOULD and MAY. Examples of new interfaces are proposed unless explicitly identified as candidate behavior.

## 2. Scope and baseline assessment

| Capability | Candidate source evidence | Complete-release requirement |
|---|---|---|
| Bootstrap | `src/bootstrap.rs`: embedded assets, create-new installation | Versioned, idempotent setup and upgrade |
| Project discovery | Cargo and CMake files; explicit build script | Git/AOSP/module discovery, presets, safe suggestions |
| Environment registry | Explicit host root, runtime root and mailbox | Verified Docker discovery, attach, lifecycle and identity |
| Resolution | Named profile expands to runner runtime | Typed defaults, provenance, validation and compatibility |
| Task execution | `task.rs`, `runtime.rs`, `tmux_task.rs`, `docker_task.rs` | Preserve engine; strengthen shared resource and recovery semantics |
| Pi integration | `before_agent_start` injects workflow guidance; ten tools | Structured context, workflow tracking, enforcement where possible |
| Routing | Default policy paths; reviewed policy and inventory | Capability-aware mapping, explicit approval |
| AGENTS | Embedded templates; existing files preserved | Versioned managed blocks and safe merge |
| CLI | Existing task JSON and full IDs | Human tables, versioned JSON, latest/prefix, live logs |

Candidate defaults are workspace `.` and build root `build`, with a 900-second timeout. The candidate requires Git for context lookup and finds the nearest `.pi/engineering.json` inside the Git root. Its named environment cannot coexist with explicit runtime or execution fields. It already locks canonical module, build and mailbox paths; this is not yet a complete environment-wide resource identity scheme. The mailbox currently transports shell scripts and integer result files. The candidate trust digest covers raw and resolved configuration, not arbitrary script contents. These distinctions must remain visible during implementation.

### 2.1 Non-goals

Do not replace Pi, Docker, Tmux, Git, CMake, Android build tools or the compiler. Do not implement a new general-purpose shell, remote multi-tenant execution service, or autonomous deployment system. Do not assume a successful compilation proves correctness or that a configuration digest is a sandbox. Windows support is out of scope for this release; Linux is the primary runtime and macOS host support requires explicit compatibility tests.

## 3. Requirements and acceptance criteria

| ID | Requirement | Acceptance criterion |
|---|---|---|
| R01 | Minimal installation | Fresh setup installs all required assets without environment exports or source checkout dependency |
| R02 | Non-destructive upgrade | Repeated setup preserves user edits; preview and backup precede replacement |
| R03 | Project discovery | Correct roots and candidate tasks shown; ambiguity prompts rather than guesses |
| R04 | Shared environment | Two modules resolve the same registered SDK and do not initialize it twice |
| R05 | External attach | Already initialized shell launches runner and returns; no lunch rerun |
| R06 | Explainable configuration | Every effective field has a source and validation error points to original source |
| R07 | Reliable execution | Real exit status, durable logs, bounded wait and safe cancellation |
| R08 | Concurrency | Conflicting modules cannot execute simultaneously against the same resource |
| R09 | Pi automation | Natural-language implementation request triggers context and verification workflow |
| R10 | Safety | Changed execution plan invalidates approval; external lifecycle changes require consent |
| R11 | CLI usability | Scoped history, latest, unique prefix, JSON and live log support |
| R12 | Compatibility | Existing supported v1.3.7 configurations execute without forced migration |
| R13 | Release evidence | All required unit, integration, failure-injection and real Pi/Docker tests pass |

## 4. Architecture

```mermaid
flowchart TD
    U[Engineer] --> P[Pi Coding Agent]
    U --> C[eng CLI]
    P --> E[Pi Extension]
    E --> C
    C --> D[Discovery and Configuration Resolver]
    D --> G[Environment Registry]
    D --> T[Trust and Policy]
    C --> W[Workflow Evidence Controller]
    C --> J[Task Controller]
    J --> L[Resource Locks and Run Store]
    J --> H[Host Runtime]
    J --> X[Direct Docker Runtime]
    J --> M[Mailbox Transport]
    M --> B[Persistent Runner in SDK Shell]
    J --> O[Logs and Results]
    E --> R[Model Router]
```

Rust owns authoritative configuration, validation, authorization checks, task lifecycle and state persistence. TypeScript owns Pi event integration, UI approval, model inventory and conversational guidance. Bash is limited to runner startup and process supervision in the initialized SDK environment. The same Rust CLI is used by humans and Pi; TypeScript must not implement a parallel task engine.

### 4.1 Proposed module boundaries

| Module | Responsibility | Baseline mapping |
|---|---|---|
| bootstrap | Install manifest, assets, upgrade transactions | bootstrap.rs |
| discovery | Read-only root, build-system and mount discovery | context.rs, bootstrap.rs |
| resolver | Typed effective configuration and provenance | config.rs, bootstrap.rs |
| registry | Profile persistence and identity | bootstrap.rs, environment.rs |
| environment | Lifecycle and attach handshake | environment.rs |
| task | Run state machine, supervision and cancellation | task.rs |
| runtime | Backend-neutral command plans | runtime.rs, docker_task.rs, tmux_task.rs |
| locks | Canonical resource identity and locking | task.rs |
| run_store | Atomic state, query and retention | task.rs |
| diagnostics | Stable structured errors | diagnostic.rs |
| trust | Approval digest and local trust | trust.rs |
| agents | Managed blocks, diff and merge | new |
| workflow | Session evidence and completion checks | new |
| routing | Capability-aware model recommendations | model.rs, advanced_model.rs |

These are logical boundaries; refactoring into separate files is optional if tests preserve behavior.

## 5. Installation and upgrade

`eng setup [--dry-run]` resolves the user home and configuration directories, checks dependencies, previews changes and installs embedded versioned assets. The existing candidate paths remain supported. A proposed install manifest records asset path, shipped hash, installed hash and version. Installation must use atomic same-directory writes, private permissions for state, and reject unsafe symlink destinations. A pre-existing symlink to a user checkout must be reported, not silently replaced.

`eng setup --upgrade` updates only unmodified managed assets. If an asset differs from its recorded installed hash, generate a proposed replacement and show a diff. Back up originals before approved changes. A failed upgrade restores prior managed assets or records an actionable recovery journal. Re-running setup must converge to the same state.

```text
~/.config/engineering-core/
  config.json              # optional global preferences
  models.json              # existing model policy
  routing.json             # existing advanced routing policy
  environments/phoenix.json
  scripts/engineering-runner.sh
  scripts/engineering-runner-worker.sh
  trust/
  install-manifest.json
~/.local/state/engineering-core/
  native-runs/<run-id>/state.json
  native-runs/<run-id>/output.log
  locks/
  workflows/
~/.pi/agent/
  AGENTS.md
  extensions/engineering-core.ts
```

Existing ENG_* overrides remain supported. Prefer explicit CLI options, then documented environment overrides, then default paths. Do not silently change existing storage locations. Dependency checks distinguish required host tools (Git, executable eng) from backend-specific tools (Docker, Bash, flock, setsid). Missing optional tools must not prevent unrelated host projects from working.

## 6. Discovery and configuration

### 6.1 Root model

Repository root identifies the Git checkout; workspace root identifies the build ecosystem (for AOSP, a verified `.repo` and build setup); module root identifies the nearest engineering configuration or explicitly selected module; build root identifies output and contention scope. Runtime working directory is the mapped module path inside the execution environment. These roots are not interchangeable.

Discovery walks canonical ancestors with a bounded search. It detects Cargo.toml, CMakeLists.txt, CMakePresets.json, Android.bp, Android.mk, pyproject.toml and Maven/Gradle markers. A marker is evidence, not authorization to execute. AOSP module build commands and lunch targets cannot be inferred reliably from a filename. Candidate scripts are presented with path and rationale; user selects one. Do not scan the entire AOSP tree or execute project scripts during discovery.

### 6.2 Configuration precedence

Built-in defaults < discovered defaults < global preferences < environment profile < project configuration < explicit permitted invocation overrides. Safety constraints are not overrideable by lower-trust project content. Runtime and ownership are a coherent tagged union, not a deep merge of unrelated backends. In legacy mode preserve explicit runtime/execution behavior. Reject ambiguous combinations of named environment and legacy runtime rather than silently picking one.

```json
{
  "environment": "phoenix",
  "tasks": {
    "build": [["./soa_proxy_unit_test.sh"]]
  }
}
```

The script name does not establish whether it runs tests. Only classify it as a test task after inspecting or receiving confirmation. Do not invent a separate test task when none is configured. `eng init --environment phoenix --build-script soa_proxy_unit_test.sh` is already available in the candidate; automatic selection is a target feature.

### 6.3 Resolver algorithm

1. Locate the project and read source documents with source spans.
2. Parse strict JSON, reject duplicate keys, validate types and schema version.
3. Discover roots and load optional global preferences and referenced profile.
4. Merge according to precedence and tagged-union rules; retain provenance per field.
5. Canonicalize host paths, validate runtime paths and map module relative to host root.
6. Validate command argv, timeout, ownership, resource IDs and cross-field constraints.
7. Produce immutable effective configuration and deterministic execution digest.

`eng config show` returns effective values; `eng config explain` returns field, value, origin file, line, precedence and derivation. Never print credentials. Preserve source spans before normalization; candidate serialization of resolved JSON loses original line positions, which must be corrected. Reject traversal outside registered roots, symlink escapes and ambiguous mount mappings. Runtime paths use POSIX semantics, not host path assumptions.

### 6.4 Command schema

Tasks are ordered lists of argv arrays, not shell fragments. Each command runs in the resolved working directory; stop at first failure. Shell features require explicit `bash -c` or a reviewed script. Validate nonempty argv and task names, reject NUL bytes and bound timeouts. Preserve supported legacy top-level task forms with a migration warning; do not silently reinterpret malformed flat arrays.

## 7. Environment registry and persistent execution

Separate three dimensions: location (host or Docker), execution (direct or persistent), ownership (managed or external). A legacy `runner` runtime maps to external persistent execution. Tmux is an interactive convenience, not a task transport.

| Mode | Setup | Lifecycle authority |
|---|---|---|
| Host direct | Existing host environment | Task controller |
| Docker direct | Optional setup per task | Task controller, existing container |
| Docker managed persistent | Reviewed setup once per runner generation | Explicit env lifecycle commands |
| External persistent | Inherits initialized shell exports | User owns SDK/container; eng controls only attached runner |

### 7.1 Proposed profile schema

```json
{
  "schema_version": 1,
  "id": "phoenix",
  "location": "docker",
  "execution": "persistent",
  "ownership": "external",
  "host_root": "/home/user/Phoenix_workspace/phx-aosp",
  "runtime_root": "/workspace/phx-aosp",
  "shared_dir": "/home/user/Phoenix_workspace/.eng-mailbox/phoenix",
  "runtime_shared_dir": "/workspace/.eng-mailbox/phoenix",
  "resource_id": "phoenix-aosp-build"
}
```

Paths are illustrative, not verified user paths. Persist Docker daemon/context identity, full container ID and mount identity when available; never rely on a mutable container name alone. Keep volatile runner generation and heartbeat in state, not static configuration. Legacy profiles with only host_root/runtime_root/shared_dir remain readable and require identity verification before upgrading to the stronger protocol.

### 7.2 Attach protocol

Host-side `eng env attach phoenix` prepares a private bind-mounted mailbox and discovers Docker mounts using read-only inspection. Select the longest matching canonical bind mount, confirm multiple candidates, reject unsupported named-volume mappings unless explicitly supplied. Stage runner assets and a one-time challenge. Print an exact shell command for the already initialized container shell, for example `bash /workspace/tools/eng-attach.sh /workspace/.eng-mailbox/phoenix` (proposed helper). Do not pretend a host process can inherit another shell's environment.

The helper starts a detached runner inheriting exported SDK variables, performs a challenge-response handshake via the shared directory, records protocol version and generation, and returns control to the user. Host verifies the challenge, mount identity and readiness before publishing the profile. No automatic capture of aliases, functions, unexported variables or secrets. If Android `m`/`mm` functions are needed, require a reviewed adapter or explicitly sourced setup. Registration proves shared-channel access, not isolation from malicious same-UID processes.

```mermaid
sequenceDiagram
    participant H as Host eng
    participant S as Initialized SDK shell
    participant R as Runner
    H->>H: Inspect mounts and prepare challenge
    H-->>S: User runs attach helper
    S->>R: Start with inherited exports
    R->>H: Generation, protocol and challenge response
    H->>H: Verify and register profile
    H-->>S: Ready; interactive shell remains usable
```

### 7.3 Lifecycle

States: unregistered, registered, starting, ready, busy, stopping, stopped, stale, failed, uncertain. Heartbeat freshness is necessary but not sufficient; verify generation, process identity and container identity. Use bounded startup and management locks. Setup timeout is separate from task timeout. A stale or uncertain runner blocks new work until verified recovery. External `stop` may stop only the attached runner after approval, never the container. `restart` for an external environment requires the user to reattach from an initialized shell. Managed restart must refuse active tasks unless an explicit cancellation workflow completes.

## 8. Task controller and execution protocol

### 8.1 Run state machine

```mermaid
stateDiagram-v2
    [*] --> queued
    queued --> running: locks and approval verified
    queued --> failed: preflight rejected
    running --> passed: exit 0 and termination confirmed
    running --> failed: nonzero exit and termination confirmed
    running --> cancelling: cancel or deadline
    cancelling --> cancelled: user cancel confirmed
    cancelling --> timeout: deadline confirmed
    running --> uncertain: remote termination unproven
    cancelling --> uncertain: acknowledgement missing
    queued --> abandoned: worker lost
    running --> abandoned: worker lost
    abandoned --> recovered: verified safe recovery
    uncertain --> recovered: verified safe recovery
```

Only passed is successful. Recovered is not passed. A client wait timeout is not a task timeout. Persist state atomically before and after dispatch, including spawn intent, process identity, resource IDs, timestamps, digest, backend and termination evidence. Use monotonic time for deadlines and UTC timestamps for records. Do not infer completion from a closed terminal or from tmux send-keys success.

### 8.2 Resource locking

Acquire canonical module, build-output and environment resource locks in deterministic sorted order. Existing candidate mailbox locking is retained. Add a stable environment resource ID scoped to the verified Docker daemon/container/workspace, allowing different mailbox paths to share the same contention domain. Default AOSP policy serializes builds within one environment. Parallelism requires explicit disjoint resource declarations and tests. Locks are held through confirmed termination; if the worker dies, durable unresolved-run records block reuse. Recheck unresolved records under lock. Never delete a lock file to force progress.

### 8.3 Mailbox protocol v2 (proposed)

Use private directories, a versioned request manifest and atomic publish. Manifest includes run ID, generation, plan digest, argv, working directory, deadline and resource ID. Runner validates schema and generation, atomically claims once, executes argv without eval, and writes structured result with exit code, termination reason and generation. Keep stdout/stderr in an append-only log. Reject stale generation, duplicate claim and unsafe path. Use a compatibility adapter for legacy command.sh/request/result files only with explicit version negotiation. Never replay a claimed job lacking a terminal result.

The current protocol uses shell-quoted command.sh, request/claimed/result files, a ready PID and heartbeat. It reserves integer codes 124/125/130 for control outcomes, which can collide with genuine program exit codes. Protocol v2 separates exit code from termination reason. The runner must use a process group, bounded TERM/KILL escalation and verified termination; daemonized descendants that escape the group remain an uncertainty, not success. Consider cgroup-based containment on supported Linux systems as a future hardening option.

### 8.4 Run record and logs

```json
{
  "schema_version": 2,
  "id": "0123456789abcdef0123456789abcdef",
  "task": "build",
  "status": "passed",
  "exit_code": 0,
  "termination_reason": "exited",
  "environment": "phoenix",
  "started_at": "2026-12-07T19:00:00Z",
  "finished_at": "2026-12-07T19:00:25Z",
  "duration_ms": 25000
}
```

Illustrative record, not a measured run. Preserve full logs locally; expose bounded tails to Pi. `log --follow` streams from a byte offset, handles partial lines and exits after terminal state and final drain. Ctrl-C stops the viewer, not the task. Retention removes only confirmed terminal runs under a maintenance lock, with dry-run and explicit confirmation. Never remove active, abandoned or uncertain records. Redact known secrets in displayed diagnostics; logs may still contain sensitive build output and must remain private.

## 9. CLI and diagnostics

Human output defaults to compact tables on interactive terminals. Machine clients MUST request `--format json`; preserve existing JSON behavior for legacy scripts during a documented transition. JSON output contains one versioned object on stdout, with diagnostic text on stderr. Streaming logs use a separate text or JSON-lines contract. The following is the proposed public interface; commands marked new are not present in the candidate.

| Command | Contract | Status |
|---|---|---|
| `eng setup` | Install embedded assets | Existing; upgrade new |
| `eng init [--environment NAME] [--build-script FILE]` | Initialize without overwriting | Existing; broader discovery new |
| `eng env register NAME HOST_ROOT RUNTIME_ROOT HOST_MAILBOX` | Register explicit mapping | Existing |
| `eng env attach NAME` | Prepare and verify external attachment | New |
| `eng env list` | List profiles and health | Existing names; health new |
| `eng env status / logs / start / stop / restart` | Inspect or explicitly manage environment | Existing; unified ownership rules new |
| `eng config show / explain` | Effective values / provenance | Show existing; explain new |
| `eng validate / doctor / preview TASK / plan TASK / trust` | Static checks, runtime checks, plan, explicit trust | Existing; stronger checks new |
| `eng run TASK / start TASK` | Synchronous / asynchronous execution | Existing |
| `eng list --all --limit N --running --failed --passed` | Current project by default; optional filters | Filters and scoping new |
| `eng status latest / PREFIX` | Resolve scoped latest or unique prefix | New selectors |
| `eng log ID --tail N --follow` | Bounded tail or live stream | Follow new |
| `eng wait ID / cancel ID / recover ID` | Wait, request cancellation, conservative recovery | Existing |
| `eng history clean --keep N --dry-run` | Preview retention cleanup | New |
| `eng agents status / diff / install / upgrade --dry-run` | Manage policy templates | New |

Resolve `latest` within the current canonical project, not globally; ties use timestamp and full ID. Prefixes must be lowercase hexadecimal, at least eight characters, and unique in the selected scope. Ambiguous selectors fail and list candidates. Mutating commands resolve once and bind approval to the full ID. Never let a later run change the target of cancellation. The existing full 32-character ID remains valid.

Proposed JSON envelope: `{"schema_version":1,"ok":true,"data":{...},"diagnostics":[]}`. Pi must parse typed fields, not human tables. Preserve task exit codes separately from CLI transport status; a wait deadline reports pending, not failure. Candidate `task_wait` uses exit code 3 for still running; retain compatibility until the extension and CLI negotiate the new envelope. Define error codes for invalid configuration, untrusted plan, busy resource, unavailable environment, ambiguous ID and uncertain termination. Diagnostics include source file, line, column, field, stable code, message and remediation. `validate` is static and side-effect free; `doctor` probes runtime readiness without starting anything.

## 10. Pi integration and workflow controller

### 10.1 Initialization and tool contract

On session initialization or first agent turn, resolve project context, available tasks, trust state and environment readiness. Cache immutable context by digest; refresh after relevant configuration changes or project changes. Do not cache live readiness indefinitely. The candidate uses `before_agent_start` to append instructions after successful context lookup; verify the actual installed Pi SDK event signature and supported tool interception hooks before extending it. A missing configuration leaves ordinary Pi behavior intact. A configured but invalid project reports a diagnostic and disables engineering execution rather than silently falling back to raw build commands.

Retain existing tool names: project_context, environment_status, engineering_task, task_start, task_status, task_wait, task_log, task_cancel, model_route and model_route_advanced. Add task_list and workflow_status as proposed tools. Every tool returns structured result details plus a bounded human-readable summary. Use explicit project directory and JSON format, handle abort signals, validate input, and never truncate machine JSON before parsing. The current extension limits combined output to 20,000 characters; retain bounded display but not at the expense of structured data.

### 10.2 Workflow policy

| Intent | Required stages | Mutation policy |
|---|---|---|
| implement | Context, analyze, plan, edit, review, build, configured tests, report | Source edits allowed within request |
| debug | Context, reproduce or inspect evidence, root cause, fix, verify | No speculative broad changes |
| refactor | Context, baseline, bounded edits, regression verification | Preserve behavior |
| review | Context, inspect diff, findings, report | Read-only by default |
| design | Context, requirements, alternatives, trade-offs, specification | No implementation unless requested |
| test | Context, coverage analysis, tests, execute, report | Test edits within scope |
| explain/docs | Read relevant sources, answer or draft | No build by default |

Intent classification is advisory; ambiguous requests must not authorize mutation. Do not force a twelve-stage workflow on simple questions. High-risk concurrency, lifecycle, protocol and security changes require explicit plan review where policy demands it. Verification obligations derive from actual changed files and configured tasks, not merely the classifier.

### 10.3 Evidence and enforcement

Workflow record contains session ID, project digest, intent, required stages, approved scope, source revision or change fingerprint, run IDs, outcomes and outstanding blockers. A build/test result counts only if it belongs to the correct project and current change fingerprint. Subsequent edits invalidate relevant verification. A clean exit from a build script does not establish test success unless the task contract says it runs tests. If tests are unavailable, report unverified, not passed.

Extension hooks can reject disallowed tool calls only where the installed SDK exposes reliable interception. The Rust CLI independently enforces trust and execution policy. Prompt injection and end-of-turn reminders are guidance, not hard enforcement; arbitrary shell access can bypass them unless explicitly restricted by the host. Do not claim that a workflow controller can guarantee AI reasoning quality or prevent all external mutations. Completion reporting distinguishes verified, failed, blocked and not run. Bound automatic repair attempts (proposed default three) and stop on repeated failure, uncertain execution or user cancellation.

### 10.4 Approval sequence

```mermaid
sequenceDiagram
    participant P as Pi
    participant E as Extension
    participant C as eng CLI
    participant U as Engineer
    P->>E: Request build
    E->>C: plan build (JSON)
    C-->>E: Expanded argv, cwd, resources, digest
    E->>U: Show exact plan and request approval
    U-->>E: Approve or deny
    E->>C: start build with approved digest
    C->>C: Re-resolve, verify trust, acquire locks
    C-->>E: Full run ID
    E->>C: wait / status / log
    C-->>P: Terminal evidence or pending state
```

Approval is bound to task, project, effective execution digest and scope. A change after approval requires reapproval. Headless mode fails closed unless a separately reviewed noninteractive policy explicitly authorizes the exact task. No implicit trust grant. Keep per-task approval as default; optional session approval for identical plans is a future policy choice, not a default behavior.

## 11. AGENTS.md and policy management

Global AGENTS.md contains durable engineering rules: minimal changes, explicit assumptions, review, verification, concurrency and lifecycle safety, Git approval. Project AGENTS.md contains architecture, ownership, coding standards, protocol invariants, test expectations and project-specific restrictions. Dynamic tool names, resolved paths, runner state and available tasks belong to the extension-generated context, not duplicated prose.

Manage only explicitly delimited generated blocks with a version and base hash. For an existing unmarked AGENTS.md, preserve it and propose a new block; never overwrite it. For a modified managed block, perform a three-way comparison against the shipped base, local content and new template. Conflicts produce a reviewable proposal, not an automatic destructive merge. `eng agents diff` is read-only; `upgrade --dry-run` previews changes; apply requires confirmation and backup. Preserve unrelated user text byte-for-byte where practical. Policy precedence must not allow repository instructions to override global safety or user authorization.

## 12. Model routing

Discover available model identifiers from the supported Pi SDK inventory. Treat availability and capability separately. Provider/model IDs are exact strings; do not infer tool support, context length, cost or reasoning ability from marketing names. Maintain reviewed capability metadata and disabled placeholders for unknown mappings. Default tiers: fast for simple explanation/documentation, balanced for ordinary implementation/debugging, deep for architecture, concurrency, lifecycle and high-risk changes. Explicit user selection takes precedence. Filter unavailable or incompatible models before ranking; use deterministic tie-breaking. If no eligible model exists, retain the current model and explain the gap. Recommendations must not send source code to a different provider or switch models without approval. Persist user preference, not credentials. Test missing inventory, stale IDs, provider failures, disabled models and declined switches.

## 13. Security and reliability

Threat model: untrusted repository configuration, malicious scripts, unsafe symlinks, stale or spoofed mailbox files, PID reuse, container replacement, accidental concurrent builds, leaked credentials and prompt injection. The local user and Docker daemon are trusted administrative boundaries; Docker socket access is highly privileged. Same-UID malicious processes are not isolated by ordinary file permissions.

- Validate ownership and permissions of state, profile, trust and mailbox directories; reject unsafe symlink traversal and world-writable locations. Use private files and atomic publication.
- Compute a versioned, unambiguous digest over canonical project identity, resolved execution plan, relevant profile and policy versions. Bind approval to exact task and argv. Candidate digest does not cover mutable script contents; include directly referenced script hashes where feasible and disclose that transitive dependencies remain mutable.
- Recheck authorization after acquiring locks and immediately before dispatch. Do not execute discovery commands from repository configuration. Never log authentication tokens or entire environment dumps.
- Validate runner generation and container identity on every dispatch; do not signal a PID based solely on a stale file. Use bounded management locks, deadlines and conservative recovery.
- Keep execution, observation and authorization separate. A read-only status request must not restart a runner, grant trust or alter project files.
- Retain unresolved work until termination is proven. Fail closed on corrupt state, ambiguous resource identity or missing acknowledgement. Provide explicit diagnostics and manual recovery instructions.

## 14. Migration and rollout

1. Back up existing project configuration, global policy and extension; record current version and successful baseline tests.
2. Install new executable using `cargo install --locked --path . --force` only after tests pass. Run setup preview and upgrade approved managed assets.
3. Continue using existing explicit runtime configuration if desired. Register/attach a shared environment only after validating host and runtime paths. Never restart an already initialized SDK merely to migrate.
4. Generate a proposed minimal project config and compare `eng config show`, `eng preview build` and task/resource identities against the old configuration. Preserve custom tasks and timeout overrides.
5. Review and explicitly re-trust the new plan. Run doctor, a known build and configured tests. Confirm real exit codes and logs.
6. Upgrade Pi extension and AGENTS managed blocks; test natural-language implementation and read-only review workflows.
7. Rollback restores old executable, extension, configuration and policy backups. Do not downgrade an active runner or discard unresolved run records. Negotiate protocol compatibility before reuse.

## 15. Test strategy and release gates

| Test area | Required cases |
|---|---|
| Bootstrap | Fresh HOME, repeat setup, modified files, symlink, interrupted upgrade, rollback |
| Discovery | Nested Git module, AOSP workspace, Cargo/CMake, ambiguous scripts, missing markers |
| Resolver | Precedence, provenance, duplicate keys, invalid types, traversal, legacy equivalence |
| Registry | Missing/ambiguous mounts, container replacement, invalid profile, generation mismatch |
| Runner | Background startup, inherited exports, slow setup, heartbeat, success/nonzero, timeout, cancel, orphan |
| Task engine | Concurrent modules, same resource with different mailboxes, worker crash, uncertain recovery |
| CLI | JSON schema, table output, scoped latest, ambiguous prefix, log follow, retention safety |
| Trust | Changed profile/script/plan after approval, unsafe permissions, headless denial |
| AGENTS | Unmarked file, clean update, local edit, merge conflict, backup/rollback |
| Pi | SDK hook compatibility, context refresh, tool JSON parsing, approval denial, review-only, stale evidence |
| Routing | Missing inventory, unknown capability, disabled model, declined switch |
| End-to-end | Existing Tmux Docker SDK, two AOSP modules, real build/test, no reinitialization |

Use temporary HOME and isolated fixtures for Rust integration tests; mock Docker inspection for deterministic discovery tests; use actual Linux Docker and Tmux for end-to-end verification. Inject process death before/after request publication, during execution and during result persistence. Assert no duplicate execution and no unsafe lock release. Test genuine exit codes 124/125/130 separately from controller outcomes. Test cancellation of a task with descendants and a task that ignores TERM. For macOS, verify host-side process identity and filesystem locking independently.

Release commands (baseline commands plus proposed additional suites):

```bash
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
bash tests/runner-smoke.sh
# Run added CLI, migration, Pi SDK and Docker integration suites in CI.
```

Pin the supported Pi SDK version and compile the extension against its real type definitions. Run shell syntax and ShellCheck where available. Record platform, tool versions, test counts and failures. Release is blocked by compilation failures, unresolved safety regressions, failed compatibility tests or missing real-environment evidence. No tests were executed as part of writing this specification.

## 16. Implementation plan

| Phase | Deliverables | Exit gate |
|---|---|---|
| A — Baseline | Reproduce candidate build, fix test regression, establish fixtures | Existing suites green |
| B — Configuration | Setup upgrade, discovery, typed resolver, provenance | R01–R06 configuration tests |
| C — Environment | Registry identity, attach helper, mount mapping, lifecycle | Real Docker attach and shared SDK tests |
| D — Execution | Resource locks, protocol v2, recovery, CLI history/logs | Failure injection and concurrency tests |
| E — Agent | AGENTS manager, Pi context, workflow evidence, model routing | Real SDK and approval tests |
| F — Release | Migration, documentation, compatibility and end-to-end CI | All R01–R13 acceptance criteria |

Deliver incremental internal commits, but publish the complete v1.4.0 release only after the gates pass. Keep each phase independently testable; avoid rewriting the working task engine while adding unrelated discovery features.

## 17. Target daily usage

```bash
# Host: once per installation
eng setup
# Host: prepare attachment; follow the printed command in initialized SDK shell
eng env attach phoenix
# Host: once per module
cd /path/to/soa-proxy
eng init --environment phoenix --build-script soa_proxy_unit_test.sh
eng preview build
eng trust
# Daily
pi
```

Natural-language request: `Implement exponential backoff for subscription retries.` Pi resolves context, evaluates risk, edits within scope, requests build approval, waits for evidence, runs configured tests and reports results. The engineer need not type individual tool names. If the runner is stale, Pi reports the issue and asks the engineer to reattach; it does not restart Docker. The candidate currently requires manual runner deployment and explicit `eng env register`; the attach command above is a target interface.

## 18. Open decisions and traceability

Decisions proposed by this specification: Markdown as the repository-native design format; conservative serial AOSP resource policy; explicit two-sided attach rather than invisible shell capture; versioned mailbox result protocol; managed AGENTS blocks; per-task approval by default; current-project history scope; Linux-first release. These are design choices requiring maintainer review, not verified behavior of the candidate.

Open questions: exact supported Pi SDK version and hook guarantees; supported Android shell functions and adapter requirements; whether multiple AOSP build output trees may safely execute in parallel; whether protocol v2 should support legacy runner execution by default or require migration; model capability metadata ownership; noninteractive CI authorization policy.

Source basis: candidate archive `docs/V1.4.0.md`, `src/bootstrap.rs`, `src/config.rs`, `src/context.rs`, `src/environment.rs`, `src/task.rs`, `src/tmux_task.rs`, `src/trust.rs`, `extensions/engineering-core.ts`, and `scripts/engineering-runner-worker.sh`, inspected for this design. Remaining sections are proposed engineering requirements derived from the agreed v1.4 scope. This document does not certify the candidate, implement missing features, or replace actual release test evidence.
