#!/usr/bin/env bash
set -euo pipefail
base=$(cd "$(dirname "$0")/../scripts" && pwd)
d=$(mktemp -d); trap 'bash "$base/engineering-runner.sh" stop "$d" >/dev/null || true; rm -rf "$d"' EXIT
printf 'sleep 2\nexport TEST_SDK=ready\necho initialized >> "%s/setup-count"\n' "$d" > "$d/setup.sh"
bash "$base/engineering-runner.sh" start "$d" "$d/setup.sh"
for i in {1..50}; do [[ -f "$d/ready" ]] && break; sleep .1; done
[[ -f "$d/ready" ]]
for id in 00000000000000000000000000000001 00000000000000000000000000000002; do
 mkdir "$d/$id"; printf '[[ $TEST_SDK == ready ]] || exit 9\necho success\nexit 7\n' > "$d/$id/command.sh"; echo 10 > "$d/$id/timeout"; touch "$d/$id/request"
 for i in {1..100}; do [[ -f "$d/$id/result" ]] && break; sleep .1; done
 [[ $(cat "$d/$id/result") == 7 ]]; grep -q success "$d/$id/build.log"
done
[[ $(wc -l < "$d/setup-count") == 1 ]]
bash "$base/engineering-runner.sh" stop "$d"
echo PASS
