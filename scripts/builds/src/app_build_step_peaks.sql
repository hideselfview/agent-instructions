-- The most memory each app build step's processes had at once.
-- app_build_step_peaks.rs owns this table and is the only code that writes
-- it, in the transaction that writes the run (app_timing.rs). A step whose
-- measure did not finish has no row, and neither has a step of a run that
-- builds recorded before it kept this.

-- One row per measured step. `peak_kib` is the largest sum of physical memory
-- that the step's processes and the build daemons had at one sample, in KiB
-- (step_measure.rs).
CREATE TABLE app_build_step_peaks (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    peak_kib INTEGER NOT NULL CONSTRAINT app_build_step_peaks_use_memory CHECK (peak_kib > 0),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
