"""Samples an action's memory for action-entry.sh.

Usage: action-footprint.py PGID OUT

Every second, sums the physical footprint (resident plus compressed memory,
Activity Monitor's Memory column) of the processes in the process group PGID,
the action's, and writes the largest sum so far, in KiB, to OUT. A process
that starts and ends between two samples is missed. Runs until killed or
until no other process is left in the group.
"""

import ctypes
import os
import sys
import time

LIBC = ctypes.CDLL("/usr/lib/libSystem.B.dylib", use_errno=True)
PROC_PGRP_ONLY = 2
RUSAGE_INFO_V0 = 0
# struct rusage_info_v0: a 16-byte uuid, then 64-bit fields, of which
# ri_phys_footprint is the eighth.
FIELDS = 11
FOOTPRINT = 9


def members(pgid):
    pids = (ctypes.c_int * 4096)()
    size = LIBC.proc_listpids(PROC_PGRP_ONLY, pgid, pids, ctypes.sizeof(pids))
    return [pid for pid in pids[: max(size, 0) // ctypes.sizeof(ctypes.c_int)] if pid]


def footprint(pid):
    info = (ctypes.c_uint64 * FIELDS)()
    if LIBC.proc_pid_rusage(pid, RUSAGE_INFO_V0, info) != 0:
        return 0
    return info[FOOTPRINT]


def main():
    pgid, out = int(sys.argv[1]), sys.argv[2]
    me = os.getpid()
    peak = 0
    while True:
        others = [pid for pid in members(pgid) if pid != me]
        if not others:
            return
        total = sum(footprint(pid) for pid in others) // 1024
        if total > peak:
            peak = total
            with open(out + ".tmp", "w") as f:
                f.write(f"{peak}\n")
            os.replace(out + ".tmp", out)
        time.sleep(1)


main()
