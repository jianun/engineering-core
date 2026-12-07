# v1.3.7 — user-validated v1.3.6 baseline

The supplied engineering-core.zip is the baseline. The v1.3.6-to-v1.3.7 delta was applied only to files unchanged in the supplied baseline; no merge conflicts were found. The supplied advanced_model.rs, model.rs and trust.rs are retained byte-for-byte. The first two differ primarily in formatting; trust.rs permits an existing directory and sets mode 0700 rather than rejecting writable mode bits. Review this trust policy before production deployment.

Cargo.lock is retained with only the root package version updated to 1.3.7. No dependency changes. Git history and generated target files are excluded from the distribution. CI uses locked dependency resolution. A CLI diagnostic regression test was added.

Verification in packaging environment: Bash syntax and runner smoke test passed. Rust/Cargo and Docker are unavailable; Rust compilation, regression tests and real Docker/Pi integration are not verified. The baseline's successful compilation was reported by the user, not reproduced here. Existing candidate limitations remain (no authenticated runner registration, automatic setup invalidation or path mapping; exported environment only). Some validation errors remain plain text.

Run `cargo test --locked --all-targets`, `cargo build --locked --release`, and `bash tests/runner-smoke.sh` before installation. Use `cargo install --locked --path . --force` after tests pass.
