-- This table records this Mac's core count and one-minute load average when
-- each check of a hook run started; it lives in `builds.sqlite` in a
-- project's store folder.
-- No code writes or reads these tables since the hook stopped recording its
-- runs; the schema keeps them until builds drops the old stores and tables.

-- One row per check that ran (passed or failed); a skipped check has none,
-- and neither has a check of a run recorded before this table.
CREATE TABLE hook_check_starts (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    cores INTEGER NOT NULL CHECK (cores > 0),
    load REAL NOT NULL CHECK (load >= 0),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES hook_run_checks (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
