-- What an agent said of a shot warning that failed its run (`builds shots
-- warning-call`; shot_warning_calls.rs owns this table and is the only code
-- that writes it): `real` says the difference should be a finding, `noise`
-- that the checker should not warn of it. Whoever changes how the checker
-- warns reads the rows with `builds shots warning-calls`. A call changes no
-- run's verdict.
CREATE TABLE shot_warning_call (
    id INTEGER PRIMARY KEY,
    repo TEXT NOT NULL REFERENCES repo (name),
    -- The full id of the commit whose run failed.
    commit_id TEXT NOT NULL CONSTRAINT shot_warning_call_commit_says_something CHECK (commit_id <> ''),
    scene TEXT NOT NULL CONSTRAINT shot_warning_call_scene_says_something CHECK (scene <> ''),
    -- The warning's kind, as findings.json names it.
    kind TEXT NOT NULL CONSTRAINT shot_warning_call_kind_says_something CHECK (kind <> ''),
    verdict TEXT NOT NULL CONSTRAINT shot_warning_call_verdict_is_a_verdict CHECK (verdict IN ('real', 'noise')),
    -- The comparison version of the checker that warned.
    comparison TEXT NOT NULL CONSTRAINT shot_warning_call_comparison_says_something CHECK (comparison <> ''),
    -- The run's records of the new warnings of this kind in the scene, a JSON
    -- array as findings.json holds them: the cache deletes the run in time.
    warnings TEXT NOT NULL CONSTRAINT shot_warning_call_warnings_are_a_list CHECK (json_array_length(warnings) > 0),
    at INTEGER NOT NULL CONSTRAINT shot_warning_call_at_is_a_time CHECK (at > 0),
    by TEXT NOT NULL CONSTRAINT shot_warning_call_by_says_something CHECK (trim(by) <> ''),
    why TEXT NOT NULL CONSTRAINT shot_warning_call_why_says_something CHECK (trim(why) <> '')
) STRICT;
