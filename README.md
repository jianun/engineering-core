# Engineering Core 1.4.0 — development candidate

**Quick start (1.4):** `eng setup` → `eng env attach NAME` (once per SDK environment) → `eng init` (once per module) → `eng trust` → `pi`. See [1.4.0 getting started](docs/V1.4.0.md) and the [design specification](docs/Engineering-Core-v1.4-Design.md).
Native Rust migration preview. Unix only. Python is not invoked by the CLI or Pi adapter. Legacy sources are reference only.

Build: `cargo test && cargo build --release`. Put target/release on PATH, or set ENG_BIN to the absolute binary path for Pi. Use `eng context`, `eng preview build`, inspect configuration and scripts, `eng trust`, `eng plan build`, `eng start build`, `eng status ID`, `eng wait ID`, `eng cancel ID`, `eng log ID`.

Native state is stored in ~/.local/state/engineering-core/native-runs, separate from legacy history. Stop all legacy workers before switching. Resource locks share the legacy lock directory. Do not mix versions. No automatic history pruning. An uncertain or abandoned run blocks reuse of the matching module/build root; manual investigation is required. Do not remove state until all associated work is independently confirmed stopped. Docker cancellation is deliberately fail-closed: killing the client is not proof of remote termination. No remote recovery, daemon, SQLite, or automatic orphan cleanup in this preview. SIGINT, SIGTERM and SIGHUP request cooperative cancellation during execution. Early worker handshake or configuration failures may still be classified abandoned. Normal leader exit with surviving group members is marked uncertain; no signal is sent to a potentially reused group ID. Process group checks cannot detect descendants that escape the group. Configuration approval binds configuration bytes only, not scripts. Not a sandbox.

Rust compilation and Pi/Docker integration have not been verified in the authoring environment. Do not use for production until tested.

See [Beta.2 Docker cancellation](docs/BETA2.md) for requirements and limitations.

See [1.3.5 routing and recovery](docs/V1.3.5.md). Legacy Python sources are no longer distributed; retain the prior archive separately. Recovery is limited to records without recorded spawn intent. The model router is advisory only.

Advanced routing: see [V1.3.5.1 guide](docs/V1.3.5.1.md).

## v1.3.6 candidate

See [installation and Tmux guide](docs/V1.3.6.md). Both AGENTS.md templates are in templates/agents/.

See [v1.3.6.1 upgrade guide](docs/V1.3.6.1.md) for background runner and diagnostics.

## 1.3.7 persistent environments
See docs/V1.3.7.md. Prefer direct Docker for cheap setup; use persistent Docker for expensive setup. Tmux is optional. Check readiness before tasks, restart after setup changes, and avoid overlapping manual builds. Never trust or start an environment without user approval.
