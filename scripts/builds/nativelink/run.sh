#!/bin/bash
# Runs one process of the NativeLink service. launchd starts it from the
# LaunchAgent local.nativelink-ROLE, which install.sh writes, and starts it
# again whenever it exits.
#
# Usage: run.sh server this-mac        the CAS, action cache and scheduler
#        run.sh relay HOST             relay.py between the cable and 127.0.0.1
#        run.sh worker HOST            the worker
#        run.sh worker HOST --inputs   print what the worker reads at start
#
# The worker reads at start the simulator count in ROOT/simulators-HOST and
# the installed Xcodes. It writes what it read to ROOT/run/worker.started, and
# install.sh restarts the worker when --inputs prints something else.
set -euo pipefail
ROOT=/Volumes/Builds/nativelink
CABLE_THIS_MAC=10.77.0.1
ROLE=$1 HOST=$2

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
  local sims selected app
  sims=$(tr -d '[:space:]' <"$ROOT/simulators-$HOST") ||
    die "cannot read $ROOT/simulators-$HOST"
  [[ $sims =~ ^[0-9]+$ ]] || die "$ROOT/simulators-$HOST holds '$sims', not a count"
  selected=$(/usr/bin/xcode-select -p)
  [[ $selected == */Contents/Developer ]] ||
    die "xcode-select names $selected, not an Xcode"
  echo "simulators $sims"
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
echo "$(date '+%F %T') run.sh: starting the $ROLE of $HOST"
export NO_COLOR=1 RUST_LOG=warn

case $ROLE in
server)
  exec "$ROOT/bin/nativelink" "$ROOT/conf/server.json5"
  ;;
relay)
  case $HOST in
  this-mac) listen=$CABLE_THIS_MAC target=127.0.0.1 ;;
  *) listen=127.0.0.1 target=$CABLE_THIS_MAC ;;
  esac
  # Not exec: in a LaunchAgent on m1, macOS's local network privacy let
  # Python reach the cable as a child of this script, and refused it when the
  # script exec'd Python. When launchd stops the job, it stops Python with
  # the rest of the job's process group.
  /usr/bin/python3 -I "$ROOT/bin/relay.py" "$listen" "$target" 50051 50061
  exit
  ;;
worker)
  inputs=$(worker_inputs)
  echo "$inputs" >"$ROOT/run/worker.started"
  NL_SIMULATORS=$(awk '$1 == "simulators" { print $2 }' <<<"$inputs")
  NL_XCODES=$(awk '$1 == "xcode" { sub(/^xcode /, ""); print }' <<<"$inputs")
  NL_XCODE_BUILD=$(awk 'NR == 1 { print $1 }' <<<"$NL_XCODES")
  export NL_SIMULATORS NL_XCODES NL_XCODE_BUILD
  exec "$ROOT/bin/nativelink" "$ROOT/conf/worker.json5"
  ;;
*) die "unknown role $ROLE" ;;
esac
