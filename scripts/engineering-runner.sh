#!/usr/bin/env bash
set -eu
umask 077
base=$(cd -- "$(dirname -- "$0")" && pwd)
action=${1:?Usage: engineering-runner.sh start|stop|restart|status|logs|foreground MAILBOX}
case "$action" in start|stop|restart|status|logs|foreground) channel=${2:?Missing mailbox};; *) channel=$action; action=foreground;; esac
setup=${3:-}
mkdir -p -- "$channel"; channel=$(cd -- "$channel" && pwd -P)
exec 8>"$channel/control.lock"
flock -x 8
active(){ ! flock -n "$channel/runner.lock" true; }
start(){
 if active; then echo 'Runner already active'; return 0; fi
 rm -f -- "$channel/ready" "$channel/heartbeat"
 nohup bash "$base/engineering-runner-worker.sh" "$channel" "$setup" </dev/null >>"$channel/runner.log" 2>&1 8>&- &
 for ((i=0;i<10;i++)); do if active && [[ -f "$channel/ready" ]]; then echo 'Runner started'; return 0; fi; sleep .1; done
 if active; then echo 'Runner initializing; check status or logs'; return 0; fi
 echo 'Runner failed; inspect runner.log' >&2; return 1
}
stop(){
 if ! active; then echo 'Runner not active'; return 0; fi
 touch "$channel/stop-request"
 for ((i=0;i<100;i++)); do if ! active; then echo 'Runner stopped'; return 0; fi; sleep .1; done
 echo 'Runner still active; current task may be running. Stop is pending.' >&2; return 1
}
case "$action" in
 start) start;; stop) stop;; restart) stop && start;;
 status) if active; then if [[ -f "$channel/ready" ]]; then echo 'Runner ready'; else echo 'Runner initializing'; fi; cat "$channel/ready" 2>/dev/null || true; else echo 'Runner inactive'; exit 1; fi;;
 logs) tail -n 100 "$channel/runner.log";;
 foreground) flock -u 8; exec bash "$base/engineering-runner-worker.sh" "$channel" "$setup" 8>&-;;
esac
