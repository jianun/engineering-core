# Engineering Core roadmap

Status after **v1.4.0**. The v1.4 design (`docs/Engineering-Core-v1.4-Design.md`) is implemented except the two items under "v1.4.x" below. This file records what comes next and the decisions still open. Priorities change with use; the order inside each section is the intended order.

## Shipped in 1.4.0

Setup and upgrade (`eng setup`), shared environments (`eng env attach`, protocol v2 runner, generation guard), project discovery (`eng init`), configuration provenance (`eng config explain`), approval covering configuration, environment profile and referenced scripts, background runs with automatic result reporting in Pi, verification evidence tied to the current code, `eng migrate`, `eng history clean`, versioned JSON output, failure-injection tests, and a CI gate (`scripts/check.sh`).

## v1.4.x: follow-ups from the design

| Item | Why |
|---|---|
| Three-way AGENTS merge (design §11) | A locally edited managed block currently gets only an `.eng-new` proposal to merge by hand |
| Recovery journal for `eng setup --upgrade` | An interrupted upgrade relies on per-file atomic writes and backups only |
| Guided `eng recover` | Uncertain/abandoned runs need a "check these processes, then mark resolved" flow |
| Lower dispatch latency | Runner polls every 0.2 s, host every 0.1 s; noticeable only for very short tasks |

## v1.5: daily-use features

1. **Build queue** (done in the 1.5 line). A background run that finds the shared environment busy waits its turn (FIFO per contention domain) instead of failing; approval is re-verified when it starts; cancellation and a queue timeout apply while waiting.
2. **Separate build and test tasks for AOSP modules.** A script that builds and runs coverage in one step is a `build` task, so tests are always reported "not run" (and `get_coverage.sh` hides failing tests: it exits 0). Step A (done): `requires` between tasks, test counts only after a build of the same code, exit 69 = blocked, stricter verdict. Step B (done): the core stays platform-neutral; `eng setup --profile android` provides a device-test helper (adb connect, device check, push, run, real exit status, exit 69 when the device is unavailable) staged into the environment, and `eng init --build-cmd/--test-cmd` build the tasks. Still open: detecting `cc_test` targets in `Android.bp` as a detector in `src/discovery/android.rs`, and running the script against a real device.
3. **Coverage as the third standard task** (done): reported next to the verdict, never part of it; runs after the tests; Pi runs it only on request.
4. **Failure summaries.** Give Pi the compiler, linker and test errors extracted from the full log, not only the last 40 lines.
5. **Quick incremental task.** An optional `quick-build` task (for example `mm` for one module) for source-only changes.
6. **Session approval.** Approve one exact plan once per Pi session. Off by default (design §10.4).
7. **Model routing from live inventory** (design §12), instead of the hand-edited `routing.json`.

## Later, depending on need

- Managed persistent Docker environments (eng starts the container and runs setup) under the same `env` commands. Only external environments are supported today.
- Parallel builds in one environment for disjoint output trees (needs evidence that it is safe for AOSP).
- cgroup containment to catch processes that escape the process group.
- macOS host support with its own tests; headless CI mode with a reviewed non-interactive approval policy.

## Open decisions

- Which Pi SDK versions to support beyond 1.8 (the extension is type-checked against the pinned 1.8.0).
- Whether protocol v1 (legacy tmux runners) can be dropped in 1.5.
- Who owns model capability metadata.
- Queue policy: whether `eng run` (foreground) should also queue by default, and whether a queued run should be capped by length, not only by time.

## Known limits (unchanged by the roadmap)

Not a sandbox. Approval covers directly referenced scripts, not what they call. Processes that escape their process group cannot be detected. Same-user processes are not isolated from the mailbox.
