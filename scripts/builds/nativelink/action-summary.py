"""Sums a worker's action log by kind of action.

Usage: action-summary.py [--tools] [--top N] [LOG...]

Reads the lines `builds worker-action` appends to a Mac's logs/actions.log
(/Volumes/Builds/nativelink/logs/actions.log when no LOG is named) and prints
one row for each kind of action: the tool and what it makes, with numbers and
hashes taken out of the name. --tools sums by tool alone. Each row gives the
actions' count, the cpu_count they asked for, the cores they used (CPU time
over wall time, on average and at most), their longest wall time, their
largest peak memory footprint and the seconds they waited for memory
pressure. The rows with the largest footprint come first.
"""

import re
import sys

LOG = "/Volumes/Builds/nativelink/logs/actions.log"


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
    logs = logs or [LOG]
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
                    waited = int(fields["waited_s"])
                except (KeyError, ValueError):
                    continue
                peak = fields.get("peak_mb", "-")
                row = rows.setdefault(
                    kind(fields, tools),
                    {"n": 0, "asked": 0, "cpu": 0.0, "wall": 0.0, "most": 0.0,
                     "longest": 0.0, "peak": 0, "waited": 0},
                )
                row["n"] += 1
                row["asked"] = max(row["asked"], asked)
                row["cpu"] += cpu
                row["wall"] += wall
                if wall >= 1:
                    row["most"] = max(row["most"], cpu / wall)
                row["longest"] = max(row["longest"], wall)
                if peak.isdigit():
                    row["peak"] = max(row["peak"], int(peak))
                row["waited"] += waited
    print(f"{'count':>6} {'asked':>5} {'cores':>5} {'most':>5} {'wall_s':>7} "
          f"{'peak_mb':>7} {'wait_s':>6}  kind")
    ordered = sorted(rows.items(), key=lambda kv: (-kv[1]["peak"], -kv[1]["cpu"]))
    for name, row in ordered[:top]:
        cores = row["cpu"] / row["wall"] if row["wall"] else 0
        print(f"{row['n']:>6} {row['asked']:>5} {cores:>5.1f} {row['most']:>5.1f} "
              f"{row['longest']:>7.1f} {row['peak']:>7} {row['waited']:>6}  {name}")


main(sys.argv[1:])
