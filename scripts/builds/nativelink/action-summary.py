"""Sums the workers' action logs by kind of action.

Usage: action-summary.py [--tools] [--top N] [LOG|FOLDER...]

Reads the lines `builds worker-action` appends to each LOG, and to every
actions.log below each FOLDER, and prints one row for each kind of action: the
tool and what it makes, with numbers and hashes taken out of the name. --tools
sums by tool alone. Each row gives the actions' count, the cpu_count they asked
for, the cores they used (CPU time over wall time, on average and at most),
their longest wall time and their largest peak memory in use. The rows with the
largest memory come first. A line without peak_in_use_mb gave its peak as a
physical footprint, which counts compressed pages at their uncompressed size, so
its peak counts in no row; a row with no peak says "-".

With none named, it reads the folder /Volumes/Builds/nativelink/logs, which on
the server's Mac has that Mac's log and the Linux workers' logs.
"""

import os
import re
import sys

LOGS = "/Volumes/Builds/nativelink/logs"


def logs_in(named):
    if not os.path.isdir(named):
        return [named]
    return sorted(
        os.path.join(folder, "actions.log")
        for folder, _, names in os.walk(named)
        if "actions.log" in names
    )


def kind(fields, tools):
    if tools:
        return fields["tool"]
    what = fields["what"]
    what = re.sub(r"^external/", "", what)
    what = re.sub(r"(-\d+)?\.params$", "", what)
    what = re.sub(r"-\d{6,}(?=\.)", "", what)
    what = re.sub(r"\b[0-9a-f]{12,}\b", "#", what)
    return f"{fields['tool']} {what}"


def main(argv):
    tools, top, logs = False, 40, []
    words = iter(argv)
    for word in words:
        if word == "--tools":
            tools = True
        elif word == "--top":
            top = int(next(words))
        else:
            logs.append(word)
    logs = [log for named in logs or [LOGS] for log in logs_in(named)]
    if not logs:
        sys.exit("no actions.log to sum")
    rows = {}
    for log in logs:
        with open(log) as f:
            for line in f:
                fields = dict(
                    part.split("=", 1) for part in line.split() if "=" in part
                )
                try:
                    wall = float(fields["wall_s"])
                    cpu = float(fields["cpu_s"])
                    asked = int(fields["cpu_count"])
                except (KeyError, ValueError):
                    continue
                peak = fields.get("peak_in_use_mb", "-")
                row = rows.setdefault(
                    kind(fields, tools),
                    {"n": 0, "asked": 0, "cpu": 0.0, "wall": 0.0, "most": 0.0,
                     "longest": 0.0, "peak": None},
                )
                row["n"] += 1
                row["asked"] = max(row["asked"], asked)
                row["cpu"] += cpu
                row["wall"] += wall
                if wall >= 1:
                    row["most"] = max(row["most"], cpu / wall)
                row["longest"] = max(row["longest"], wall)
                if peak.isdigit():
                    row["peak"] = max(row["peak"] or 0, int(peak))
    print(f"{'count':>6} {'asked':>5} {'cores':>5} {'most':>5} {'wall_s':>7} "
          f"{'peak_mb':>7}  kind")
    ordered = sorted(rows.items(), key=lambda kv: (-(kv[1]["peak"] or 0), -kv[1]["cpu"]))
    for name, row in ordered[:top]:
        cores = row["cpu"] / row["wall"] if row["wall"] else 0
        peak = "-" if row["peak"] is None else row["peak"]
        print(f"{row['n']:>6} {row['asked']:>5} {cores:>5.1f} {row['most']:>5.1f} "
              f"{row['longest']:>7.1f} {peak:>7}  {name}")


main(sys.argv[1:])
