-- The most physical memory (footprint) that the processes of a measured
-- `builds cargo` run had at once on the host that ran it, cargo, rustc and
-- the test programs included, as its meter read it each second
-- (step_meter.rs). A replay can book a kind of cargo run what its runs
-- measured here instead of a size measured by hand. cargo_run_usage.rs owns
-- this table and is the only code that writes it, with the run's usage row.
-- A run with no usage row, and one recorded before builds kept these, have
-- no row.

CREATE TABLE builds_cargo_run_memory (
    run_id INTEGER PRIMARY KEY REFERENCES builds_cargo_run_usage (run_id) ON DELETE CASCADE,
    peak_bytes INTEGER NOT NULL CONSTRAINT builds_cargo_run_memory_peak_counts CHECK (peak_bytes >= 0)
) STRICT;
