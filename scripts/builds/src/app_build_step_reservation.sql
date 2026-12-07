-- When each step of an app build that booked its own cores asked for its
-- reservation and got it, in milliseconds since 1970, and the cores its
-- tools ran with (reservations.rs `Granted`), which a replay reads
-- (replay/record.rs). app_build_step_reservation.rs owns this table and is
-- the only code that writes it; app_timing.rs writes it in the transaction
-- that writes the run. A step recorded before builds kept these has no row.

CREATE TABLE app_build_step_reservation (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    asked_ms INTEGER NOT NULL CONSTRAINT app_build_step_reservation_asked_is_a_time CHECK (asked_ms > 0),
    granted_ms INTEGER NOT NULL CONSTRAINT app_build_step_reservation_granted_after_asked CHECK (granted_ms >= asked_ms),
    tools INTEGER NOT NULL CONSTRAINT app_build_step_reservation_tools_count CHECK (tools >= 0),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
