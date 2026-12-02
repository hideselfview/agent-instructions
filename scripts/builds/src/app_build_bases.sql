-- The merge base each app build run built to make the runs its shots compare
-- with, and whether that build failed. A merge base is a commit of
-- origin/main, so a failed one says origin/main did not build in the lane at
-- that commit. app_build_bases.rs owns this table and is the only code that
-- writes it, in the transaction that writes the run (app_timing.rs). A run
-- that built no merge base has no row, and neither does a run that a store
-- held from before builds kept this.

-- One row per run that built its merge base. `failed_position` is the step
-- of the run that failed building it, and NULL when the merge base built.
CREATE TABLE app_build_bases (
    run_id INTEGER PRIMARY KEY REFERENCES app_build_runs (id) ON DELETE CASCADE,
    base_commit TEXT NOT NULL CHECK (length(base_commit) = 40 AND base_commit NOT GLOB '*[^0-9a-f]*'),
    failed_position INTEGER,
    FOREIGN KEY (run_id, failed_position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT;
