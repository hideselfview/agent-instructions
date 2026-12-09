-- The token time of each measured step's job, as the step's hold read it from
-- its host's token pool (step_tokens.rs `TokenTime`): `held_ms`, the
-- token-milliseconds the job's processes held while the step ran, the hold's
-- own included, and `taken_ms`, those the hold held for the work of the step's
-- processes that held no token, such as an app under test. Beside the step's
-- CPU time (app_build_step_usage.sql), they show whether the step used more
-- cores than it held. app_build_step_tokens.rs owns this table and is the only
-- code that writes it, which app_build_step_usage.rs calls with the step's
-- usage. A step whose job had no pool, and one with no usage row, have no row.

CREATE TABLE app_build_step_tokens (
    run_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    held_ms INTEGER NOT NULL CONSTRAINT app_build_step_tokens_held_counts CHECK (held_ms >= 0),
    taken_ms INTEGER NOT NULL CONSTRAINT app_build_step_tokens_taken_counts CHECK (taken_ms >= 0),
    PRIMARY KEY (run_id, position),
    FOREIGN KEY (run_id, position) REFERENCES app_build_steps (run_id, position) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
