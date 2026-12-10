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
# 2. Waits while the Mac's memory pressure is above normal, checking every
#    second, so a Mac that is short of memory finishes the actions it runs
#    instead of compressing and swapping for more of them.
# 3. Holds the action to the cores it asked for (its cpu_count, 1 when it
#    names none): a jobserver FIFO of the action's own holds one token for
#    each core but the first, and MAKEFLAGS and CARGO_MAKEFLAGS name it, so
#    rustc's code generation threads, cargo build scripts and make take a
#    token for each thread beyond their first. RUST_TEST_THREADS is the same
#    count. The FIFO is in the action's folder, which the worker deletes with
#    the action, so a killed action takes its tokens with it. swift-frontend,
#    clang and ld read no jobserver.
# 4. Runs the command at nice 5, so the sessions on the Mac keep their
#    cores. The person's builds go first only in the scheduler's queue
#    (Bazel's --remote_execution_priority); a platform property for them
#    would be part of every action's cache key and split the cache.
# 5. Appends a line for the action to NL_LOGS/actions.log: its tool and
#    output, the cpu_count it asked for, the memory pressure at its start and
#    how long it waited, its wall time, the CPU time of its processes, its
#    peak memory footprint (from action-footprint.py, for an action that ran
#    a second or more) and its exit status. action-summary.py sums the log.
#
# Nothing here changes an action's outputs, and the environment is no part
# of an action's cache key.
#
# From the worker (worker.json5.in): NL_XCODES, one line per installed Xcode,
# "BUILD VERSION DEVELOPER_DIR", the xcode-select one first; NL_CPU_COUNT,
# the action's cpu_count; NL_ACTION_DIR, the action's folder; NL_LOGS.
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

# Every variable this script sets is named nl_*: the action's command runs
# with this shell's environment, so a variable of the action's own (such as
# rules_lint's `tool`) that this script assigned would reach the command with
# this script's value.
nl_logs=${NL_LOGS:?the worker sets NL_LOGS}
nl_dir=${NL_ACTION_DIR:?the worker sets NL_ACTION_DIR}
nl_cores=${NL_CPU_COUNT:-1}
[[ $nl_cores =~ ^[1-9][0-9]*$ ]] || fail "cpu_count $nl_cores is not a whole number of cores"

# The first argument names the tool; for a wrapper, the tool it runs. The
# first argument after it that names a params file or an output says what
# the action makes.
nl_tool=${1##*/}
nl_args=("${@:2}")
if [ "$nl_tool" = process_wrapper ]; then
  for nl_i in "${!nl_args[@]}"; do
    if [ "${nl_args[$nl_i]}" = -- ]; then
      nl_tool=${nl_args[$((nl_i + 1))]##*/}
      nl_args=("${nl_args[@]:$((nl_i + 2))}")
      break
    fi
  done
fi
nl_what=
for nl_arg in "${nl_args[@]}"; do
  case $nl_arg in
  @*) nl_what=${nl_arg#@} ;;
  bazel-out/*) nl_what=$nl_arg ;;
  *) continue ;;
  esac
  break
done
[ -n "$nl_what" ] || nl_what=${nl_args[0]:-}
nl_what=${nl_what#bazel-out/*/bin/}
nl_what=${nl_what//[[:space:]]/_}
nl_what=${nl_what:0:200}

pressure() { /usr/sbin/sysctl -n kern.memorystatus_vm_pressure_level; }
nl_level=$(pressure)
nl_start_level=$nl_level
nl_waited=0
while [ "$nl_level" -gt 1 ]; do
  [ "$nl_waited" -eq 0 ] &&
    echo "$(date +%FT%T) waiting: memory pressure $nl_level, tool=$nl_tool what=$nl_what" >>"$nl_logs/pressure.log"
  sleep 1
  nl_waited=$((nl_waited + 1))
  nl_level=$(pressure)
done
[ "$nl_waited" -eq 0 ] ||
  echo "$(date +%FT%T) waited ${nl_waited}s: tool=$nl_tool what=$nl_what" >>"$nl_logs/pressure.log"

nl_jobserver=$nl_dir/jobserver
mkfifo -m 600 "$nl_jobserver" || fail "could not make $nl_jobserver"
# Read and write, so the open does not wait for a reader; this process holds
# the FIFO open, and with it the tokens, until the command ends.
exec 3<>"$nl_jobserver"
[ "$nl_cores" -gt 1 ] && printf '%*s' $((nl_cores - 1)) '' | tr ' ' '+' >&3
export MAKEFLAGS="-j$nl_cores --jobserver-auth=fifo:$nl_jobserver"
export CARGO_MAKEFLAGS=$MAKEFLAGS RUST_TEST_THREADS=$nl_cores

unset NL_XCODES NL_CPU_COUNT NL_ACTION_DIR NL_LOGS

nl_peak=$nl_dir/footprint
nl_here=$(dirname "$0")
(
  sleep 1
  exec /usr/bin/python3 -I "$nl_here/action-footprint.py" "$(ps -o pgid= -p $$)" "$nl_peak"
) 3>&- &
nl_sampler=$!

# What this script's own waits and checks cost, which the action's CPU time
# leaves out.
times >"$nl_dir/times.before"
nl_start=$(date +%s%N)
# The worker's kill on a timeout reaches the command too: it signals the
# action's whole process group.
/usr/bin/nice -n 5 "$@" 3>&-
nl_status=$?
nl_end=$(date +%s%N)
kill "$nl_sampler" 2>/dev/null
wait "$nl_sampler" 2>/dev/null
exec 3>&-
rm -f "$nl_jobserver"

nl_peak_kb=-
[ -s "$nl_peak" ] && nl_peak_kb=$(<"$nl_peak")
# The second line of `times` is the user and system time of the processes
# this script waited for, the command's among them. It runs in this shell,
# not in a pipe's subshell, which has waited for none.
times >"$nl_dir/times.after"
awk -v end="$(date +%FT%T)" -v tool="$nl_tool" -v what="$nl_what" \
  -v cores="$nl_cores" -v level="$nl_start_level" -v waited="$nl_waited" \
  -v wall_ns=$((nl_end - nl_start)) -v peak="$nl_peak_kb" -v status="$nl_status" '
  function seconds(t, m) { m = t; sub(/m.*/, "", m); sub(/^[0-9]+m/, "", t); sub(/s$/, "", t); return m * 60 + t }
  FNR == 2 && FILENAME ~ /before$/ { before = seconds($1) + seconds($2) }
  FNR == 2 && FILENAME ~ /after$/ {
    printf "end=%s tool=%s what=%s cpu_count=%s pressure=%s waited_s=%s wall_s=%.3f cpu_s=%.3f peak_mb=%s status=%s\n",
      end, tool, what, cores, level, waited, wall_ns / 1e9, seconds($1) + seconds($2) - before,
      (peak == "-" ? "-" : int(peak / 1024)), status
  }' "$nl_dir/times.before" "$nl_dir/times.after" >>"$nl_logs/actions.log"
exit "$nl_status"
