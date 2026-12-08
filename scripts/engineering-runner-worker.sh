#!/usr/bin/env bash
# Engineering Core mailbox runner, protocol 2. Start it (via engineering-runner.sh or
# eng-attach.sh) in the already initialized build shell. Requires Linux, flock, setsid.
#
# Request  <run>/request   key=value lines: protocol, generation, timeout, cwd, commands
#          <run>/argv.N    one command each: NUL-terminated arguments (never eval'ed)
# Claim    rename request -> claimed (atomic; a claimed job is never replayed)
# Result   <run>/result.json  {"protocol":2,"run_id","generation","termination","exit_code","message"}
#          termination: exited | timeout | cancelled | orphaned | rejected
#          exit_code is the program's real status, or null when the runner stopped it.
umask 077
channel=${1:?Usage: engineering-runner-worker.sh SHARED_DIRECTORY [SETUP]}
mkdir -p -- "$channel" || exit 1
cd -- "$channel" || exit 1
channel=$PWD
exec 9>runner.lock
flock -n 9 || { echo 'Runner already active' >&2; exit 1; }
rm -f -- stop-request
setup=${2:-}
# shellcheck source=/dev/null # user-supplied setup script
if [[ -n "$setup" ]]; then source "$setup" || exit 1; fi
cd -- "$channel" || exit 1
set -u
# Refuse to start over a claimed job without a result: its process state is unknown.
for d in "$channel"/*/; do
  [[ -f "$d/claimed" && ! -f "$d/result" && ! -f "$d/result.json" ]] && { echo "Unresolved job: $d" >&2; exit 1; }
done
[[ ! -f stop-request ]] || exit 0
generation="$(date +%s%N)-$$"
printf '%s\n' "$generation" >generation.tmp && mv -- generation.tmp generation || exit 1
printf '2\n' >protocol.tmp && mv -- protocol.tmp protocol || exit 1
printf '%s\n' "$$" >ready
cleanup() { rm -f -- "$channel/ready" "$channel/heartbeat" "$channel/generation"; }
trap 'cleanup; exit 1' INT TERM HUP
trap cleanup EXIT

# Child: run each argv file in order from cwd; stop at the first failure with its status.
# shellcheck disable=SC2016 # expanded later by the child bash, not here
EXEC='d=$1; cd -- "$2" || exit 1; n=$3
for ((i = 0; i < n; i++)); do
  mapfile -d "" -t a <"$d/argv.$i" || exit 1
  (( ${#a[@]} > 0 )) || exit 1
  "${a[@]}" || exit $?
done'

finish() { # DIR ID TERMINATION EXIT_CODE|null MESSAGE (message: fixed text, no quotes)
  printf '{"protocol":2,"run_id":"%s","generation":"%s","termination":"%s","exit_code":%s,"message":"%s"}\n' \
    "$2" "$generation" "$3" "$4" "$5" >"$1/result.json.tmp" && mv -- "$1/result.json.tmp" "$1/result.json"
}

while :; do
  [[ ! -f stop-request ]] || exit 0
  touch heartbeat
  for d in "$channel"/*/; do
    d=${d%/}
    [[ ! -f stop-request ]] || exit 0
    [[ $d =~ /([0-9a-f]{32})$ ]] || continue
    id=${BASH_REMATCH[1]}
    [[ -f "$d/request" && ! -e "$d/claimed" ]] || continue
    # The host may withdraw an unclaimed request by the same rename; then skip it.
    mv -- "$d/request" "$d/claimed" 2>/dev/null || continue
    : >"$d/build.log"
    req_protocol='' req_generation='' req_timeout='' req_cwd='' req_commands=''
    while IFS='=' read -r k v; do
      case $k in
        protocol) req_protocol=$v ;; generation) req_generation=$v ;; timeout) req_timeout=$v ;;
        cwd) req_cwd=$v ;; commands) req_commands=$v ;;
      esac
    done <"$d/claimed"
    if [[ $req_protocol != 2 ]]; then finish "$d" "$id" rejected null 'unsupported protocol version'; continue; fi
    if [[ $req_generation != "$generation" ]]; then finish "$d" "$id" rejected null 'runner generation mismatch'; continue; fi
    if ! [[ $req_timeout =~ ^[0-9]+$ && $req_commands =~ ^[0-9]+$ ]] || (( req_timeout == 0 || req_commands == 0 )); then
      finish "$d" "$id" rejected null 'malformed request'; continue
    fi
    if [[ ! -d $req_cwd ]]; then finish "$d" "$id" rejected null 'working directory not found in the runner'; continue; fi
    if [[ -f "$d/cancel" ]]; then finish "$d" "$id" cancelled null 'cancelled before start'; continue; fi
    # setsid isolates the process group; no interactive stdin.
    setsid bash -c "$EXEC" eng-exec "$d" "$req_cwd" "$req_commands" </dev/null >"$d/build.log" 2>&1 9>&- &
    pid=$!
    start=$SECONDS
    reason=exited
    while kill -0 "$pid" 2>/dev/null; do
      touch heartbeat
      if [[ -f "$d/cancel" ]] || (( SECONDS - start >= req_timeout )); then
        reason='timeout'; [[ -f "$d/cancel" ]] && reason='cancelled'
        kill -TERM -- "-$pid" 2>/dev/null || true
        for _ in {1..20}; do kill -0 -- "-$pid" 2>/dev/null || break; sleep .1; done
        kill -KILL -- "-$pid" 2>/dev/null || true
        break
      fi
      sleep .1
    done
    wait "$pid"; rc=$?
    for _ in {1..10}; do kill -0 -- "-$pid" 2>/dev/null || break; sleep .1; done
    if kill -0 -- "-$pid" 2>/dev/null; then
      # Unknown process state blocks further jobs until inspected.
      finish "$d" "$id" orphaned "$rc" 'process group still alive after the command ended' || exit 1
      exit 1
    fi
    if [[ $reason == exited ]]; then finish "$d" "$id" exited "$rc" '' || exit 1
    else finish "$d" "$id" "$reason" null '' || exit 1; fi
  done
  sleep .2
done
