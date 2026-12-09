-- What a `builds cargo` run that reserved its own place used, beside the
-- tokens it held: the CPU time of every process cargo started, the compiles
-- that sccache's server ran for it included, and how long cargo ran, measured
-- on the host that ran it with the meter of an app build's steps
-- (step_meter.rs), and the token-milliseconds the run's job held over that
-- time, as the host's token pool counted them. cpu_ms over wall_ms is the cores
-- the run used, and held_ms over wall_ms the tokens it held.
-- cargo_run_cores.rs owns this table and is the only code that writes it, in
-- the transaction that writes the run (cargo_run.rs). A run inside a step's or
-- a job's reservation, which that job's own figures count, a run that a stop
-- signal ended, and one whose figures builds could not read have no row.

CREATE TABLE builds_cargo_run_cores (
    run_id INTEGER PRIMARY KEY REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    cpu_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_cores_cpu_counts CHECK (cpu_ms >= 0),
    wall_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_cores_wall_counts CHECK (wall_ms >= 0),
    held_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_cores_held_counts CHECK (held_ms >= 0)
) STRICT;
