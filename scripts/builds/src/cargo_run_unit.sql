-- Why each unit of a `builds cargo` run compiled, from the lines that cargo's
-- verbose output prints for each unit (`Dirty <unit>: <reason>`, `Fresh
-- <unit>`, `Compiling <unit>`). cargo_run_unit.rs owns these tables and is
-- the only code that writes them, in the transaction that writes the run
-- (cargo_run.rs). A run that builds read no verbose output of, such as one
-- that printed to a terminal, one of a subcommand that prints its own
-- `Running` lines (run, install, nextest) and one the caller gave `--quiet`,
-- has no rows in either table, and neither has a run recorded before builds
-- kept them.

-- One row for each unit that cargo called dirty or compiled, in the order
-- cargo printed them. The unit is cargo's words for it (`serde v1.0.0`, or
-- `bae-core v0.1.0 (/path/to/bae-core)` for a workspace crate). A unit
-- compiled with no `Dirty` line before its `Compiling` line, one that no
-- earlier build left a fingerprint of, has no reason.
CREATE TABLE builds_cargo_run_unit (
    run_id INTEGER NOT NULL REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    unit TEXT NOT NULL CHECK (unit <> ''),
    reason TEXT CHECK (reason <> ''),
    PRIMARY KEY (run_id, position)
) STRICT, WITHOUT ROWID;

-- One row for each run whose verbose output builds read: how many units cargo
-- printed `Fresh` for, that is, reused. A run with this row and no unit row
-- compiled nothing.
CREATE TABLE builds_cargo_run_fresh (
    run_id INTEGER PRIMARY KEY REFERENCES builds_cargo_runs (id) ON DELETE CASCADE,
    units INTEGER NOT NULL CHECK (units >= 0)
) STRICT;
