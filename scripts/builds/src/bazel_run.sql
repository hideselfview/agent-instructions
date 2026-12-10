-- The record of every Bazel invocation of builds, in `builds.sqlite` in a
-- project's store folder. bazel.rs owns this table and is the only code that
-- writes it. Each row is one invocation: the checkout and commit it ran in,
-- Bazel's verb and the target patterns it named, the priority it passed to
-- the scheduler, why it ran, its invocation id, when it started, how long it
-- took, Bazel's exit code, and the targets that failed, from Bazel's events.
-- `builds waits` and `builds item times` read it, through bazel.rs and
-- card_profile.rs.

CREATE TABLE bazel_runs (
    run_id INTEGER PRIMARY KEY,
    repo TEXT NOT NULL,
    checkout TEXT NOT NULL,
    -- None on a detached HEAD.
    branch TEXT,
    -- None when git could not read HEAD.
    head TEXT,
    verb TEXT NOT NULL CHECK (verb IN ('build', 'test', 'run', 'query', 'cquery', 'aquery', 'info', 'shutdown')),
    -- The words after the verb that do not start with `-`, as a JSON array.
    targets TEXT NOT NULL,
    priority INTEGER NOT NULL CHECK (priority IN (0, 1, 2)),
    purpose TEXT NOT NULL CHECK (purpose IN ('agent', 'hook', 'land', 'app-build', 'person')),
    invocation_id TEXT NOT NULL,
    -- Seconds since 1970.
    started_at INTEGER NOT NULL,
    ms INTEGER NOT NULL CHECK (ms >= 0),
    exit_code INTEGER NOT NULL,
    -- The labels of the targets that failed, as a JSON array.
    failed_targets TEXT NOT NULL
) STRICT;

CREATE INDEX idx_bazel_runs_checkout ON bazel_runs (checkout, started_at);
CREATE INDEX idx_bazel_runs_started ON bazel_runs (started_at);
