#!/usr/bin/env bash
# Local release gate: the same checks as .github/workflows/ci.yml (Linux job).
# ShellCheck uses a local binary or `npx shellcheck@3.1.0` (ShellCheck 0.11.0, the CI version); the extension check needs npm.
set -euo pipefail
cd "$(dirname "$0")/.."
step() { printf '\n== %s\n' "$*"; }
step fmt;        cargo fmt --all -- --check
step clippy;     cargo clippy --locked --all-targets --all-features -- -D warnings
step tests;      cargo test --locked --all-targets
step smoke;      bash tests/runner-smoke.sh
step shellcheck
if command -v shellcheck >/dev/null; then shellcheck scripts/*.sh profiles/*/helpers/*.sh tests/runner-smoke.sh
else npx -y shellcheck@3.1.0 scripts/*.sh profiles/*/helpers/*.sh tests/runner-smoke.sh; fi   # 3.1.0 bundles ShellCheck 0.11.0, as on CI
step extension;  (cd extensions && { [[ -d node_modules ]] || npm ci --no-audit --no-fund; } && npm run -s check)
step release;    cargo build --locked --release
printf '\nAll release checks passed.\n'
