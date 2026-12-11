-- Each shots prefix that `builds shots take` ran of a branch, and whether it
-- passed (shots_records.rs owns this table and is the only code that writes
-- it). Land requires a passing take of every prefix the branch's takes ran
-- since its merge base, and of every board and component the branch edits.
-- A take of the merge base, to compare with, and one that `builds shots
-- picture` runs to make a picture add no row.
CREATE TABLE shots_take (
    id INTEGER PRIMARY KEY,
    repo TEXT NOT NULL REFERENCES repo (name),
    -- The ref the take was asked to take.
    branch TEXT NOT NULL CONSTRAINT shots_take_branch_says_something CHECK (trim(branch) <> ''),
    -- The commit whose files the take built.
    built_commit TEXT NOT NULL CONSTRAINT shots_take_commit_is_a_commit CHECK (length(built_commit) = 40 AND built_commit NOT GLOB '*[^0-9a-f]*'),
    -- The prefix of the shots' names, which starts with its app's name.
    prefix TEXT NOT NULL CONSTRAINT shots_take_prefix_says_something CHECK (prefix <> ''),
    passed INTEGER NOT NULL CONSTRAINT shots_take_passed_is_a_verdict CHECK (passed IN (0, 1)),
    at INTEGER NOT NULL CONSTRAINT shots_take_at_is_a_time CHECK (at > 0),
    by TEXT NOT NULL CONSTRAINT shots_take_by_says_something CHECK (trim(by) <> '')
) STRICT;
CREATE INDEX shots_take_branch ON shots_take (repo, branch);
