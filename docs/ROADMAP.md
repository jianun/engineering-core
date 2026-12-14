# Engineering Core roadmap

Status after **v1.6.0** (agent layer and documentation; 1.5.1 and 1.5.2 were fix releases for the runner-lost and runner-stale false positives, see CHANGELOG). The v1.4 design (`docs/Engineering-Core-v1.4-Design.md`) is implemented except the follow-ups listed below. This file records what comes next and the decisions still open. Priorities change with use; the order inside each section is the intended order.

## Shipped in 1.6.0

- **Agent-neutral tool server:** `eng mcp [--read-only]` exposes the engine over MCP (12 tools, 8 read-only); `eng context --prompt` is the shared per-project agent instruction text.
- **Adapters:** `eng agent list|install|status|uninstall` with Pi and OpenCode adapters; a comment-preserving JSONC patcher; adding an agent is one file (docs/agents/adapters.md).
- **Documentation:** docs/INSTALL.md, docs/DESIGN.md (current design), agent usage in the user guide.

## Shipped in 1.5.0

- **Build queue:** background runs wait in a first-in-first-out queue when the environment is busy; the approval is re-verified when the run starts; cancel and a queue timeout apply while waiting.
- **Test evidence:** `requires` between tasks (a test counts only after a build of the same code, transitively), exit code 69 means `blocked`, and the verdict needs every configured build and test task verified.
- **Helper scripts and platform profiles:** `eng env stage`, `eng setup --profile`, `eng init --build-cmd/--test-cmd/--coverage-cmd` with `helper:NAME`; the Android profile's device-test script is verified on a real device (soa-proxy, 717 tests). Android specifics live in `src/discovery/android.rs` and the profile; the core stays platform-neutral.
- **Coverage** as the third standard task: reported next to the verdict, never part of it; runs after the tests; Pi runs it only on request.

## Shipped in 1.4.0

Setup and upgrade (`eng setup`), shared environments (`eng env attach`, protocol v2 runner, generation guard), project discovery (`eng init`), configuration provenance (`eng config explain`), approval covering configuration, environment profile and referenced scripts, background runs with automatic result reporting in Pi, verification evidence tied to the current code, `eng migrate`, `eng history clean`, versioned JSON output, failure-injection tests, and a CI gate (`scripts/check.sh`).

## Follow-ups from the 1.4 design

| Item | Why |
|---|---|
| Three-way AGENTS merge (design §11) | A locally edited managed block currently gets only an `.eng-new` proposal to merge by hand |
| Recovery journal for `eng setup --upgrade` | An interrupted upgrade relies on per-file atomic writes and backups only |
| Guided `eng recover` | Uncertain/abandoned runs need a "check these processes, then mark resolved" flow |
| Lower dispatch latency | Runner polls every 0.2 s, host every 0.1 s; noticeable only for very short tasks |

## Next: daily-use features (v1.6)

0. **Multiple AI agents.** Done: `eng mcp` (shared MCP server) and the adapter framework with Pi and OpenCode adapters (`eng agent list|install|status|uninstall`, docs/agents/adapters.md). Next: move the Pi extension onto the shared instructions (`eng context --prompt`), an OpenCode plugin for auto-reported results, hooks that block raw build commands, and further adapters (Claude Code, Codex, ...) as needed; the engine and the MCP server do not change for them.
1. **Failure summaries.** Give Pi (and `eng status`/`eng log`) the compiler, linker and failed-test errors extracted from the full log, not only the last 40 lines. Generic patterns in the core; platform-specific ones (Soong, ninja) in a profile. When nothing is found, fall back to the tail.
2. **`cc_test` discovery** for AOSP modules: a detector in `src/discovery/android.rs` that offers the test targets from `Android.bp` to `eng init`.
3. **Quick incremental task.** An optional `quick-build` task (for example `mm` for one module) for source-only changes.
4. **Session approval.** Approve one exact plan once per Pi session. Off by default (design §10.4).
5. **Model routing from live inventory** (design §12), instead of the hand-edited `routing.json`.

## Later, depending on need

- Managed persistent Docker environments (eng starts the container and runs setup) under the same `env` commands. Only external environments are supported today.
- Parallel builds in one environment for disjoint output trees (needs evidence that it is safe for AOSP).
- cgroup containment to catch processes that escape the process group.
- macOS host support with its own tests; headless CI mode with a reviewed non-interactive approval policy.

## Open decisions

- Which Pi SDK versions to support beyond 1.8 (the extension is type-checked against the pinned 1.8.0).
- Whether protocol v1 (legacy tmux runners) can be dropped in a later release.
- Who owns model capability metadata.
- Queue policy: whether `eng run` (foreground) should also queue by default, and whether a queued run should be capped by length, not only by time.

## Known limits (unchanged by the roadmap)

Not a sandbox. Approval covers directly referenced scripts, not what they call. Processes that escape their process group cannot be detected. Same-user processes are not isolated from the mailbox.
