# V1.3.2 Task lifecycle

CLI resolves a Git module and trusted configuration. Approval binds the configuration SHA-256 to the subsequent invocation; the worker rechecks it. The controller uses an immutable in-memory configuration snapshot. This does not authenticate scripts, environment, container image or executable contents.

A detached worker owns each background run. Atomic state files expose queued, running, passed, failed, timeout, cancelled and abandoned. Cancellation is a durable request file polled by the worker, not a signal to an unverified PID. Linux process start ticks (macOS ps start time) help detect stale controllers. Host process groups receive TERM then KILL if needed. Advisory nonblocking locks serialize tasks sharing a module or build root; busy tasks fail rather than queue. Locks are local to one user and released on controller exit; abandoned descendants may still exist.

Docker setup and command are inside GNU timeout. Host cancellation does not guarantee remote termination; remote work can persist until its deadline. Do not reuse a build root until remote work is confirmed stopped. No remote cancellation protocol or crash recovery is implemented. Pi SDK compatibility requires live testing.

## 1.3.3 additions

States: queued, running, cancelling, passed, failed, timeout, cancelled, abandoned. The controller records the current child (pid and start identity), the runtime and the deadline in the state file. An abandoned run whose child is still alive, or a Docker run still inside deadline plus grace, is an orphan: new runs for the same module or build root are refused until `cancel` has stopped it (identity verified, process group TERM then KILL) or the Docker window has passed. For Docker, a cancel stops only the local client, so the worker keeps the lock in `cancelling` until the in-container timeout has certainly fired. Limits: an orphaned group whose leader has already exited is not detected; Docker orphans cannot be killed, only waited out. `start` waits up to 2 s for the worker to leave `queued`. Finished runs beyond the newest 50 are pruned; active runs and live orphans never are.
