#!/usr/bin/env bash
# Engineering Core attach helper. Run it inside the shell where the build environment is
# already initialized (for example after `source build/envsetup.sh && lunch ...`).
# It (re)starts a detached mailbox runner that inherits this shell's exported variables,
# answers the host challenge and returns; this shell stays usable.
# Aliases, shell functions and unexported variables are NOT inherited.
set -eu
umask 077
mailbox=${1:?Usage: bash eng-attach.sh MAILBOX}
cd -- "$mailbox"
mailbox=$(pwd -P)
base=$(cd -- "$(dirname -- "$0")" && pwd -P)
# shellcheck disable=SC2016 # literal command name in the message
[[ -s challenge ]] || { echo 'No pending attach challenge; run `eng env attach NAME` on the host first.' >&2; exit 1; }
rm -f -- attach-response attach-response.tmp
# Attaching binds the runner to THIS shell: replace any runner that is already running.
if ! bash "$base/engineering-runner.sh" stop "$mailbox"; then
  echo 'The current runner is still executing a task; wait for it to finish (eng status latest) and run this again.' >&2
  exit 1
fi
bash "$base/engineering-runner.sh" start "$mailbox"
for _ in $(seq 100); do [[ -s ready && -s generation ]] && break; sleep .1; done
[[ -s ready && -s generation ]] || { echo "Runner not ready; inspect $mailbox/runner.log" >&2; exit 1; }
generation=$(cat generation)
printf '%s %s %s\n' "$(cat challenge)" "$(cat ready)" "$generation" >attach-response.tmp
mv -- attach-response.tmp attach-response
echo "Engineering Core runner attached (pid $(cat ready), protocol $(cat protocol 2>/dev/null || echo 1), generation $generation)."
echo 'This shell remains usable. Do not run overlapping manual builds while tasks are active.'
