#!/bin/bash
# The NativeLink worker runs each action as `action-entry.sh COMMAND...`.
#
# 1. Gives the action the Xcode that Bazel's local runner would give it. A
#    remote action carries XCODE_VERSION_OVERRIDE, APPLE_SDK_PLATFORM and
#    APPLE_SDK_VERSION_OVERRIDE but no DEVELOPER_DIR or SDKROOT, and the
#    worker's environment is not part of the action's cache key, so every
#    worker must set both the same way for every action, or a wrong result
#    enters the shared cache. DEVELOPER_DIR is the installed Xcode whose build
#    (or, with no build, version) XCODE_VERSION_OVERRIDE names, else the one
#    xcode-select names; SDKROOT is that Xcode's SDK for the platform and
#    version. When the action names an Xcode or SDK that is not installed, the
#    action fails here instead of running against another one.
# 2. Runs the command at nice 5, so the sessions on the Mac keep their
#    cores. The person's builds go first only in the scheduler's queue
#    (Bazel's --remote_execution_priority); a platform property for them
#    would be part of every action's cache key and split the cache.
#
# NL_XCODES comes from run.sh: one line per installed Xcode, "BUILD
# VERSION DEVELOPER_DIR", the xcode-select one first.
fail() {
  echo "action-entry.sh on ${NL_WORKER:-?}: $*" >&2
  exit 1
}

# 27.2 and 27.2.0 name the same Xcode.
three_part() {
  local v=$1
  while [[ $v != *.*.* ]]; do v=$v.0; done
  echo "$v"
}

developer_dir() {
  local want=${XCODE_VERSION_OVERRIDE:-} build version b v d
  if [ -z "$want" ]; then
    read -r b v d <<<"$NL_XCODES"
    echo "$d"
    return
  fi
  # Bazel writes VERSION or VERSION.BUILD, e.g. 27.2.0.27B52.
  build=${want##*.}
  if [[ $build == *[A-Za-z]* ]]; then
    version=${want%.*}
  else
    build=
    version=$want
  fi
  while read -r b v d; do
    if [ -n "$build" ]; then
      [ "$b" = "$build" ] && echo "$d" && return
    elif [ "$(three_part "$v")" = "$(three_part "$version")" ]; then
      echo "$d"
      return
    fi
  done <<<"$NL_XCODES"
  return 1
}

[ -n "${NL_XCODES:-}" ] || fail "NL_XCODES is empty: the worker found no Xcode"
if [ -z "${DEVELOPER_DIR:-}" ]; then
  DEVELOPER_DIR=$(developer_dir) ||
    fail "no installed Xcode matches XCODE_VERSION_OVERRIDE=$XCODE_VERSION_OVERRIDE"
  export DEVELOPER_DIR
fi
if [ -z "${SDKROOT:-}" ] && [ -n "${APPLE_SDK_PLATFORM:-}" ]; then
  SDKROOT=$DEVELOPER_DIR/Platforms/$APPLE_SDK_PLATFORM.platform/Developer/SDKs/$APPLE_SDK_PLATFORM${APPLE_SDK_VERSION_OVERRIDE:-}.sdk
  [ -d "$SDKROOT" ] || fail "no SDK at $SDKROOT"
  export SDKROOT
fi

unset NL_XCODES
# exec keeps the command in this process, so the worker's kill on a timeout
# reaches it.
exec /usr/bin/nice -n 5 "$@"
