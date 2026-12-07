-- The CPU time of each interval of a measured step, as its meter measured it
-- (step_meter.rs `CpuSample`), which shows its peaks: the interval ends
-- `at_ms` milliseconds after the meter began. A replay reads it
-- (replay/record.rs). app_build_step_cpu.rs owns this table and is the only
-- code that writes it, which app_build_step_usage.rs calls with the step's
-- usage. A step with no usage row, and one recorded before builds kept
-- these, have no rows.

CREATE TABLE app_build_step_cpu (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    at_ms INTEGER NOT NULL CONSTRAINT app_build_step_cpu_at_counts CHECK (at_ms >= 0),
    cpu_ms INTEGER NOT NULL CONSTRAINT app_build_step_cpu_counts CHECK (cpu_ms >= 0),
    PRIMARY KEY (run_id, position, at_ms),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
