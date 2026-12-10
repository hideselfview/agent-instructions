-- What a failed check of a hook run said.
-- No code writes or reads these tables since the hook stopped recording its
-- runs; the schema keeps them until builds drops the old stores and tables.

-- One row per failed check, with the lines of its output that say why;
-- NULL when it printed nothing.
CREATE TABLE hook_check_failure (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    excerpt TEXT CHECK (excerpt <> ''),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES hook_run_checks (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

-- Each staged file the check was handed that its output names: the files it
-- failed on.
CREATE TABLE hook_check_failed_file (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    path TEXT NOT NULL CHECK (path <> ''),
    PRIMARY KEY (run_id, position, path),
    FOREIGN KEY (run_id, position) REFERENCES hook_check_failure (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
