-- When each `builds cargo` run that booked its own cores asked for them and
-- got them, in milliseconds since 1970, the cores its tools ran with, and
-- whether builds kept what the run waited for (cargo_run_wait.sql), 0 for a
-- run recorded before it kept them (reservations.rs `Granted`), which a
-- replay reads (replay/record.rs).
-- cargo_run_reservation.rs owns this table and is the only code that writes
-- it; cargo_run.rs writes it in the transaction that writes the run. A run
-- inside a step's or a job's booking, and a run recorded before builds kept
-- these, have no row.

CREATE TABLE builds_cargo_run_reservation (
    run_id INTEGER PRIMARY KEY REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    asked_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_asked_is_a_time CHECK (asked_ms > 0),
    granted_ms INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_granted_after_asked CHECK (granted_ms >= asked_ms),
    waits_kept INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_waits_kept_flag CHECK (waits_kept IN (0, 1)),
    tools INTEGER NOT NULL CONSTRAINT builds_cargo_run_reservation_tools_count CHECK (tools >= 0)
) STRICT;
