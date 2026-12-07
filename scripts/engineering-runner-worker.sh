#!/usr/bin/env bash
# Start in the already initialized SDK shell. Requires Linux, flock, setsid.
umask 077
channel=${1:?Usage: bash tmux-runner.sh SHARED_DIRECTORY}
mkdir -p -- "$channel" || exit 1
cd -- "$channel" || exit 1
channel=$PWD
exec 9>runner.lock
flock -n 9 || { echo 'Runner already active' >&2; exit 1; }
rm -f -- stop-request
setup=${2:-}
if [[ -n "$setup" ]]; then source "$setup" || exit 1; fi
cd -- "$channel" || exit 1
set -u
# Refuse replay of a previously claimed but unresolved job.
for d in "$channel"/*/; do
  [[ -f "$d/claimed" && ! -f "$d/result" ]] && { echo "Unresolved job: $d" >&2; exit 1; }
done
[[ ! -f stop-request ]] || exit 0
printf '%s\n' "$$" >ready
trap 'rm -f -- "$channel/ready" "$channel/heartbeat"; exit 1' INT TERM HUP
trap 'rm -f -- "$channel/ready" "$channel/heartbeat"' EXIT
while :; do
  [[ ! -f stop-request ]] || exit 0
  touch heartbeat
  for d in "$channel"/*/; do
    [[ ! -f stop-request ]] || exit 0
    [[ -f "$d/request" && ! -f "$d/claimed" && ! -f "$d/result" ]] || continue
    [[ ${d%/} =~ /[0-9a-f]{32}$ ]] || continue
    touch "$d/claimed" || exit 1
    : >"$d/build.log"
    if [[ -f "$d/cancel" ]]; then rc=130
    else
      # setsid isolates the process group; no interactive stdin.
      setsid bash "$d/command.sh" </dev/null >"$d/build.log" 2>&1 9>&- &
      pid=$!
      start=$SECONDS
      limit=$(cat "$d/timeout")
      [[ $limit =~ ^[0-9]+$ ]] || exit 1
      rc=0
      while kill -0 "$pid" 2>/dev/null; do
        touch heartbeat
        if [[ -f "$d/cancel" ]] || (( SECONDS-start >= limit )); then
          rc=124; [[ -f "$d/cancel" ]] && rc=130
          kill -TERM -- "-$pid" 2>/dev/null || true
          sleep 2
          kill -KILL -- "-$pid" 2>/dev/null || true
          break
        fi
        sleep .1
      done
      wait "$pid"; actual=$?
      (( rc != 0 )) || rc=$actual
      if kill -0 -- "-$pid" 2>/dev/null; then rc=125; fi
    fi
    printf '%s\n' "$rc" >"$d/result.tmp" && mv -- "$d/result.tmp" "$d/result" || exit 1
    # Unknown process state blocks further jobs until inspected.
    (( rc != 125 )) || exit 1
  done
  sleep .2
done
