-- What work each app build step did, by which builds pools the step's runs
-- with the runs of every step that does the same work (bookings.rs).
-- app_build_step_work.rs owns this table and is the only code that writes
-- it, in the transaction that writes the run (app_timing.rs). A step that
-- builds recorded before it kept the work has no row.

-- One row per step: `step <name>` for a step of `.app-build`,
-- `test <app>[:<program>]` for a run of a test line, and for a lane's shots
-- line `shots <app> capture` for the capture step, `shots <app> check` for a
-- run that reads its shots from the picture folder, and `shots <app>` for a
-- run that takes its own.
CREATE TABLE app_build_step_work (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    work TEXT NOT NULL CONSTRAINT app_build_step_work_is_named CHECK (work <> ''),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE INDEX idx_app_build_step_work ON app_build_step_work (work);
