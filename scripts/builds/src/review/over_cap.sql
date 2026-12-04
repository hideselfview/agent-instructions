-- A branch whose review would give a reviewer more diff than the review's
-- limit (`run::MAX_READ_BYTES`; review/over_cap.rs owns this table and is the
-- only code that writes it), with the question that asks the person whether
-- to review it anyway. The branch's net change is named by its patch id, so a
-- rebase that keeps its lines keeps the row. `builds review` starts no
-- reviewer of it and `builds land` takes none of its commits until the person
-- answers the question.
CREATE TABLE review_over_cap (
    id INTEGER PRIMARY KEY,
    repo TEXT NOT NULL REFERENCES repo (name),
    key TEXT NOT NULL CONSTRAINT review_over_cap_key_says_something CHECK (trim(key) <> ''),
    patch_id TEXT NOT NULL CONSTRAINT review_over_cap_patch_id_is_a_hash CHECK (length(patch_id) = 40 AND patch_id NOT GLOB '*[^0-9a-f]*'),
    at INTEGER NOT NULL,
    question_id INTEGER NOT NULL REFERENCES question (id),
    CONSTRAINT review_over_cap_once UNIQUE (repo, key, patch_id)
) STRICT;
