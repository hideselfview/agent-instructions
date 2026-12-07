-- The app build runs `builds shots picture` started, to make a picture it
-- found in no cached run. A run with no row here checks a change.
-- app_build_purpose.rs owns this table and is the only code that writes it;
-- app_timing.rs writes it in the transaction that writes the run.
CREATE TABLE app_build_picture_runs (
    run_id INTEGER PRIMARY KEY REFERENCES app_build_runs (id) ON DELETE CASCADE
) STRICT;
