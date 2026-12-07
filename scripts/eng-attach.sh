#!/usr/bin/env bash
# Engineering Core attach helper. Run it inside the shell where the SDK is
# already initialized (for example after `source build/envsetup.sh; lunch ...`).
# It starts a detached mailbox runner that inherits this shell's exported
# variables, answers the host challenge and returns; this shell stays usable.
# Aliases, shell functions and unexported variables are NOT inherited.
set -eu
umask 077
mailbox=${1:?Usage: bash eng-attach.sh MAILBOX}
cd -- "$mailbox"
mailbox=$(pwd -P)
base=$(cd -- "$(dirname -- "$0")" && pwd -P)
[[ -s challenge ]] || { echo 'No pending attach challenge; run `eng env attach NAME` on the host first.' >&2; exit 1; }
rm -f -- attach-response attach-response.tmp
bash "$base/engineering-runner.sh" start "$mailbox"
for _ in $(seq 100); do [[ -s ready ]] && break; sleep .1; done
[[ -s ready ]] || { echo "Runner not ready; inspect $mailbox/runner.log" >&2; exit 1; }
generation="$(date +%s)-$$"
printf '%s %s %s\n' "$(cat challenge)" "$(cat ready)" "$generation" >attach-response.tmp
mv -- attach-response.tmp attach-response
echo "Engineering Core runner attached (pid $(cat ready), generation $generation)."
echo 'This shell remains usable. Do not run overlapping manual builds while tasks are active.'
