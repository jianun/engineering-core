#!/usr/bin/env bash
# Runner protocol v2 smoke test (no Docker). Exercises the real runner scripts.
set -euo pipefail
base=$(cd "$(dirname "$0")/../scripts" && pwd)
d=$(mktemp -d); trap 'bash "$base/engineering-runner.sh" stop "$d" >/dev/null || true; rm -rf "$d"' EXIT
printf 'sleep 1\nexport TEST_SDK=ready\necho initialized >> "%s/setup-count"\n' "$d" > "$d/setup.sh"
bash "$base/engineering-runner.sh" start "$d" "$d/setup.sh"
for _ in {1..100}; do [[ -s "$d/ready" && -s "$d/generation" ]] && break; sleep .1; done
[[ $(cat "$d/protocol") == 2 ]]
gen=$(cat "$d/generation")
n=0
# submit ID TIMEOUT GENERATION CWD -- CMD1 ... [--next CMD2 ...]
submit() {
  local id=$1 timeout=$2 g=$3 cwd=$4; shift 5
  mkdir "$d/$id"; local i=0; : > "$d/$id/argv.0"
  for a in "$@"; do
    if [[ $a == --next ]]; then i=$((i+1)); : > "$d/$id/argv.$i"; continue; fi
    printf '%s\0' "$a" >> "$d/$id/argv.$i"
  done
  printf 'protocol=2\ngeneration=%s\ntimeout=%s\ncwd=%s\ncommands=%s\n' "$g" "$timeout" "$cwd" $((i+1)) > "$d/$id/request.tmp"
  mv "$d/$id/request.tmp" "$d/$id/request"
}
result() { for _ in {1..200}; do [[ -f "$d/$1/result.json" ]] && break; sleep .1; done; cat "$d/$1/result.json"; }
expect() { # ID TERMINATION EXIT_CODE
  local r; r=$(result "$1")
  [[ $r == *"\"termination\":\"$2\""* && $r == *"\"exit_code\":$3,"* && $r == *"\"generation\":\"$gen\""* ]] || { echo "FAIL $1: expected $2/$3, got $r" >&2; exit 1; }
  n=$((n+1))
}
id() { printf '%032x' "$1"; }

# Exported setup survives; setup ran once for several jobs; real exit status is reported.
# shellcheck disable=SC2016 # $TEST_SDK must be expanded by the child shell, not here
for k in 1 2; do submit "$(id $k)" 10 "$gen" "$d" -- bash -c '[[ $TEST_SDK == ready ]] || exit 9; echo success; exit 7'; expect "$(id $k)" exited 7; done
grep -q success "$d/$(id 1)/build.log"
[[ $(wc -l < "$d/setup-count") == 1 ]]
# Genuine 124/125/130 are program results, not controller outcomes (protocol v1 bug).
for c in 124 125 130; do submit "$(id $((100+c)))" 10 "$gen" "$d" -- bash -c "exit $c"; expect "$(id $((100+c)))" exited "$c"; done
# argv is passed literally: no eval, no expansion, quotes preserved.
# shellcheck disable=SC2016 # literal $HOME must reach the command unexpanded
submit "$(id 3)" 10 "$gen" "$d" -- printf '%s|' 'a b' '$HOME' "it's" '*'; expect "$(id 3)" exited 0
[[ $(cat "$d/$(id 3)/build.log") == "a b|\$HOME|it's|*|" ]]
# Several commands run in order from cwd and stop at the first failure.
mkdir "$d/work"
submit "$(id 4)" 10 "$gen" "$d/work" -- touch first --next false --next touch never; expect "$(id 4)" exited 1
[[ -f "$d/work/first" && ! -e "$d/work/never" ]]
# Timeout and cancellation are runner outcomes with no exit code.
submit "$(id 5)" 1 "$gen" "$d" -- sleep 30; expect "$(id 5)" timeout null
submit "$(id 6)" 30 "$gen" "$d" -- sleep 30; sleep 1; touch "$d/$(id 6)/cancel"; expect "$(id 6)" cancelled null
# A request for another runner generation is rejected and never executed.
submit "$(id 7)" 10 "stale-generation" "$d" -- touch "$d/must-not-exist"; expect "$(id 7)" rejected null
[[ ! -e "$d/must-not-exist" ]]
# Missing working directory is rejected before anything runs.
submit "$(id 8)" 10 "$gen" "$d/nope" -- true; expect "$(id 8)" rejected null
# A claimed job is never replayed: request was renamed to claimed.
[[ ! -e "$d/$(id 1)/request" && -f "$d/$(id 1)/claimed" ]]
bash "$base/engineering-runner.sh" stop "$d"
[[ ! -e "$d/generation" ]]
echo "PASS ($n results checked)"
