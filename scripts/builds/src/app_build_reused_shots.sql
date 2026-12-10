-- The shots comparisons an app build reused for its commit.
-- Nothing adds to them.

CREATE TABLE app_build_reused_shots (
    run_id INTEGER NOT NULL REFERENCES app_build_run_commit (run_id) ON DELETE CASCADE,
    prefix TEXT NOT NULL CHECK (prefix <> ''),
    PRIMARY KEY (run_id, prefix)
) STRICT, WITHOUT ROWID;
