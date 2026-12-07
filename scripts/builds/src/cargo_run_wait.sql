-- How long each `builds cargo` run that booked its own cores waited for each
-- of its hosts for each reason before it got its cores (reservations.rs
-- `Waited`, `WaitReason`), which a replay compares with its own waits
-- (replay/record.rs). cargo_run_wait.rs owns this table and is the only code
-- that writes it; cargo_run_reservation.rs writes it with the run's grant. A run
-- that started at its first look, and one recorded before builds kept these,
-- have no rows.

CREATE TABLE builds_cargo_run_wait (
    run_id INTEGER NOT NULL REFERENCES builds_cargo_run_reservation (run_id) ON DELETE CASCADE,
    host TEXT NOT NULL,
    reason TEXT NOT NULL CONSTRAINT builds_cargo_run_wait_reason_known CHECK (reason IN ('paused', 'cores', 'memory', 'windows', 'gradle', 'device', 'line', 'lock')),
    ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_wait_ms_counts CHECK (ms >= 0),
    PRIMARY KEY (run_id, host, reason)
) STRICT, WITHOUT ROWID;
