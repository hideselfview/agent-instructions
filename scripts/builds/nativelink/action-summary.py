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

After the rows it prints the workers' own CPU, from each worker-cpu.log beside
an actions.log (`builds worker-action` appends a reading of the NativeLink
worker process, with its start time, so a restart begins a new count): for
each worker, the CPU its process used between its first and last reading, the
actions in actions.log that ended in that time, and the CPU per action and per
hour.

With none named, it reads the folder /Volumes/Builds/nativelink/logs, which on
the server's Mac has that Mac's log and the Linux workers' logs.
"""

import datetime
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


def fields_of(line):
    return dict(part.split("=", 1) for part in line.split() if "=" in part)


def worker_cpu(actions_log):
    """The rows of one Mac's worker-cpu.log: for each worker, its CPU, the
    seconds and the actions between its readings.

    A reading's cpu_s counts from the process's start, so each stretch of one
    start adds its last reading less its first; a restart (another start)
    begins another stretch."""
    path = os.path.join(os.path.dirname(actions_log), "worker-cpu.log")
    if not os.path.exists(path):
        return {}
    stretches = {}
    with open(path) as f:
        for line in f:
            fields = fields_of(line)
            try:
                key = (fields["worker"], fields["started"])
                at, cpu = int(fields["at"]), float(fields["cpu_s"])
            except (KeyError, ValueError):
                continue
            first, last = stretches.setdefault(key, [(at, cpu), (at, cpu)])
            stretches[key][1] = (at, cpu)
    ends = {}
    with open(actions_log) as f:
        for line in f:
            fields = fields_of(line)
            try:
                end = datetime.datetime.fromisoformat(fields["end"]).timestamp()
            except (KeyError, ValueError):
                continue
            ends.setdefault(fields.get("worker"), []).append(end)
    rows = {}
    for (worker, _), (first, last) in stretches.items():
        row = rows.setdefault(worker, {"cpu": 0.0, "seconds": 0, "actions": 0})
        row["cpu"] += last[1] - first[1]
        row["seconds"] += last[0] - first[0]
        row["actions"] += sum(
            1 for end in ends.get(worker, []) if first[0] < end <= last[0]
        )
    return rows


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
                fields = fields_of(line)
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
    workers = {}
    for log in logs:
        for worker, row in worker_cpu(log).items():
            total = workers.setdefault(
                (os.path.dirname(log), worker),
                {"cpu": 0.0, "seconds": 0, "actions": 0},
            )
            for name in total:
                total[name] += row[name]
    if workers:
        print()
        print(f"{'cpu_s':>9} {'hours':>6} {'actions':>7} {'s/action':>8} "
              f"{'s/hour':>7}  worker's own CPU")
        for (folder, worker), row in sorted(workers.items()):
            hours = row["seconds"] / 3600
            per_action = row["cpu"] / row["actions"] if row["actions"] else 0
            per_hour = row["cpu"] / hours if hours else 0
            print(f"{row['cpu']:>9.0f} {hours:>6.1f} {row['actions']:>7} "
                  f"{per_action:>8.2f} {per_hour:>7.0f}  {worker}")


main(sys.argv[1:])
