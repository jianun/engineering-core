#!/usr/bin/env bash
# eng-device-test.sh - run a native Android test binary on an adb device and exit with
# its real status. Part of the Engineering Core "android" profile.
#
# Install and stage it once:
#   eng setup --profile android      # puts it in ~/.config/engineering-core/helpers/
#   eng env stage NAME               # copies it into the environment (also done by attach)
# Use it as a test task:
#   eng init --build-cmd 'mm my.unittests' --test-cmd 'helper:eng-device-test.sh my.unittests'
#
# Usage: eng-device-test.sh TARGET_OR_PATH [-- TEST_ARGS...]
#   TARGET_OR_PATH  test module name (looked up as
#                   $ANDROID_PRODUCT_OUT/testcases/NAME/ARCH/NAME) or the path of a binary
# Environment:
#   ANDROID_SERIAL       device serial; a host:port serial is `adb connect`ed first
#   ANDROID_PRODUCT_OUT  build output (set by lunch)
#   ENG_DEVICE_DIR       directory on the device (default /data/local/tmp/eng-device-test)
#   ENG_DEVICE_WAIT      seconds to wait for the device (default 30)
# Exit status: the test binary's own status (0 = passed).
#   69  the device is unavailable (no adb, no device, connection lost during the run):
#       Engineering Core reports "blocked", not a code failure
#   2   usage error, or the test binary has not been built
set -u

EX_UNAVAILABLE=69
die() { echo "eng-device-test: $*" >&2; exit 2; }
unavailable() { echo "eng-device-test: device unavailable: $*" >&2; exit "$EX_UNAVAILABLE"; }
quote() { printf "'%s'" "${1//\'/\'\\\'\'}"; }

[[ $# -ge 1 ]] || die "usage: eng-device-test.sh TARGET_OR_PATH [-- TEST_ARGS...]"
target=$1
shift
[[ ${1:-} == -- ]] && shift
test_args=("$@")

command -v adb >/dev/null 2>&1 || unavailable "adb is not on PATH"
serial=${ANDROID_SERIAL:-}
adb_cmd=(adb)
[[ -n $serial ]] && adb_cmd=(adb -s "$serial")

# A network device (host:port) must be connected; harmless when it already is.
if [[ $serial == *:* ]]; then
  timeout 20 adb connect "$serial" >/dev/null 2>&1 || true
fi
wait=${ENG_DEVICE_WAIT:-30}
state=$(timeout "$wait" "${adb_cmd[@]}" wait-for-device get-state 2>/dev/null | tr -d '\r')
[[ $state == device ]] || unavailable "adb reports '${state:-no response}' for ${serial:-the default device} after ${wait}s"

# Pick the binary that matches the device's architecture.
abi=$("${adb_cmd[@]}" shell getprop ro.product.cpu.abi 2>/dev/null | tr -d '\r\n')
case $abi in
  arm64*) archs=(arm64 arm) ;;
  arm*) archs=(arm arm64) ;;
  x86_64*) archs=(x86_64 x86) ;;
  x86*) archs=(x86 x86_64) ;;
  *) archs=(arm64 arm x86_64 x86) ;;
esac
if [[ $target == */* ]]; then
  bin=$target
  name=$(basename "$target")
else
  name=$target
  out=${ANDROID_PRODUCT_OUT:-}
  [[ -n $out ]] || die "ANDROID_PRODUCT_OUT is not set (run lunch in the runner shell, then eng env attach again)"
  bin=""
  for a in "${archs[@]}"; do
    if [[ -f $out/testcases/$name/$a/$name ]]; then bin=$out/testcases/$name/$a/$name; break; fi
  done
  [[ -n $bin ]] || die "no test binary for $name under $out/testcases/$name (run the build first)"
fi
[[ -f $bin ]] || die "test binary $bin not found (run the build first)"

dir=${ENG_DEVICE_DIR:-/data/local/tmp/eng-device-test}
log=$(mktemp)
# shellcheck disable=SC2329 # invoked by the EXIT trap below
cleanup() {
  rm -f "$log"
  "${adb_cmd[@]}" shell "rm -rf $(quote "$dir/$name")" >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "[eng-device-test] ${serial:-default device} (${abi:-unknown abi}): $name"
"${adb_cmd[@]}" shell "mkdir -p $(quote "$dir")" >/dev/null 2>&1 || unavailable "cannot create $dir on the device"
"${adb_cmd[@]}" push "$bin" "$dir/$name" >/dev/null 2>&1 || unavailable "adb push of $name failed"
"${adb_cmd[@]}" shell "chmod 755 $(quote "$dir/$name")" >/dev/null 2>&1 || unavailable "chmod on the device failed"

args=""
for a in ${test_args[@]+"${test_args[@]}"}; do args+=" $(quote "$a")"; done
# The test's status travels in-band: it survives older adb versions that drop it.
"${adb_cmd[@]}" shell "cd $(quote "$dir") && ./$(quote "$name")$args; echo __ENG_EXIT:\$?" 2>&1 \
  | tee "$log" | sed -u -e 's/\r$//' -e '/^__ENG_EXIT:[0-9]*$/d'

code=$(tr -d '\r' <"$log" | sed -n 's/^__ENG_EXIT:\([0-9][0-9]*\)$/\1/p' | tail -1)
[[ -n $code ]] || unavailable "connection lost before the test reported its exit status"
exit "$code"
