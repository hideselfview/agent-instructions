-- What each `builds cargo` run that booked its own cores used, as the
-- run's meter measured it on the host that ran cargo (step_meter.rs); its
-- peak memory is in cargo_run_memory.sql.
-- cargo_run_usage.rs owns this table and is the only code that writes it;
-- cargo_run.rs writes it in the transaction that writes the run. A run that
-- ran inside a step's or a job's booking, one that a stop signal ended, and
-- a run recorded before builds measured cargo runs have no row.

CREATE TABLE builds_cargo_run_usage (
    run_id INTEGER PRIMARY KEY REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    -- The repo of the checkout the run built in, and the kind of the run's
    -- `cores` line, such as `cargo test`: bookings.rs pools the runs of one
    -- repo and kind.
    repo TEXT NOT NULL CHECK (repo <> ''),
    kind TEXT NOT NULL CHECK (kind <> ''),
    -- The CPU time of every process the run started on its host, cargo,
    -- rustc and the test programs included, and how long cargo ran there.
    cpu_ms INTEGER NOT NULL CHECK (cpu_ms >= 0),
    wall_ms INTEGER NOT NULL CHECK (wall_ms >= 0)
) STRICT;

CREATE INDEX idx_builds_cargo_run_usage_kind ON builds_cargo_run_usage (repo, kind);
