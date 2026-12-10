#!/bin/bash
# Installs and starts the NativeLink service that runs bae's Bazel actions.
#
# Usage: install.sh this-mac   on this Mac: its server, relay and worker
#        install.sh m1         from this Mac: m1's relay and worker, over ssh
#
# Each Mac runs a worker and a relay; this Mac also runs the server (CAS,
# action cache and scheduler), which listens on 127.0.0.1. The relay carries
# m1's connections between the cable and 127.0.0.1 (relay.py says why). Each
# runs as a LaunchAgent, local.nativelink-<role>, in the logged-in desktop
# session (gui/<uid>), so actions can use the window server and the
# simulators. Everything else is under /Volumes/Builds/nativelink:
#   bin/        the NativeLink binary and this folder's scripts
#   conf/       the configs
#   logs/       each process's log
#   run/        worker.started: what the worker read when it started
#   server/     the server's CAS and action cache (this Mac)
#   worker/     the worker's input cache and its actions' folders
#   simulators-<host>  how many simulators the worker's actions may use at
#               once; install.sh writes it once, the person edits it, and the
#               next install.sh restarts the worker to read it
#
# Running it again changes only the files that differ and restarts only the
# agents whose files or inputs changed.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=release.sh
. "$HERE/release.sh"
ROOT=/Volumes/Builds/nativelink
M1_SSH=dmitry@10.77.0.2

GIB=1073741824
# The caps fit a build volume with about 78 GiB free: the server's CAS and
# action cache and this Mac's worker cache take 41 GiB when full, which leaves
# the 30 GiB that must stay free and a few GiB for the agents' Bazel output
# folders.
CAS_MAX_BYTES=$((30 * GIB))
CAS_EVICT_BYTES=$((3 * GIB))
# Action results are about a kilobyte each.
AC_MAX_BYTES=$((1 * GIB))
WORKER_CAS_MAX_BYTES=$((10 * GIB))
WORKER_CAS_EVICT_BYTES=$((1 * GIB))

die() {
  echo "install.sh: $*" >&2
  exit 1
}

host=${1:-}
case $host in
this-mac)
  # 12 of 14 cores; the agents' sessions keep the rest.
  slots=12 display=1 simulators=1
  ;;
m1)
  # 9 of 10 cores.
  slots=9 display=0 simulators=0
  ;;
*) die "usage: install.sh this-mac|m1" ;;
esac

# From this Mac, m1's install copies this folder to m1 and runs there.
if [ "$host" = m1 ] && [ "${2:-}" != --here ]; then
  echo "== m1: copying the installer to $ROOT/installer"
  tar -C "$HERE" -cf - . | ssh "$M1_SSH" "rm -rf $ROOT/installer.new &&
    mkdir -p $ROOT/installer.new && tar -C $ROOT/installer.new -xf - &&
    rm -rf $ROOT/installer && mv $ROOT/installer.new $ROOT/installer"
  exec ssh "$M1_SSH" "$ROOT/installer/install.sh m1 --here"
fi

uid=$(id -u)
mkdir -p "$ROOT"/{bin,conf,logs,run,dl,worker}
[ "$host" = this-mac ] && mkdir -p "$ROOT/server"
stage=$(mktemp -d "$ROOT/run/install.XXXXXX")
trap 'rm -rf "$stage"' EXIT

sha_is() { # FILE SHA256
  [ -f "$1" ] && [ "$(shasum -a 256 "$1" | cut -d' ' -f1)" = "$2" ]
}

# put SOURCE DEST MODE: installs SOURCE at DEST when they differ; returns 0
# when it changed DEST.
put() {
  if cmp -s "$1" "$2"; then return 1; fi
  install -m "$3" "$1" "$2.new"
  mv -f "$2.new" "$2"
  echo "   wrote $2"
}

render() { # TEMPLATE: the template with this host's values
  sed -e "s|@ROOT@|$ROOT|g" -e "s|@HOST@|$host|g" \
    -e "s|@SLOTS@|$slots|g" -e "s|@DISPLAY@|$display|g" \
    -e "s|@CAS_MAX_BYTES@|$CAS_MAX_BYTES|g" -e "s|@CAS_EVICT_BYTES@|$CAS_EVICT_BYTES|g" \
    -e "s|@AC_MAX_BYTES@|$AC_MAX_BYTES|g" \
    -e "s|@WORKER_CAS_MAX_BYTES@|$WORKER_CAS_MAX_BYTES|g" \
    -e "s|@WORKER_CAS_EVICT_BYTES@|$WORKER_CAS_EVICT_BYTES|g" "$HERE/$1"
}

echo "== $host: NativeLink $NATIVELINK_VERSION"
server_changed=0 worker_changed=0 relay_changed=0

# The binary.
binary=$ROOT/bin/nativelink-$NATIVELINK_VERSION
if ! sha_is "$binary" "$NATIVELINK_BINARY_SHA256"; then
  tarball=$ROOT/dl/${NATIVELINK_URL##*/}
  if ! sha_is "$tarball" "$NATIVELINK_TARBALL_SHA256"; then
    echo "   downloading $NATIVELINK_URL"
    curl -fsSL --retry 3 -o "$tarball.part" "$NATIVELINK_URL"
    mv -f "$tarball.part" "$tarball"
    sha_is "$tarball" "$NATIVELINK_TARBALL_SHA256" ||
      die "$tarball does not have the sha256 in release.sh"
  fi
  tar -C "$stage" -xzf "$tarball" nativelink
  sha_is "$stage/nativelink" "$NATIVELINK_BINARY_SHA256" ||
    die "the nativelink in $tarball does not have the sha256 in release.sh"
  install -m 755 "$stage/nativelink" "$binary"
  echo "   wrote $binary"
fi
if [ "$(readlink "$ROOT/bin/nativelink" || true)" != "${binary##*/}" ]; then
  ln -sfn "${binary##*/}" "$ROOT/bin/nativelink"
  echo "   linked $ROOT/bin/nativelink to ${binary##*/}"
  server_changed=1 worker_changed=1
fi
put "$HERE/run.sh" "$ROOT/bin/run.sh" 755 && server_changed=1 worker_changed=1 relay_changed=1
put "$HERE/relay.py" "$ROOT/bin/relay.py" 644 && relay_changed=1

# The action entrypoint: read per action, so changing it restarts nothing.
put "$HERE/action-entry.sh" "$ROOT/bin/action-entry.sh" 755 || true

# The server, on this Mac.
if [ "$host" = this-mac ]; then
  render server.json5.in >"$stage/server.json5"
  put "$stage/server.json5" "$ROOT/conf/server.json5" 644 && server_changed=1
fi

# The worker.
[ -f "$ROOT/simulators-$host" ] || {
  echo "$simulators" >"$ROOT/simulators-$host"
  echo "   wrote $ROOT/simulators-$host ($simulators)"
}
render worker.json5.in >"$stage/worker.json5"
put "$stage/worker.json5" "$ROOT/conf/worker.json5" 644 && worker_changed=1
inputs=$("$ROOT/bin/run.sh" worker "$host" --inputs)
if ! [ "$inputs" = "$(cat "$ROOT/run/worker.started" 2>/dev/null)" ]; then
  echo "   the worker's simulator count or Xcodes differ from its start"
  worker_changed=1
fi

loaded() { launchctl print "gui/$uid/$1" >/dev/null 2>&1; }

# apply ROLE CHANGED: loads the role's agent, or reloads or restarts it when
# its plist or its files changed.
apply() {
  local label=local.nativelink-$1 changed=$2
  local path=$HOME/Library/LaunchAgents/$label.plist
  render agent.plist.in | sed "s|@ROLE@|$1|g" >"$stage/$label.plist"
  plutil -lint -s "$stage/$label.plist"
  if put "$stage/$label.plist" "$path" 644 && loaded "$label"; then
    launchctl bootout "gui/$uid/$label" || true
    for _ in $(seq 40); do
      loaded "$label" || break
      sleep 0.25
    done
  fi
  if ! loaded "$label"; then
    launchctl bootstrap "gui/$uid" "$path"
    echo "   started $label"
  elif [ "$changed" = 1 ]; then
    launchctl kickstart -k "gui/$uid/$label"
    echo "   restarted $label"
  else
    echo "   $label unchanged"
  fi
}

[ "$host" = this-mac ] && apply server "$server_changed"
apply relay "$relay_changed"
apply worker "$worker_changed"
