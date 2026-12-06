-- When each judge session last gave a verdict on a finding: a settle, a
-- second settle or an answer to a dispute that keeps it (judge_stall.rs owns
-- this table and is the only code that writes it). The session says who gave
-- a verdict; the name a verdict carries is whatever --by said.
CREATE TABLE review_judge_verdict (
    session TEXT PRIMARY KEY CONSTRAINT review_judge_verdict_session_is_named CHECK (session <> ''),
    at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
