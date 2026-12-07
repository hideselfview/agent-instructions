-- The CPU time of each interval of a measured `builds cargo` run, as its
-- meter measured it (step_meter.rs `CpuSample`), which shows its peaks: the
-- interval ends `at_ms` milliseconds after the meter began. A replay reads
-- it (replay/record.rs). cargo_run_cpu.rs owns this table and is the only
-- code that writes it, which cargo_run_usage.rs calls with the run's usage.
-- A run with no usage row, and one recorded before builds kept these, have
-- no rows.

CREATE TABLE builds_cargo_run_cpu (
    run_id INTEGER NOT NULL REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    at_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_cpu_at_counts CHECK (at_ms >= 0),
    cpu_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_cpu_counts CHECK (cpu_ms >= 0),
    PRIMARY KEY (run_id, at_ms)
) STRICT, WITHOUT ROWID;
