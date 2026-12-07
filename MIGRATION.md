# Migration
Stop legacy workers and independently confirm container work has stopped. Build and test Rust locally. Set PATH and ENG_BIN; ENG_LEGACY_CLI is no longer used. Inspect project configuration and run eng trust. Start with a disposable host project. Existing trust records remain compatible; legacy run history is not imported. Do not run both engines concurrently. Rollback requires stopping native workers and verifying no remaining processes first.

## 1.3.7 persistent environments
See docs/V1.3.7.md. Prefer direct Docker for cheap setup; use persistent Docker for expensive setup. Tmux is optional. Check readiness before tasks, restart after setup changes, and avoid overlapping manual builds. Never trust or start an environment without user approval.
