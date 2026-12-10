#!/bin/bash
# Runs one process of the NativeLink service. launchd starts it from the
# LaunchAgent local.nativelink-ROLE, which builds writes
# (scripts/builds/src/nativelink_service.rs), and starts it again whenever it
# exits.
#
# Usage: run.sh ROOT server                  the CAS, action cache and scheduler
#        run.sh ROOT relay LISTEN TARGET     relay.py from LISTEN to TARGET
#        run.sh ROOT worker                  the worker
#        run.sh ROOT worker --inputs         print what the worker reads at start
#
# ROOT is the service's folder on the build volume (configs, logs, stores).
# launchd runs this script through the `current` link of builds' NativeLink
# programs, and the script runs the nativelink binary and relay.py of the
# folder the link names when the process starts, so a new folder takes effect
# at each job's next start.
#
# The worker reads the installed Xcodes at start and writes them to
# ROOT/run/worker.started; builds restarts the worker when --inputs prints
# something else. Before it starts, the worker waits for ROOT/run/worker.hold,
# which builds locks while it reloads the worker, so no worker takes an action
# between the drain of the old one and the load of the new job.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd -P)
ROOT=$1 ROLE=$2

die() {
  echo "run.sh: $*" >&2
  exit 1
}

xcode_line() { # APP_DIR: "BUILD VERSION DEVELOPER_DIR"
  local plist=$1/Contents/version.plist
  echo "$(/usr/libexec/PlistBuddy -c 'Print :ProductBuildVersion' "$plist")" \
    "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")" \
    "$1/Contents/Developer"
}

worker_inputs() {
  local selected app
  selected=$(/usr/bin/xcode-select -p)
  [[ $selected == */Contents/Developer ]] ||
    die "xcode-select names $selected, not an Xcode"
  echo "xcode $(xcode_line "${selected%/Contents/Developer}")"
  for app in /Applications/Xcode*.app; do
    [ "$app/Contents/Developer" = "$selected" ] && continue
    [ -f "$app/Contents/version.plist" ] && echo "xcode $(xcode_line "$app")"
  done
}

if [ "$ROLE" = worker ] && [ "${3:-}" = --inputs ]; then
  worker_inputs
  exit
fi

mkdir -p "$ROOT/logs" "$ROOT/run"
log=$ROOT/logs/$ROLE.log
# The log restarts at 100 MB, keeping one older file.
if [ -f "$log" ] && [ "$(stat -f %z "$log")" -gt 100000000 ]; then
  mv -f "$log" "$log.1"
fi
exec >>"$log" 2>&1
echo "$(date '+%F %T') run.sh: starting the $ROLE from $HERE"
export NO_COLOR=1 RUST_LOG=warn

case $ROLE in
server)
  exec "$HERE/nativelink" "$ROOT/conf/server.json5"
  ;;
relay)
  # Not exec: in a LaunchAgent on a host, macOS's local network privacy let
  # Python reach the cable as a child of this script, and refused it when the
  # script exec'd Python. When launchd stops the job, it stops Python with
  # the rest of the job's process group.
  /usr/bin/python3 -I "$HERE/relay.py" "$3" "$4" 50051 50061
  exit
  ;;
worker)
  /usr/bin/lockf -k "$ROOT/run/worker.hold" /usr/bin/true
  inputs=$(worker_inputs)
  echo "$inputs" >"$ROOT/run/worker.started"
  NL_XCODES=$(awk '$1 == "xcode" { sub(/^xcode /, ""); print }' <<<"$inputs")
  NL_XCODE_BUILD=$(awk 'NR == 1 { print $1 }' <<<"$NL_XCODES")
  export NL_XCODES NL_XCODE_BUILD
  exec "$HERE/nativelink" "$ROOT/conf/worker.json5"
  ;;
*) die "unknown role $ROLE" ;;
esac
