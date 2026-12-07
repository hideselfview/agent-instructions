-- What a replay of the recorded jobs through builds' admission (replay.rs)
-- needs of each job that booked its own cores, beyond what its run's tables
-- keep: when it asked for its reservation and when it got it, the cores it
-- got and the cores its tools ran with, and the CPU time its processes used
-- in each interval of its run, as its meter measured them (step_meter.rs
-- `CpuSample`), which shows its peaks. job_record.rs owns these tables and is
-- the only code that writes them, in the transaction that writes the run
-- (cargo_run.rs, app_timing.rs). A job recorded before builds kept these, a
-- cargo run inside a step's or a job's booking, and a job whose meter printed
-- no figures have no rows.

-- When each `builds cargo` run that booked its own cores asked for them and
-- got them, in milliseconds since 1970, and the cores it got and its tools
-- ran with (reservations.rs `Booking::tools_with`).
CREATE TABLE builds_cargo_run_reservation (
    run_id INTEGER PRIMARY KEY REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    asked_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_asked_is_a_time CHECK (asked_ms > 0),
    granted_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_granted_after_asked CHECK (granted_ms >= asked_ms),
    cores INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_cores_count CHECK (cores >= 0),
    tools INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_tools_count CHECK (tools >= 0)
) STRICT;

-- The CPU time of each interval of a measured `builds cargo` run: the
-- interval ends `at_ms` milliseconds after the run's meter began.
CREATE TABLE builds_cargo_run_cpu (
    run_id INTEGER NOT NULL REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    at_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_cpu_at_counts CHECK (at_ms >= 0),
    cpu_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_cpu_counts CHECK (cpu_ms >= 0),
    PRIMARY KEY (run_id, at_ms)
) STRICT, WITHOUT ROWID;

-- When each step of an app build asked for its reservation and got it, and
-- the cores it got and its tools ran with, as for a cargo run.
CREATE TABLE app_build_step_reservation (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    asked_ms INTEGER NOT NULL CONSTRAINT app_build_step_reservation_asked_is_a_time CHECK (asked_ms > 0),
    granted_ms INTEGER NOT NULL CONSTRAINT app_build_step_reservation_granted_after_asked CHECK (granted_ms >= asked_ms),
    cores INTEGER NOT NULL CONSTRAINT app_build_step_reservation_cores_count CHECK (cores >= 0),
    tools INTEGER NOT NULL CONSTRAINT app_build_step_reservation_tools_count CHECK (tools >= 0),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

-- The CPU time of each interval of a measured step, as for a cargo run.
CREATE TABLE app_build_step_cpu (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    at_ms INTEGER NOT NULL CONSTRAINT app_build_step_cpu_at_counts CHECK (at_ms >= 0),
    cpu_ms INTEGER NOT NULL CONSTRAINT app_build_step_cpu_counts CHECK (cpu_ms >= 0),
    PRIMARY KEY (run_id, position, at_ms),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
