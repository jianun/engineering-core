# Beta 1 reliability notes

The native controller handles cooperative interrupts during execution. Cancellation sends TERM, waits two seconds, then sends KILL while the direct child remains unreaped. It checks group disappearance for three seconds. A surviving group or Docker cancellation is uncertain and blocks reuse. Descendants escaping the process group are not tracked. A normal leader exit with surviving group members is also uncertain, without signalling a potentially reused group ID.

Execution errors are persisted when possible. A child-start intent is saved before spawn, reducing the unrecorded-child crash window. Early worker configuration or handshake errors and SIGKILL remain manual recovery cases. This is not a complete crash recovery system. The registry is still JSON, not SQLite. No remote Docker cancellation is introduced.

Run `cargo test` and `cargo build --release` on Linux before use. Test foreground SIGINT, background cancellation, descendant survival, worker crash, and real Docker separately. Never clear uncertain state until independently confirming that all work stopped. No Rust compiler was available during authoring.
