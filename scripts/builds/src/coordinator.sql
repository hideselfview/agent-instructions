-- The coordinator of a project (listener.rs is the only code that writes
-- this table, as it writes the judge's): the session that last ran `builds
-- coordinator listen` for the project, as its own inbox and as the agent it
-- is. A later listen replaces it. While the session runs, builds sends it the
-- health reports that need action and each implementing agent that ends
-- without landing. The token is that session's secret for its inbox: it stays
-- in this table, and nothing prints it, logs it, puts it on a page or returns
-- it in JSON.
CREATE TABLE coordinator (
    singleton INTEGER PRIMARY KEY CONSTRAINT coordinator_is_single CHECK (singleton = 1),
    runtime TEXT NOT NULL CONSTRAINT coordinator_runtime_known CHECK (runtime IN ('claude', 'codex')),
    address TEXT NOT NULL CONSTRAINT coordinator_address_matches_runtime CHECK (
        (runtime = 'claude' AND substr(address, 1, 1) = '/' AND instr(address, char(0)) = 0) OR
        (runtime = 'codex' AND length(CAST(address AS BLOB)) = 36
            AND substr(address, 9, 1) = '-' AND substr(address, 14, 1) = '-'
            AND substr(address, 19, 1) = '-' AND substr(address, 24, 1) = '-'
            AND length(replace(address, '-', '')) = 32
            AND replace(address, '-', '') NOT GLOB '*[^0-9a-f]*')
    ),
    token TEXT CONSTRAINT coordinator_token_is_claude_inbox_secret CHECK (token IS NULL OR (runtime = 'claude' AND trim(token) <> '')),
    -- The session's Claude Code session id or Codex thread id, which is also
    -- the agent id of its main agent: only a session's main agent
    -- coordinates.
    session TEXT NOT NULL CONSTRAINT coordinator_session_is_named CHECK (session <> ''),
    at INTEGER NOT NULL,
    by TEXT NOT NULL CONSTRAINT coordinator_by_is_named CHECK (trim(by) <> ''),
    CONSTRAINT codex_coordinator_uses_its_own_thread CHECK (runtime = 'claude' OR session = address)
) STRICT;
