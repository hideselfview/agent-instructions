-- How long each step of an app build that booked its own cores waited for
-- each of its hosts for each reason before it got its reservation
-- (reservations.rs `Waited`, `WaitReason`), which a replay compares with its
-- own waits (replay/record.rs). app_build_step_wait.rs owns this table and is
-- the only code that writes it; app_build_step_reservation.rs writes it with
-- the step's reservation. A step that started at its first look, and one
-- recorded before builds kept these, have no rows.

CREATE TABLE app_build_step_wait (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    host TEXT NOT NULL,
    reason TEXT NOT NULL CONSTRAINT app_build_step_wait_reason_known CHECK (reason IN ('paused', 'cores', 'memory', 'windows', 'gradle', 'device', 'line', 'lock')),
    ms INTEGER NOT NULL CONSTRAINT app_build_step_wait_ms_counts CHECK (ms >= 0),
    PRIMARY KEY (run_id, position, host, reason),
    FOREIGN KEY (run_id, position) REFERENCES app_build_step_reservation (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
