-- What each `builds run` job used, as the job's meter measured it on this Mac
-- (step_meter.rs), under the name the caller gave the command: the next job
-- of that name books what the latest runs used (bookings.rs `run_use`).
-- adhoc_run.rs owns this table and is the only code that writes it. A job a
-- stop signal ended, and a job that ran on another host, have no row.

CREATE TABLE builds_run_usage (
    id INTEGER PRIMARY KEY,
    -- The name of the command: `--name`, else its program's name.
    name TEXT NOT NULL CHECK (name <> ''),
    -- When the job began, seconds since 1970.
    started_at INTEGER NOT NULL CHECK (started_at > 0),
    -- The CPU time of every process the job started, and how long it ran.
    cpu_ms INTEGER NOT NULL CHECK (cpu_ms >= 0),
    wall_ms INTEGER NOT NULL CHECK (wall_ms >= 0),
    -- The most physical memory (footprint) its processes had at once.
    peak_bytes INTEGER NOT NULL CHECK (peak_bytes >= 0)
) STRICT;

CREATE INDEX idx_builds_run_usage_name ON builds_run_usage (name, started_at);
