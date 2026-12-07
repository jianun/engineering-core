#!/usr/bin/env bash
# Superseded in 1.4 by managed AGENTS blocks; kept for compatibility.
set -eu
project=${1:-$PWD}
exec "${ENG_BIN:-eng}" --project "$project" agents install
