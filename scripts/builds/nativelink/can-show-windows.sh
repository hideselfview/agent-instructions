#!/bin/bash
# The display worker's precondition (worker.json5.in): NativeLink runs it
# before the display worker takes each action it is offered, and the worker
# takes the action only when it exits 0. Otherwise the scheduler queues the
# action again and offers it to a worker that has room.
#
# Usage: can-show-windows.sh BUILDS LOG
#
# Runs `BUILDS host can-show-windows`, which reads this Mac's screen
# (scripts/builds/src/host_display.rs). NativeLink runs this script with an
# empty environment and drops what it prints on stderr, so the script sets
# PATH and HOME, and appends what builds says, which names why the Mac cannot
# show windows now, to LOG, the display worker's log, with the time.
builds=$1 log=$2
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
HOME=$(cd ~ && pwd -P)
export HOME
said=$("$builds" host can-show-windows 2>&1 >/dev/null)
status=$?
[ -z "$said" ] || printf '%s %s\n' "$(date '+%F %T')" "$said" >>"$log"
exit "$status"
