//! `builds.sqlite`, the one database in each project's store folder: the
//! lists (every table of `lists/*.sql`), the hook-run stats (`hook_stats.sql`
//! and `hook_check_starts.sql`), the app-build timings (`app_timing.sql`), the
//! review's tables, the `builds cargo` runs
//! (`cargo_run.sql`), the spec checks (`lists/spec_check.sql`), the agents'
//! acknowledgements (`ack/record.sql`), the judge (`review/judge.sql`). This module does all opening:
//! the pragmas, the schema made whole in the first transaction of a new file,
//! and the stamp.
//!
//! The stamp is `PRAGMA user_version`, a hash of the shape of the assembled
//! schema text: the text without its comments and spacing (`sql_shape`). A
//! database whose stamp differs was made by another builds schema and is
//! refused; there is no version number and no chain of changes. The schema
//! and its stamp are constants the compiler computes, and migrate.rs refuses
//! to compile a stamp it does not record, so a change to the schema comes with
//! the move from the schema before it.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::fail;
use crate::fail::{Context, Result};

/// The database's file name in a project's store folder.
pub const DATABASE: &str = "builds.sqlite";

const HOOK_PART: &str = include_str!("hook_stats.sql");

/// The tags of questions and items (lists/tag.sql), read after the records.
pub const TAG_PART: &str = include_str!("lists/tag.sql");
/// The app-build timing tables (app_timing.sql), the last part of the schema.
pub const APP_TIMING_PART: &str = include_str!("app_timing.sql");

/// A busy store waits as `flock` did: until the other write ends. SQLite
/// takes the wait as milliseconds in an `i32`.
const BUSY: Duration = Duration::from_millis(i32::MAX as u64);

/// The review's tables (review/record.sql).
pub const REVIEW_PART: &str = include_str!("review/record.sql");

/// This Mac's load when each hook check started (hook_check_starts.sql).
pub const HOOK_CHECK_STARTS_PART: &str = include_str!("hook_check_starts.sql");

/// The record of the `builds cargo` runs hook checks started (cargo_run.sql),
/// the last part of the schema.
pub const CARGO_RUNS_PART: &str = include_str!("cargo_run.sql");

/// Where open items keep a worktree with no agent (lists/kept_work.sql); the
/// schema holds it after the cargo runs' part.
pub const KEPT_WORK_PART: &str = include_str!("lists/kept_work.sql");

/// The work an item held when the person dropped it (lists/dropped.sql); the
/// schema holds it after the kept work's part.
pub const DROPPED_PART: &str = include_str!("lists/dropped.sql");

/// The checks of briefs against the product spec (lists/spec_check.sql); the
/// schema holds it after the dropped items' part.
pub const SPEC_CHECK_PART: &str = include_str!("lists/spec_check.sql");

/// The agents' acknowledgements of the text builds asks them to read
/// (ack/record.sql); the schema holds it after the spec checks' part.
pub const ACK_PART: &str = include_str!("ack/record.sql");

/// The design session that listens for publish requests, and the requests
/// to publish the designs (lists/publish.sql); the schema holds it after the
/// acknowledgements' part.
pub const PUBLISH_PART: &str = include_str!("lists/publish.sql");

/// The item made for each stable Rust release (lists/rust_release.sql); the
/// schema holds it after the publish requests' part.
pub const RUST_RELEASE_PART: &str = include_str!("lists/rust_release.sql");

/// How the last check for a stable Rust release ended (lists/rust_check.sql);
/// the schema holds it after the Rust release items' part.
pub const RUST_CHECK_PART: &str = include_str!("lists/rust_check.sql");

/// The moments an item changed state or gained or lost a wait
/// (lists/item_event.sql); the schema holds it after the Rust checks' part.
pub const ITEM_EVENT_PART: &str = include_str!("lists/item_event.sql");

/// The record of every `builds land` run (land_run.sql); the schema holds it
/// after the items' events' part.
pub const LAND_RUN_PART: &str = include_str!("land_run.sql");

/// When each reviewer process of a review began and how long it ran
/// (review/exchange_time.sql); the schema holds it after the landings' part.
pub const EXCHANGE_TIME_PART: &str = include_str!("review/exchange_time.sql");

/// What each build host said about its load and memory over time
/// (host_sample.sql); the schema holds it after the reviewer processes' times.
pub const HOST_SAMPLE_PART: &str = include_str!("host_sample.sql");

/// The crates each `builds cargo` run named (cargo_run_crate.sql); the schema
/// holds it after the hosts' samples.
pub const CARGO_RUN_CRATE_PART: &str = include_str!("cargo_run_crate.sql");

/// The judge of the project's reviews (review/judge.sql); the schema holds
/// it after the crates of the cargo runs.
pub const JUDGE_PART: &str = include_str!("review/judge.sql");

/// Each change of a worktree card's dashboard state (card_state.sql); the
/// schema holds it after the judge's tables.
pub const CARD_STATE_PART: &str = include_str!("card_state.sql");

/// How each `builds cargo` run ended (cargo_run_outcome.sql); the schema holds
/// it after the cards' states.
pub const CARGO_RUN_OUTCOME_PART: &str = include_str!("cargo_run_outcome.sql");

/// The commit each `builds cargo` run ran on (cargo_run_commit.sql); the
/// schema holds it after the cargo runs' outcomes.
pub const CARGO_RUN_COMMIT_PART: &str = include_str!("cargo_run_commit.sql");

/// The commit each app build run built (app_build_commit.sql); the schema
/// holds it after the cargo runs' commits.
pub const APP_BUILD_COMMIT_PART: &str = include_str!("app_build_commit.sql");

/// What each failed hook check said (hook_check_failure.sql); the schema
/// holds it after the commits of the cargo runs and the app builds.
pub const HOOK_CHECK_FAILURE_PART: &str = include_str!("hook_check_failure.sql");

/// What each failed app build step said (app_build_step_failure.sql); the
/// schema holds it after what the failed hook checks said.
pub const APP_BUILD_STEP_FAILURE_PART: &str = include_str!("app_build_step_failure.sql");

/// What builds told the judge of the findings that waited for it
/// (review/judge_told.sql); the schema holds it after what the failed app
/// build steps said.
pub const JUDGE_TOLD_PART: &str = include_str!("review/judge_told.sql");

/// The branches the coordinator marked as mechanical work
/// (review/marked_mechanical.sql); the schema holds it after the circles of a
/// review board that surround a box.
pub const MARKED_MECHANICAL_PART: &str = include_str!("review/marked_mechanical.sql");

/// The shots prefixes an agent dropped from a branch's landing
/// (app_shots_drop.sql); the schema holds it after the branches marked as
/// mechanical work.
pub const APP_SHOTS_DROP_PART: &str = include_str!("app_shots_drop.sql");

/// What each shots step of an app build used (app_build_step_shots.sql); the
/// schema holds it after the shots prefixes dropped from a landing.
pub const APP_BUILD_STEP_SHOTS_PART: &str = include_str!("app_build_step_shots.sql");

/// The review calls that found an earlier finding still open.
pub const REVIEW_KEPT_OPEN_PART: &str = include_str!("review/kept_open.sql");

/// The index of the calls that kept a finding open (review/kept_open_finding.sql).
pub const REVIEW_KEPT_OPEN_FINDING_PART: &str = include_str!("review/kept_open_finding.sql");

/// The judge's corrections of the reasons it kept disputed findings.
pub const REVIEW_KEPT_CORRECTION_PART: &str = include_str!("review/kept_correction.sql");

/// The side where builds verified the finding's quote.
pub const REVIEW_FINDING_SITE_PART: &str = include_str!("review/finding_site.sql");

/// The resolved target each app build run was asked to build.
pub const APP_BUILD_REQUESTED_COMMIT_PART: &str = include_str!("app_build_requested_commit.sql");

/// The cached shots comparisons reused by app builds.
pub const APP_BUILD_REUSED_SHOTS_PART: &str = include_str!("app_build_reused_shots.sql");

/// The agents `builds agent run` started and their processes
/// (agent_record.sql); the schema holds it after the judge's corrections.
pub const AGENT_RECORD_PART: &str = include_str!("agent_record.sql");

/// What someone changed in an open item after its take, and which changes its
/// agent read (lists/item_change.sql); the schema holds it after the agents'
/// tables.
pub const ITEM_CHANGE_PART: &str = include_str!("lists/item_change.sql");

/// Why the merge base's saved run was missing for each shots step that built
/// it (app_build_base_misses.sql); the schema holds it after the item
/// changes.
pub const APP_BUILD_BASE_MISSES_PART: &str = include_str!("app_build_base_misses.sql");

/// An item's waits on items of other projects (lists/item_wait_foreign.sql);
/// the schema holds it after the shots cache's misses.
pub const ITEM_WAIT_FOREIGN_PART: &str = include_str!("lists/item_wait_foreign.sql");

/// The merge base each app build run built and whether it failed
/// (app_build_bases.sql); the schema holds it after the items' foreign waits.
pub const APP_BUILD_BASES_PART: &str = include_str!("app_build_bases.sql");

/// The most memory each app build step's processes had at once
/// (app_build_step_peaks.sql); the schema holds it after the merge bases.
pub const APP_BUILD_STEP_PEAKS_PART: &str = include_str!("app_build_step_peaks.sql");

/// Each part of the schema, in the order the schema holds them: the lists'
/// tables, then the hook stats', then the app-build timings', then the review's, then the hook checks'
/// starting loads, then the cargo runs', then
/// the kept work's, then the dropped items' work, then the spec checks', then
/// the acknowledgements', then the publish requests', then the Rust release
/// items', then the Rust checks', then the items' events, then the landings',
/// then the reviewer processes' times, then the hosts' samples, then the
/// crates of the cargo runs, then the judge's, then the cards' states, then
/// the cargo runs' outcomes, then the commits of the cargo runs and the app
/// builds, then what the failed hook checks said, then what the failed app
/// build steps said, then what builds told the judge, then the branches over the
/// review's cap. A table points at ones earlier or
/// later (SQLite resolves foreign keys when rows are written), but the order is
/// the one to read the schema in. A part that joins the schema goes at the end.
const SCHEMA_PARTS: [&str; 50] = [
    include_str!("lists/project.sql"),
    include_str!("lists/area.sql"),
    include_str!("lists/record.sql"),
    TAG_PART,
    include_str!("lists/question.sql"),
    include_str!("lists/decision.sql"),
    include_str!("lists/item.sql"),
    include_str!("lists/running.sql"),
    include_str!("lists/landing.sql"),
    include_str!("lists/store.sql"),
    HOOK_PART,
    APP_TIMING_PART,
    REVIEW_PART,
    HOOK_CHECK_STARTS_PART,
    CARGO_RUNS_PART,
    KEPT_WORK_PART,
    DROPPED_PART,
    SPEC_CHECK_PART,
    ACK_PART,
    PUBLISH_PART,
    RUST_RELEASE_PART,
    RUST_CHECK_PART,
    ITEM_EVENT_PART,
    LAND_RUN_PART,
    EXCHANGE_TIME_PART,
    HOST_SAMPLE_PART,
    CARGO_RUN_CRATE_PART,
    JUDGE_PART,
    CARD_STATE_PART,
    CARGO_RUN_OUTCOME_PART,
    CARGO_RUN_COMMIT_PART,
    APP_BUILD_COMMIT_PART,
    HOOK_CHECK_FAILURE_PART,
    APP_BUILD_STEP_FAILURE_PART,
    JUDGE_TOLD_PART,
    MARKED_MECHANICAL_PART,
    APP_SHOTS_DROP_PART,
    APP_BUILD_STEP_SHOTS_PART,
    REVIEW_KEPT_OPEN_PART,
    REVIEW_FINDING_SITE_PART,
    APP_BUILD_REQUESTED_COMMIT_PART,
    APP_BUILD_REUSED_SHOTS_PART,
    REVIEW_KEPT_CORRECTION_PART,
    AGENT_RECORD_PART,
    ITEM_CHANGE_PART,
    APP_BUILD_BASE_MISSES_PART,
    ITEM_WAIT_FOREIGN_PART,
    APP_BUILD_BASES_PART,
    APP_BUILD_STEP_PEAKS_PART,
    REVIEW_KEPT_OPEN_FINDING_PART,
];

/// The length of <parts> joined with a newline between each two.
const fn joined_len(parts: &[&str]) -> usize {
    let mut len = 0;
    let mut at = 0;
    while at < parts.len() {
        len += parts[at].len();
        at += 1;
    }
    len + parts.len() - 1
}

/// <parts> joined with a newline between each two, as the bytes of a text
/// <N> bytes long (`joined_len`).
const fn joined<const N: usize>(parts: &[&str]) -> [u8; N] {
    let mut out = [0u8; N];
    let mut written = 0;
    let mut part = 0;
    while part < parts.len() {
        if part > 0 {
            out[written] = b'\n';
            written += 1;
        }
        let bytes = parts[part].as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            out[written] = bytes[at];
            written += 1;
            at += 1;
        }
        part += 1;
    }
    assert!(written == N, "the joined parts fill the text");
    out
}

static SCHEMA_BYTES: [u8; joined_len(&SCHEMA_PARTS)] = joined(&SCHEMA_PARTS);

/// The whole schema: each part of `SCHEMA_PARTS`, in order, with a newline
/// between each two.
pub const SCHEMA: &str = match std::str::from_utf8(&SCHEMA_BYTES) {
    Ok(text) => text,
    Err(_) => panic!("the schema's parts are text, so their join is too"),
};

/// The stamp of today's schema, computed while the program compiles.
pub const STAMP: i64 = stamp_of_bytes(SCHEMA.as_bytes());

/// The whole schema (`SCHEMA`).
pub fn schema() -> String {
    SCHEMA.to_string()
}

/// <schema> as it was before the backlog (decision #751): with the stack's
/// held kind, the closing `deferred`, the item events without `backlog`, and
/// no table of the backlog. A schema that has those already is returned as it
/// is.
#[cfg(test)]
pub fn with_held_and_deferred(schema: String) -> String {
    let schema = match schema.find("CREATE TABLE item_backlog (") {
        Some(start) => {
            let end = start
                + schema[start..].find(") STRICT;").expect("the table ends")
                + ") STRICT;".len();
            format!("{}{}", &schema[..start], &schema[end..])
        }
        None => schema,
    };
    [
        (
            "kind IN ('question', 'your-step')",
            "kind IN ('question', 'your-step', 'held')",
        ),
        (
            "how IN ('answered', 'settled', 'done', 'done-unrecorded', 'landed', 'finished', 'dropped', 'moved-to-stack')",
            "how IN ('answered', 'settled', 'done', 'done-unrecorded', 'landed', 'finished', 'dropped', 'deferred', 'moved-to-stack')",
        ),
        (
            "WHEN 'question' THEN how IN ('answered', 'settled', 'done', 'done-unrecorded', 'dropped')",
            "WHEN 'question' THEN how IN ('answered', 'settled', 'done', 'done-unrecorded', 'dropped', 'deferred')",
        ),
        (
            "WHEN 'item' THEN how IN ('landed', 'finished', 'dropped', 'moved-to-stack')",
            "WHEN 'item' THEN how IN ('landed', 'finished', 'dropped', 'deferred', 'moved-to-stack')",
        ),
        (
            "(how IN ('settled', 'done', 'finished', 'dropped')) = (reason",
            "(how IN ('settled', 'done', 'finished', 'dropped', 'deferred')) = (reason",
        ),
        (
            "'running', 'backlog', 'wait-gained'",
            "'running', 'wait-gained'",
        ),
    ]
    .iter()
    .fold(schema, |schema, (new, old)| schema.replace(new, old))
}

/// <schema> as it was before a finding that a review closed could close
/// again: `review_closed` held one row for each finding. A schema that has
/// that already is returned as it is.
#[cfg(test)]
pub fn with_closed_once(schema: String) -> String {
    schema.replace(
        "CREATE TABLE review_closed (
    finding_id INTEGER NOT NULL REFERENCES review_finding (id),
    run_id INTEGER NOT NULL REFERENCES review_run (id),
    PRIMARY KEY (finding_id, run_id)
) STRICT, WITHOUT ROWID;",
        "CREATE TABLE review_closed (
    finding_id INTEGER PRIMARY KEY REFERENCES review_finding (id),
    run_id INTEGER NOT NULL REFERENCES review_run (id)
) STRICT;",
    )
}

/// Today's schema as it was before a finding that a review closed could
/// close again.
#[cfg(test)]
pub fn schema_before_reopen() -> String {
    with_closed_once(without_base_misses(without_foreign_waits(
        schema_before_agent_item_given(),
    )))
}

/// Today's schema as it was before the backlog.
#[cfg(test)]
pub fn schema_before_backlog() -> String {
    with_held_and_deferred(with_closed_once(without_base_misses(
        without_foreign_waits(schema_before_agent_item_given()),
    )))
}

/// The table of the `--shots` runs' findings, which every schema held
/// between the design changes' recording sessions and the review's tables
/// until builds kept the runs on the build volume (shots_cache.rs).
#[cfg(test)]
pub const SHOT_FINDINGS_TABLE: &str = "CREATE TABLE IF NOT EXISTS shot_findings (
    repo TEXT NOT NULL CHECK (repo <> ''),
    commit_id TEXT NOT NULL CHECK (commit_id <> ''),
    platform TEXT NOT NULL CHECK (platform IN ('mac', 'android')),
    prefix TEXT NOT NULL CHECK (prefix <> ''),
    shots_version TEXT NOT NULL CHECK (shots_version <> ''),
    recorded_at INTEGER NOT NULL CHECK (recorded_at > 0),
    exit_code INTEGER NOT NULL CHECK (exit_code >= 0),
    findings TEXT NOT NULL,
    PRIMARY KEY (repo, commit_id, platform, prefix, shots_version)
) STRICT, WITHOUT ROWID;";

/// <schema> as it was before builds kept the shots runs on the build volume:
/// with the shot findings' table before the review's tables.
#[cfg(test)]
pub fn with_shot_findings(schema: String) -> String {
    match schema.find("CREATE TABLE review_landing (") {
        Some(at) => format!("{}{SHOT_FINDINGS_TABLE}\n{}", &schema[..at], &schema[at..]),
        None => format!("{schema}\n{SHOT_FINDINGS_TABLE}"),
    }
}

/// The table of the review's texts, which every schema held between the
/// review's calls and exchanges until builds kept the texts on the build volume
/// (review/texts.rs).
#[cfg(test)]
const REVIEW_TEXT_TABLE: &str = "CREATE TABLE review_text (
    hash TEXT PRIMARY KEY,
    text TEXT NOT NULL
) STRICT;
";

/// <schema> as it was before builds kept the review texts on the build
/// volume: with the texts' table, the references to it, and each exchange's
/// answer in place of its hash. A schema with no review tables is returned as
/// it is.
#[cfg(test)]
pub fn with_review_texts(schema: String) -> String {
    const EXCHANGE: &str = "CREATE TABLE review_exchange (";
    const HASHES: &str = "    system_hash TEXT NOT NULL,\n    message_hash TEXT NOT NULL,\n    output_hash TEXT NOT NULL,\n";
    const PROMPT: &str = "    prompt TEXT NOT NULL,\n";
    if !schema.contains(EXCHANGE) {
        return schema;
    }
    assert_eq!(schema.matches(HASHES).count(), 1);
    assert_eq!(schema.matches(PROMPT).count(), 1);
    schema
        .replacen(
            HASHES,
            "    system_hash TEXT NOT NULL REFERENCES review_text (hash),\n    message_hash TEXT NOT NULL REFERENCES review_text (hash),\n    output TEXT NOT NULL,\n",
            1,
        )
        .replacen(
            PROMPT,
            "    prompt TEXT NOT NULL REFERENCES review_text (hash),\n",
            1,
        )
        .replacen(EXCHANGE, &format!("{REVIEW_TEXT_TABLE}{EXCHANGE}"), 1)
}

/// The acknowledgements' table as it was before nothing read the time of an
/// acknowledgement, with its comment.
#[cfg(test)]
const ACK_TABLE_WITH_TIME: &str =
    "-- Each agent's last acknowledgement of the text: the version of the text it
-- read and when.
CREATE TABLE ack (
    session TEXT NOT NULL CONSTRAINT ack_session_is_named CHECK (session <> ''),
    agent TEXT NOT NULL CONSTRAINT ack_agent_is_named CHECK (agent <> ''),
    version TEXT NOT NULL CONSTRAINT ack_version_is_named CHECK (version <> ''),
    at INTEGER NOT NULL,
    PRIMARY KEY (session, agent)
) STRICT, WITHOUT ROWID;";

/// The table of the sections a reading held, with its comment, as it was
/// before every reading held the whole text.
#[cfg(test)]
const ACK_READING_SECTION_TABLE: &str = "-- The sections a reading holds, by name, in the order its parts show them:
-- every section of the text, or only those that changed since the version
-- of that text the agent last acknowledged.
CREATE TABLE ack_reading_section (
    session TEXT NOT NULL,
    agent TEXT NOT NULL,
    position INTEGER NOT NULL CONSTRAINT ack_reading_section_position_counts_from_one CHECK (position >= 1),
    name TEXT NOT NULL CONSTRAINT ack_reading_section_name_is_named CHECK (name <> ''),
    PRIMARY KEY (session, agent, position),
    UNIQUE (session, agent, name),
    FOREIGN KEY (session, agent) REFERENCES ack_reading (session, agent) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

";

/// The review page's entry table as it was before an entry could be a
/// component's preview: every entry is a board with a theme.
#[cfg(test)]
const REVIEW_BOARD_ONLY_BOARDS: &str = "CREATE TABLE review_board (
    design_id INTEGER NOT NULL,
    position INTEGER NOT NULL CONSTRAINT review_board_position_not_negative CHECK (position >= 0),
    board TEXT NOT NULL CONSTRAINT review_board_is_a_board_file CHECK (board NOT GLOB '*#*' AND board NOT GLOB '*/'),
    caption TEXT NOT NULL CONSTRAINT review_board_caption_says_something CHECK (trim(caption) <> ''),
    theme TEXT NOT NULL CONSTRAINT review_board_theme_known CHECK (theme IN ('light', 'dark')),
    show_now INTEGER NOT NULL CONSTRAINT review_board_show_now_is_a_flag CHECK (show_now IN (0, 1)),
    PRIMARY KEY (design_id, position),
    CONSTRAINT review_board_is_on_a_section FOREIGN KEY (design_id) REFERENCES review_section (design_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;";

/// The comment and table of the deleted places as the schema had them when a
/// change could delete only boards.
#[cfg(test)]
const DELETED_BOARDS_ONLY: &str = "-- A board the change deletes: a board place of its range that is no file at the
-- range's last commit. It needs no answer, canvas link or place on the review
-- page, which names it as deleted.
CREATE TABLE design_deleted (
    design_id INTEGER NOT NULL REFERENCES design (id) ON DELETE CASCADE,
    path TEXT NOT NULL CONSTRAINT design_deleted_path_is_a_board_file CHECK (path NOT GLOB '*#*' AND path NOT GLOB '*/'),
    PRIMARY KEY (design_id, path)
) STRICT, WITHOUT ROWID;";

/// <schema> without the table of what the shots steps used, the last part of
/// the schema.
#[cfg(test)]
fn without_step_shots(schema: String) -> String {
    with_kept_met(with_no_judge_agent(with_required_cpu(
        without_unreported_usage(schema.replacen(&format!("\n{APP_BUILD_STEP_SHOTS_PART}"), "", 1)),
    )))
}

#[cfg(test)]
fn without_unreported_usage(mut schema: String) -> String {
    for table in ["review_call", "review_exchange", "spec_check"] {
        for counter in ["in", "out", "cached", "written"] {
            let start = format!("tokens_{counter} INTEGER");
            let constraint = format!(" CONSTRAINT {table}_tokens_{counter}_not_negative");
            schema = schema.replace(
                &format!("{start}{constraint}"),
                &format!("{start} NOT NULL{constraint}"),
            );
        }
        for counter in ["uncached", "reasoning"] {
            let column = format!(
                ",\n    tokens_{counter} INTEGER CONSTRAINT {table}_tokens_{counter}_not_negative CHECK (tokens_{counter} >= 0)"
            );
            schema = schema.replace(&column, "");
        }
    }
    schema.replacen(
        "cost_microdollars INTEGER CONSTRAINT spec_check_cost_not_negative",
        "cost_microdollars INTEGER NOT NULL CONSTRAINT spec_check_cost_not_negative",
        1,
    )
}

/// Derives uncached input from the counters that legacy stores kept.
pub const LEGACY_UNCACHED_INPUT: &str = "CASE WHEN tokens_in - tokens_cached >= tokens_written THEN tokens_in - tokens_cached - tokens_written END";

/// Assignments that remove all legacy counters when the reviewer reported none.
pub const CLEAR_LEGACY_TOKENS: &str = "tokens_in = NULL, tokens_out = NULL, tokens_cached = NULL, tokens_written = NULL, tokens_uncached = NULL";

/// The schema before review records could omit usage and spec-check cost.
#[cfg(test)]
pub fn schema_before_unreported_usage() -> String {
    without_unreported_usage(schema_before_codex_inboxes())
}

/// <schema> as it was before a change could delete a component: with the
/// deleted places' table refusing a folder, and without what the shots steps
/// used (`schema_before_app_build_step_shots`). A schema with no such table
/// is returned as it is. Every older schema than today's goes through this
/// function.
#[cfg(test)]
pub fn with_deleted_boards_only(schema: String) -> String {
    let schema = without_at_merge_base(without_step_shots(schema));
    with_table_as(
        schema,
        "-- A board or component the change deletes",
        ") STRICT, WITHOUT ROWID;",
        DELETED_BOARDS_ONLY,
    )
}

/// <schema> as it was before the app build steps' table kept whether a step
/// ran at the merge base: without its `at_merge_base` column.
#[cfg(test)]
pub fn without_at_merge_base(schema: String) -> String {
    schema.replacen(
        "    at_merge_base INTEGER CHECK (at_merge_base IN (0, 1)),\n",
        "",
        1,
    )
}

/// The inbox tables before a destination could name a Codex thread.
#[cfg(test)]
fn with_claude_inboxes(mut schema: String) -> String {
    const DESIGN_SESSION: &str = r#"CREATE TABLE IF NOT EXISTS design_session (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    -- The session's inbox socket (CLAUDE_CODE_MESSAGING_SOCKET).
    socket TEXT NOT NULL CONSTRAINT design_session_socket_is_absolute CHECK (substr(socket, 1, 1) = '/'),
    -- CLAUDE_CODE_MESSAGING_TOKEN; NULL when the session had none.
    token TEXT CONSTRAINT design_session_token_says_something CHECK (token IS NULL OR trim(token) <> ''),
    -- What the one send of the approval found: NULL before it is sent, then
    -- `delivered` (the socket took the message) or `ended` (no session listens
    -- on the socket any more). Nothing sends again; an amend clears it.
    told TEXT CONSTRAINT design_session_told_known CHECK (told IS NULL OR told IN ('delivered', 'ended'))
) STRICT;"#;
    const DESIGN_LISTENER: &str = r#"CREATE TABLE design_listener (
    singleton INTEGER PRIMARY KEY CONSTRAINT design_listener_is_single CHECK (singleton = 1),
    -- The session's inbox socket (CLAUDE_CODE_MESSAGING_SOCKET).
    socket TEXT NOT NULL CONSTRAINT design_listener_socket_is_absolute CHECK (substr(socket, 1, 1) = '/'),
    -- CLAUDE_CODE_MESSAGING_TOKEN; NULL when the session had none.
    token TEXT CONSTRAINT design_listener_token_says_something CHECK (token IS NULL OR trim(token) <> ''),
    at INTEGER NOT NULL,
    by TEXT NOT NULL CONSTRAINT design_listener_by_is_named CHECK (trim(by) <> '')
) STRICT;"#;
    const REVIEW_JUDGE: &str = r#"CREATE TABLE review_judge (
    singleton INTEGER PRIMARY KEY CONSTRAINT review_judge_is_single CHECK (singleton = 1),
    -- The session's inbox socket (CLAUDE_CODE_MESSAGING_SOCKET).
    socket TEXT NOT NULL CONSTRAINT review_judge_socket_is_absolute CHECK (substr(socket, 1, 1) = '/'),
    -- CLAUDE_CODE_MESSAGING_TOKEN; NULL when the session had none.
    token TEXT CONSTRAINT review_judge_token_says_something CHECK (token IS NULL OR trim(token) <> ''),
    -- The session's Claude Code session id, which is also the agent id of
    -- its main agent: only a session's main agent judges.
    session TEXT NOT NULL CONSTRAINT review_judge_session_is_named CHECK (session <> ''),
    at INTEGER NOT NULL,
    by TEXT NOT NULL CONSTRAINT review_judge_by_is_named CHECK (trim(by) <> '')
) STRICT;"#;
    for (start, old) in [
        (
            "CREATE TABLE IF NOT EXISTS design_session (",
            DESIGN_SESSION,
        ),
        ("CREATE TABLE design_listener (", DESIGN_LISTENER),
        (
            "CREATE TABLE publish_request (",
            crate::lists::publish::PUBLISH_REQUEST,
        ),
        ("CREATE TABLE review_judge (", REVIEW_JUDGE),
        (
            "CREATE TABLE review_branch_agent (",
            crate::review::judge::REVIEW_BRANCH_AGENT,
        ),
    ] {
        schema = with_table_as(schema, start, ") STRICT;", old);
    }
    schema
}

#[cfg(test)]
pub fn schema_before_codex_inboxes() -> String {
    with_claude_inboxes(schema_before_review_kept_open())
}

/// <schema> as it was before a review landing could end abandoned: with the
/// landing's table and its unique index as they were.
#[cfg(test)]
pub fn with_landing_not_abandoned(schema: String) -> String {
    const TABLE: &str = "CREATE TABLE review_landing (";
    const OPEN_ONCE: &str = "CREATE UNIQUE INDEX review_landing_open_once";
    if !schema.contains(TABLE) {
        return schema;
    }
    let table = statement(&schema, TABLE, ") STRICT;").to_string();
    let open_once = statement(&schema, OPEN_ONCE, ";").to_string();
    schema
        .replacen(
            &table,
            "CREATE TABLE review_landing (
    id INTEGER PRIMARY KEY,
    key TEXT NOT NULL CONSTRAINT review_landing_key_says_something CHECK (trim(key) <> ''),
    repo TEXT NOT NULL REFERENCES repo (name),
    opened_at INTEGER NOT NULL,
    reviewed_run INTEGER REFERENCES review_run (id),
    landed_at INTEGER,
    landed_run INTEGER REFERENCES review_run (id),
    CONSTRAINT review_landing_landed_whole CHECK ((landed_at IS NULL) = (landed_run IS NULL))
) STRICT;",
            1,
        )
        .replacen(
            &open_once,
            "CREATE UNIQUE INDEX review_landing_open_once ON review_landing (repo, key) WHERE landed_at IS NULL;",
            1,
        )
}

/// The schema as it was before a review landing could end abandoned.
#[cfg(test)]
pub fn schema_before_landing_abandoned() -> String {
    with_landing_not_abandoned(schema_before_app_build_requested_commit())
}

#[cfg(test)]
pub fn schema_before_app_build_requested_commit() -> String {
    joined_before(APP_BUILD_REQUESTED_COMMIT_PART)
}

/// The schema before app builds recorded reused shots comparisons.
#[cfg(test)]
pub fn schema_before_reused_shots() -> String {
    joined_before(APP_BUILD_REUSED_SHOTS_PART)
}

#[cfg(test)]
pub fn schema_before_review_kept_open() -> String {
    text_before(REVIEW_KEPT_OPEN_PART)
}

#[cfg(test)]
pub fn schema_before_finding_site() -> String {
    text_before(REVIEW_FINDING_SITE_PART)
}

/// The schema as it was before the app build steps' table kept whether a step
/// ran at the merge base.
#[cfg(test)]
pub fn schema_before_app_build_at_merge_base() -> String {
    without_at_merge_base(without_step_shots(schema_before_codex_inboxes()))
}

/// The schema as it was before a change could delete a component.
#[cfg(test)]
pub fn schema_before_deleted_place() -> String {
    with_deleted_boards_only(schema_before_codex_inboxes())
}

/// <schema> as it was before a review page's entry could be a component's
/// preview. A schema with no such table is returned as it is. It also puts
/// back the deleted places' boards-only table (`with_deleted_boards_only`),
/// so each older schema has it.
#[cfg(test)]
pub fn with_review_boards_only(schema: String) -> String {
    let schema = with_deleted_boards_only(schema);
    with_table_as(
        schema,
        "CREATE TABLE review_board (",
        ") STRICT, WITHOUT ROWID;",
        REVIEW_BOARD_ONLY_BOARDS,
    )
}

/// The schema as it was before a review page's entry could be a component's
/// preview.
#[cfg(test)]
pub fn schema_before_review_component() -> String {
    with_review_boards_only(schema_before_codex_inboxes())
}

/// <schema> as it was before nothing read the time of an acknowledgement or
/// the sections of a reading: with the acknowledgements' table keeping the
/// time and the table of a reading's sections. A schema with no
/// acknowledgements' table is returned as it is. Every older schema than
/// today's goes through this function, so it also puts back the review
/// page's boards-only entry table (`with_review_boards_only`).
#[cfg(test)]
pub fn with_ack_unread(schema: String) -> String {
    let schema = with_review_boards_only(schema);
    const START: &str = "-- Each agent's last acknowledgement of the text: the version of the text it\n-- read.\nCREATE TABLE ack (";
    const TOKENS: &str = "-- The tokens of a reading.";
    if !schema.contains(START) {
        return schema;
    }
    let table = format!(
        "{}{}",
        "-- Each agent's last acknowledgement of the text: the version of the text it\n-- read.\n",
        statement(&schema, "CREATE TABLE ack (", ") STRICT, WITHOUT ROWID;")
    );
    schema.replacen(&table, ACK_TABLE_WITH_TIME, 1).replacen(
        TOKENS,
        &format!("{ACK_READING_SECTION_TABLE}{TOKENS}"),
        1,
    )
}

/// The schema as it was before nothing read the time of an acknowledgement or
/// the sections of a reading.
#[cfg(test)]
pub fn schema_before_ack_unread() -> String {
    with_ack_unread(schema_before_codex_inboxes())
}

/// The table of a reading's made-up words as it was before a reading's parts
/// were chained by tokens.
#[cfg(test)]
const ACK_WORD_TABLE: &str = "CREATE TABLE ack_word (
    session TEXT NOT NULL,
    agent TEXT NOT NULL,
    part INTEGER NOT NULL CONSTRAINT ack_word_part_counts_from_one CHECK (part >= 1),
    position INTEGER NOT NULL CONSTRAINT ack_word_position_counts_from_one CHECK (position >= 1),
    word TEXT NOT NULL CONSTRAINT ack_word_is_a_word CHECK (word <> '' AND word NOT GLOB '*[^a-z]*'),
    PRIMARY KEY (session, agent, part, position),
    FOREIGN KEY (session, agent) REFERENCES ack_reading (session, agent) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;";

/// <schema> as it was before a reading's parts were chained by tokens: with
/// the made-up words' table in place of the tokens' table. A schema with no
/// such table is returned as it is.
#[cfg(test)]
pub fn with_ack_words(schema: String) -> String {
    let schema = with_ack_unread(schema);
    with_table_as(
        schema,
        "CREATE TABLE ack_token (",
        ") STRICT, WITHOUT ROWID;",
        ACK_WORD_TABLE,
    )
}

/// The schema as it was before a reading's parts were chained by tokens.
#[cfg(test)]
pub fn schema_before_ack_tokens() -> String {
    with_ack_words(schema_before_codex_inboxes())
}

/// The table of the agents' acknowledgements as it was before the text left
/// out the CLAUDE.md files: keyed by the repo whose CLAUDE.md the text held,
/// with an index for the text of each repo and one for the text of none.
#[cfg(test)]
const ACK_TABLE_WITH_REPO: &str = "CREATE TABLE ack (
    session TEXT NOT NULL CONSTRAINT ack_session_is_named CHECK (session <> ''),
    agent TEXT NOT NULL CONSTRAINT ack_agent_is_named CHECK (agent <> ''),
    repo TEXT CONSTRAINT ack_repo_is_named CHECK (repo <> ''),
    version TEXT NOT NULL CONSTRAINT ack_version_is_named CHECK (version <> ''),
    at INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX ack_of_repo ON ack (session, agent, repo) WHERE repo IS NOT NULL;
CREATE UNIQUE INDEX ack_of_no_repo ON ack (session, agent) WHERE repo IS NULL;";

/// <schema> as it was before the text left out the CLAUDE.md files: with the
/// acknowledgements' table keyed by repo, and the made-up words' table (which
/// that schema held). A schema with no such table is returned as it is.
#[cfg(test)]
pub fn with_ack_repo(schema: String) -> String {
    let schema = with_ack_words(schema);
    with_table_as(
        schema,
        "CREATE TABLE ack (",
        ") STRICT, WITHOUT ROWID;",
        ACK_TABLE_WITH_REPO,
    )
}

/// The schema as it was before the text left out the CLAUDE.md files: every
/// part, with the acknowledgements' table keyed by repo.
#[cfg(test)]
pub fn schema_before_ack_repo() -> String {
    with_ack_repo(schema_before_codex_inboxes())
}

/// The schema as it was before <part> joined it: the parts of
/// `SCHEMA_PARTS` before <part>, with a newline between each two, and the
/// shot findings' table and the review texts' table and references, which
/// every such schema held.
#[cfg(test)]
fn schema_before(part: &str) -> String {
    with_ack_repo(with_review_texts(with_shot_findings(with_claude_inboxes(
        text_before(part),
    ))))
}

/// The parts of `SCHEMA_PARTS` before <part>, joined as `SCHEMA` joins them,
/// with the review landings' table as it was before a landing could end
/// abandoned.
#[cfg(test)]
fn text_before(part: &str) -> String {
    with_landing_not_abandoned(joined_before(part))
}

/// The parts of `SCHEMA_PARTS` before <part>, joined as `SCHEMA` joins them,
/// with the acknowledged versions' table as it was before builds stopped
/// keeping the time of each (`with_ack_version_time`).
#[cfg(test)]
fn joined_before(part: &str) -> String {
    with_kept_met(with_no_judge_agent(with_required_cpu(
        with_held_and_deferred(with_closed_once(with_ack_version_time(with_listed_lanes(
            with_spec_decided(parts_before(part).join("\n")),
        )))),
    )))
}

/// <schema> as it was before an app build run and a dropped shots prefix could
/// name any app as their lane: with the checks that took only `mac` and
/// `android`. A schema with neither table is returned as it is.
#[cfg(test)]
pub fn with_listed_lanes(schema: String) -> String {
    const NAMED: &str = "CHECK (length(CAST(lane AS BLOB)) <= 32 AND lane NOT GLOB '*[^-a-z0-9]*' AND '-' || lane || '-' NOT GLOB '*--*')";
    schema.replace(NAMED, "CHECK (lane IN ('mac', 'android'))")
}

/// The schema as it was before an app build run and a dropped shots prefix
/// could name any app as their lane.
#[cfg(test)]
pub fn schema_before_named_lanes() -> String {
    with_listed_lanes(schema_before_no_spec_decided())
}

/// <schema> as it was before a spec check stopped keeping the decision or
/// question a take gave for a conflict: with the columns that named it. A
/// schema with no spec checks' table, or with the columns, is returned as it
/// is.
#[cfg(test)]
pub fn with_spec_decided(schema: String) -> String {
    const START: &str = "CREATE TABLE spec_check (";
    const END: &str = ") STRICT;";
    if !schema.contains(START) {
        return schema;
    }
    let table = statement(&schema, START, END);
    if table.contains("decided_id") {
        return schema;
    }
    let old = table.replacen(
        "    failure TEXT\n",
        "    failure TEXT,
    decided_id INTEGER,
    decided_kind TEXT CONSTRAINT spec_check_decided_by_a_decision_or_question CHECK (decided_kind IN ('decision', 'question')),
    CONSTRAINT spec_check_decided_whole CHECK ((decided_id IS NULL) = (decided_kind IS NULL)),
    CONSTRAINT spec_check_decided_names_its_record FOREIGN KEY (decided_id, decided_kind) REFERENCES record (id, kind)
",
        1,
    );
    with_table_as(schema, START, END, &old)
}

/// The schema as it was before a spec check stopped keeping the decision or
/// question a take gave for a conflict.
#[cfg(test)]
pub fn schema_before_no_spec_decided() -> String {
    with_spec_decided(schema_before_app_build_bases())
}

/// <schema> as it was before builds recorded the merge base each app build
/// built: without that table, the last part of the schema.
#[cfg(test)]
pub fn without_app_build_bases(schema: String) -> String {
    schema.replacen(&format!("\n{APP_BUILD_BASES_PART}"), "", 1)
}

/// The schema as it was before builds recorded the merge base each app build
/// built.
#[cfg(test)]
pub fn schema_before_app_build_bases() -> String {
    without_app_build_bases(schema_before_app_build_step_peaks())
}

/// The schema as it was before builds recorded the most memory each app
/// build step's processes had at once: without that table, the last part of
/// the schema, and with a CPU time for every step.
#[cfg(test)]
pub fn schema_before_app_build_step_peaks() -> String {
    with_kept_met(with_no_judge_agent(with_required_cpu(
        schema_with_design().replacen(&format!("\n{APP_BUILD_STEP_PEAKS_PART}"), "", 1),
    )))
}

/// <schema> as it was before `builds agent run` could start a judge: an agent
/// was an implementing agent or a planner, and had a brief.
#[cfg(test)]
pub fn with_no_judge_agent(schema: String) -> String {
    schema
        .replacen(
            "CHECK (role IN ('implementing', 'planner', 'judge'))",
            "CHECK (role IN ('implementing', 'planner'))",
            1,
        )
        .replacen(
            "    brief TEXT CHECK (brief <> ''),",
            "    brief TEXT NOT NULL CHECK (brief <> ''),",
            1,
        )
        .replacen(
            "    CHECK ((context_window IS NULL) OR (context_tokens IS NOT NULL)),\n    CHECK ((role = 'judge') = (brief IS NULL))\n",
            "    CHECK ((context_window IS NULL) OR (context_tokens IS NOT NULL))\n",
            1,
        )
}

/// <schema> as it was before the dashboard's cards had no `kept-met` state.
#[cfg(test)]
pub fn with_kept_met(schema: String) -> String {
    schema.replacen(
        "'kept', 'kept-waiting', 'gone'",
        "'kept', 'kept-waiting', 'kept-met', 'gone'",
        1,
    )
}

/// The schema as it was before the dashboard's cards had no `kept-met`
/// state.
#[cfg(test)]
pub fn schema_before_no_kept_met() -> String {
    with_kept_met(schema_before_kept_open_finding())
}

/// The schema as it was before builds indexed the calls that kept a finding
/// open.
#[cfg(test)]
pub fn schema_before_kept_open_finding() -> String {
    schema().replacen(&format!("\n{REVIEW_KEPT_OPEN_FINDING_PART}"), "", 1)
}

/// The schema as it was before `builds agent run` could start a judge.
#[cfg(test)]
pub fn schema_before_judge_agent() -> String {
    with_kept_met(with_no_judge_agent(schema_with_design()))
}

/// <schema> as it was before an app build step could lack a CPU time: with the
/// column that every step filled.
#[cfg(test)]
pub fn with_required_cpu(schema: String) -> String {
    schema.replacen(
        "    cpu_ms INTEGER CHECK (cpu_ms >= 0),",
        "    cpu_ms INTEGER NOT NULL CHECK (cpu_ms >= 0),",
        1,
    )
}

/// <schema> with the statement that starts with <start> and ends with <end>
/// replaced by <old>, its text as an older schema had it. A schema with no
/// such statement is returned as it is.
#[cfg(test)]
fn with_table_as(schema: String, start: &str, end: &str, old: &str) -> String {
    if !schema.contains(start) {
        return schema;
    }
    let table = statement(&schema, start, end).to_string();
    schema.replacen(&table, old, 1)
}

/// <schema> as it was before builds stopped keeping the time at which an agent
/// last acknowledged each version: with the time in the acknowledged
/// versions' table, and with the tables that the later moves changed as they
/// were before them (`with_running_without_tier`). `joined_before` and
/// `schema_before_ack_version_time` call it.
#[cfg(test)]
pub fn with_ack_version_time(schema: String) -> String {
    with_table_as(
        with_running_without_tier(schema),
        "CREATE TABLE ack_version (",
        ") STRICT, WITHOUT ROWID;",
        crate::ack::record::tests::ACK_VERSION_WITH_TIME,
    )
}

/// The schema as it was before builds stopped keeping the time at which an
/// agent last acknowledged each version.
#[cfg(test)]
pub fn schema_before_ack_version_time() -> String {
    with_ack_version_time(schema_before_item_change())
}

/// <schema> as it was before running items recorded the tier of model they
/// take, and before the later moves (`with_kept_open_without_reason`). A schema
/// with no such table is returned as it is.
#[cfg(test)]
pub fn with_running_without_tier(schema: String) -> String {
    with_table_as(
        with_kept_open_without_reason(schema),
        "CREATE TABLE running (",
        ") STRICT;",
        crate::lists::running::tests::RUNNING_WITHOUT_TIER,
    )
}

/// The schema as it was before running items recorded the tier of model they
/// take.
#[cfg(test)]
pub fn schema_before_running_tier() -> String {
    with_running_without_tier(schema_before_item_change())
}

/// <schema> as it was before review calls recorded the reason of each verdict
/// that kept a finding open. A schema with no such table is returned as it is.
#[cfg(test)]
pub fn with_kept_open_without_reason(schema: String) -> String {
    with_table_as(
        without_kept_correction(schema),
        "CREATE TABLE review_kept_open (",
        ") STRICT, WITHOUT ROWID;",
        crate::review::kept_open::tests::KEPT_OPEN_WITHOUT_REASON,
    )
}

/// The design changes' table of board links as every schema held it until a
/// design change stopped keeping the canvas link of each board (decision
/// #702).
#[cfg(test)]
const DESIGN_BOARD_TABLE: &str = "-- A board place's link on the published canvas.
CREATE TABLE design_board (
    design_id INTEGER NOT NULL,
    path TEXT NOT NULL CONSTRAINT design_board_path_is_a_board_file CHECK (path NOT GLOB '*#*' AND path NOT GLOB '*/'),
    link TEXT NOT NULL CONSTRAINT design_board_link_says_something CHECK (trim(link) <> ''),
    PRIMARY KEY (design_id, path),
    CONSTRAINT design_board_is_a_place FOREIGN KEY (design_id, path) REFERENCES design_place (design_id, path) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;

";

/// <schema> as it was before builds recorded when each agent was given each
/// item: without that column.
#[cfg(test)]
pub fn without_agent_item_given(schema: String) -> String {
    schema.replacen(
        "    given_at INTEGER NOT NULL CHECK (given_at > 0),\n",
        "",
        1,
    )
}

/// The schema as it was before builds recorded when each agent was given each
/// item.
#[cfg(test)]
pub fn schema_before_agent_item_given() -> String {
    without_agent_item_given(schema_before_named_lanes())
}

/// <schema> as it was before builds recorded why the merge base's saved run
/// was missing: without that table, the last part of the schema.
#[cfg(test)]
pub fn without_base_misses(schema: String) -> String {
    schema.replacen(&format!("\n{APP_BUILD_BASE_MISSES_PART}"), "", 1)
}

/// The schema as it was before builds recorded why the merge base's saved
/// run was missing.
#[cfg(test)]
pub fn schema_before_base_misses() -> String {
    without_base_misses(without_foreign_waits(schema_before_agent_item_given()))
}

/// <schema> as it was before an item could wait on an item of another
/// project: without that table, the last part of the schema.
#[cfg(test)]
pub fn without_foreign_waits(schema: String) -> String {
    schema.replacen(&format!("\n{ITEM_WAIT_FOREIGN_PART}"), "", 1)
}

/// The schema as it was before an item could wait on an item of another
/// project.
#[cfg(test)]
pub fn schema_before_foreign_waits() -> String {
    without_foreign_waits(schema_before_agent_item_given())
}

/// <schema> as it was before item changes were recorded: without their
/// tables, the last part of the schema.
#[cfg(test)]
pub fn without_item_change(schema: String) -> String {
    schema.replacen(&format!("\n{ITEM_CHANGE_PART}"), "", 1)
}

/// The schema as it was before item changes were recorded.
#[cfg(test)]
pub fn schema_before_item_change() -> String {
    with_held_and_deferred(with_closed_once(without_item_change(without_base_misses(
        without_foreign_waits(schema_before_agent_item_given()),
    ))))
}

/// <schema> as it was before the agents `builds agent run` starts were
/// recorded: without their tables, the last part of the schema.
#[cfg(test)]
pub fn without_agent_record(schema: String) -> String {
    let part = with_no_judge_agent(without_agent_item_given(AGENT_RECORD_PART.to_string()));
    without_agent_item_given(schema).replacen(&format!("\n{part}"), "", 1)
}

/// The schema as it was before the agents `builds agent run` starts were
/// recorded.
#[cfg(test)]
pub fn schema_before_agent_record() -> String {
    with_over_cap(without_agent_record(schema_before_item_change()))
}

/// <schema> as it was before a design change stopped keeping the canvas link
/// of each board: with the links' table before the review page's table, and
/// the comments of the schema that the move reworded as they were. A schema
/// that lacks the design or project part fails: every caller holds both.
#[cfg(test)]
pub fn with_board_links(schema: String) -> String {
    const NEXT: &str = "-- The review page's heading: one per design change.";
    let replaced = |schema: String, new: &str, old: &str| {
        assert!(schema.contains(new), "the schema holds no {new:?}");
        schema.replacen(new, old, 1)
    };
    let schema = replaced(
        schema,
        "It needs no answer or place on the\n-- review page,",
        "It needs no answer, canvas link or\n-- place on the review page,",
    );
    let schema = replaced(
        schema,
        "canvas: the\n    -- dashboard's Publish to claude.ai form takes its designs. 0",
        "canvas: each of\n    -- its design changes gives every board's canvas link. 0",
    );
    let at = schema
        .find(NEXT)
        .unwrap_or_else(|| panic!("the schema holds no {NEXT:?}"));
    format!("{}{DESIGN_BOARD_TABLE}{}", &schema[..at], &schema[at..])
}

/// The schema as it was before a design change stopped keeping the canvas
/// link of each board.
#[cfg(test)]
pub fn schema_before_no_board_link() -> String {
    with_over_cap(with_board_links(without_agent_record(
        schema_before_item_change(),
    )))
}

/// <schema> as it was before the judge could correct the reason it kept a
/// finding: without the corrections' table, the last part of the schema, and
/// with the board links' table every schema then held.
#[cfg(test)]
pub fn without_kept_correction(schema: String) -> String {
    with_over_cap(with_board_links(without_agent_record(schema).replacen(
        &format!("\n{REVIEW_KEPT_CORRECTION_PART}"),
        "",
        1,
    )))
}

/// The schema as it was before the judge could correct the reason it kept a
/// finding.
#[cfg(test)]
pub fn schema_before_kept_correction() -> String {
    without_kept_correction(schema_before_item_change())
}

/// The schema as it was before review calls recorded the reason of each
/// verdict that kept a finding open.
#[cfg(test)]
pub fn schema_before_kept_open_reason() -> String {
    with_kept_open_without_reason(schema_before_item_change())
}

#[cfg(test)]
fn parts_before(part: &str) -> Vec<String> {
    let mut parts = parts_with_design();
    let at = parts
        .iter()
        .position(|known| known == part)
        .expect("the part is one of the schema's parts");
    parts.truncate(at);
    parts
}

/// The design changes' circles of a review board that surround a box, as the
/// schema held it after what builds told the judge.
#[cfg(test)]
pub const DESIGN_CIRCLE_BOX_PART: &str = old_design::DESIGN_CIRCLE_BOX;

/// `SCHEMA_PARTS` as they were before builds stopped keeping design changes:
/// with the design changes' tables, recording sessions and circles of a
/// review board that surround a box, and the kinds of record and waits of an
/// item that took a design change.
#[cfg(test)]
fn parts_with_design() -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in SCHEMA_PARTS
        .into_iter()
        .filter(|part| *part != REVIEW_KEPT_OPEN_FINDING_PART)
    {
        let text = if part == include_str!("lists/record.sql") {
            old_design::record_with_design(part)
        } else if part == include_str!("lists/item.sql") {
            old_design::item_with_design(part)
        } else {
            part.to_string()
        };
        let landing = part == include_str!("lists/landing.sql");
        let timings = part == APP_TIMING_PART;
        let told = part == JUDGE_TOLD_PART;
        parts.push(text);
        if landing {
            parts.push(old_design::DESIGN.to_string());
        }
        if timings {
            parts.push(old_design::DESIGN_SESSION.to_string());
        }
        if told {
            parts.push(old_design::DESIGN_CIRCLE_BOX.to_string());
        }
    }
    parts
}

/// The whole schema as it was before builds stopped keeping design changes.
#[cfg(test)]
pub fn schema_with_design() -> String {
    parts_with_design().join("\n")
}

#[cfg(test)]
#[path = "db_old_design.rs"]
mod old_design;

/// The schema as it was before what the shots steps used joined it: every
/// part but the last.
#[cfg(test)]
pub fn schema_before_app_build_step_shots() -> String {
    without_step_shots(schema_before_codex_inboxes())
}

/// The schema as it was before the shots prefixes dropped from a landing
/// joined it, with the Claude inboxes and the acknowledgements keyed by repo.
#[cfg(test)]
pub fn schema_before_app_shots_drop() -> String {
    with_ack_repo(with_claude_inboxes(text_before(APP_SHOTS_DROP_PART)))
}

/// The schema as it was before the branches the coordinator marked as
/// mechanical joined it, with the Claude inboxes and the acknowledgements
/// keyed by repo.
#[cfg(test)]
pub fn schema_before_marked_mechanical() -> String {
    with_ack_repo(with_claude_inboxes(format!(
        "{}\n{OVER_CAP_TABLE}",
        text_before(MARKED_MECHANICAL_PART)
    )))
}

/// The table of the branches over the review's cap as every schema held it
/// until the review lost its cap (decision #746): the part stood after the
/// circles of a review board that surround a box, before the branches marked
/// as mechanical work.
#[cfg(test)]
pub(crate) const OVER_CAP_TABLE: &str = "-- A branch whose diff adds more lines than a review sends its reviewers
-- (`builds review`, review/over_cap.rs owns this table and is the only code
-- that writes it). The branch's net change is named by its patch id, so a
-- rebase that keeps its lines keeps the row. A change of design files or of
-- renamed identifiers needs no review (mechanical). Any other change waits on
-- a question to the person, which holds the branch's name and size.
CREATE TABLE review_over_cap (
    id INTEGER PRIMARY KEY,
    repo TEXT NOT NULL REFERENCES repo (name),
    key TEXT NOT NULL CONSTRAINT review_over_cap_key_says_something CHECK (trim(key) <> ''),
    patch_id TEXT NOT NULL CONSTRAINT review_over_cap_patch_id_is_a_hash CHECK (length(patch_id) = 40 AND patch_id NOT GLOB '*[^0-9a-f]*'),
    at INTEGER NOT NULL,
    mechanical TEXT CONSTRAINT review_over_cap_mechanical_known CHECK (mechanical IN ('design', 'rename')),
    question_id INTEGER REFERENCES question (id),
    CONSTRAINT review_over_cap_needs_no_review_or_asks CHECK ((mechanical IS NULL) <> (question_id IS NULL)),
    CONSTRAINT review_over_cap_once UNIQUE (repo, key, patch_id)
) STRICT;
";

/// <schema> as it was before the review lost its cap: with the table of the
/// branches over it before the branches marked as mechanical work, if the
/// schema holds those. A schema that holds the table already is returned as
/// it is.
#[cfg(test)]
pub fn with_over_cap(schema: String) -> String {
    if schema.contains(OVER_CAP_TABLE) {
        return schema;
    }
    schema.replacen(
        MARKED_MECHANICAL_PART,
        &format!("{OVER_CAP_TABLE}\n{MARKED_MECHANICAL_PART}"),
        1,
    )
}

/// The schema as it was before the review lost its cap.
#[cfg(test)]
pub fn schema_before_no_over_cap() -> String {
    with_over_cap(schema_before_item_change())
}

/// The schema as it was before the branches over the review's cap joined it,
/// less the variants of a design change, which it held after the circles
/// that surround a box and which migrate.rs's tests put back. This and each
/// older schema below hold today's text of the review section: before the
/// section kept only its heading, each kept the review page's words too,
/// which migrate.rs's tests put back.
#[cfg(test)]
pub fn schema_before_over_cap() -> String {
    schema_before(MARKED_MECHANICAL_PART)
}

/// The schema as it was before the variants of a design change joined it:
/// the parts before the branches over the review's cap, which joined after
/// the variants.
#[cfg(test)]
pub fn schema_before_design_variants() -> String {
    schema_before(MARKED_MECHANICAL_PART)
}

/// The schema as it was before the boxes' circles joined it.
#[cfg(test)]
pub fn schema_before_design_circle_box() -> String {
    schema_before(DESIGN_CIRCLE_BOX_PART)
}

/// The schema as it was before what builds told the judge joined it.
#[cfg(test)]
pub fn schema_before_judge_told() -> String {
    schema_before(JUDGE_TOLD_PART)
}

/// The schema as it was before what the failed app build steps said joined
/// it.
#[cfg(test)]
pub fn schema_before_app_build_step_failure() -> String {
    schema_before(APP_BUILD_STEP_FAILURE_PART)
}

/// The schema as it was before what the failed hook checks said joined it.
#[cfg(test)]
pub fn schema_before_hook_check_failure() -> String {
    schema_before(HOOK_CHECK_FAILURE_PART)
}

/// The schema as it was before the commits of the cargo runs and the app
/// builds joined it.
#[cfg(test)]
pub fn schema_before_step_commits() -> String {
    schema_before(CARGO_RUN_COMMIT_PART)
}

/// The schema as it was before the cargo runs' outcomes joined it.
#[cfg(test)]
pub fn schema_before_cargo_run_outcome() -> String {
    schema_before(CARGO_RUN_OUTCOME_PART)
}

/// The schema as it was before the cards' states joined it.
#[cfg(test)]
pub fn schema_before_card_state() -> String {
    schema_before(CARD_STATE_PART)
}

/// The schema as it was before the judge's tables joined it. This and each
/// older schema below hold today's text of the parts they share with today's
/// schema: before builds found a review's landing by its repo and key, each
/// had an index on the landing's key alone, which migrate.rs's tests put
/// back.
#[cfg(test)]
pub fn schema_before_judge() -> String {
    schema_before(JUDGE_PART)
}

/// The schema as it was before the cargo runs' crates joined it.
#[cfg(test)]
pub fn schema_before_cargo_run_crate() -> String {
    schema_before(CARGO_RUN_CRATE_PART)
}

/// The schema as it was before the hosts' samples joined it.
#[cfg(test)]
pub fn schema_before_host_sample() -> String {
    schema_before(HOST_SAMPLE_PART)
}

/// The schema as it was before the reviewer processes' times joined it.
#[cfg(test)]
pub fn schema_before_exchange_time() -> String {
    schema_before(EXCHANGE_TIME_PART)
}

/// The schema as it was before the landings' tables joined it.
#[cfg(test)]
pub fn schema_before_land_run() -> String {
    schema_before(LAND_RUN_PART)
}

/// The schema as it was before the items' events joined it.
#[cfg(test)]
pub fn schema_before_item_event() -> String {
    schema_before(ITEM_EVENT_PART)
}

/// The statement of <schema> that starts with <from>, through the first <end>
/// after it. A move that makes a table again takes the table's statements
/// from the schema text this way, so the table equals a fresh database's.
pub fn statement<'a>(schema: &'a str, from: &str, end: &str) -> &'a str {
    let Some(start) = schema.find(from) else {
        panic!("the schema has no statement that starts with {from:?}");
    };
    let Some(length) = schema[start..].find(end) else {
        panic!("the statement that starts with {from:?} has no {end:?} after it");
    };
    &schema[start..start + length + end.len()]
}

/// Makes table <table> again as <create> writes it, for a store move: renames
/// the old table to `<table>_old`, runs <create>, lets <copy> copy the old
/// rows from `<table>_old` into the new table, drops the old table and runs
/// <after> (the table's indexes and any table the move adds beside it).
/// migrate.rs runs a move with the foreign keys off, and SQLite renames the
/// old table under `legacy_alter_table`, so the tables that point at <table>
/// keep naming it.
pub fn remake_table(
    db: &Connection,
    table: &str,
    create: &str,
    copy: impl FnOnce(&Connection) -> Result<()>,
    after: &[&str],
) -> Result<()> {
    db.execute_batch(&format!(
        "PRAGMA legacy_alter_table = ON;
ALTER TABLE {table} RENAME TO {table}_old;
{create}"
    ))
    .sql()?;
    copy(db)?;
    db.execute_batch(&format!(
        "DROP TABLE {table}_old;
{}
PRAGMA legacy_alter_table = OFF;",
        after.join("\n")
    ))
    .sql()
}

/// The stamp of today's schema (`STAMP`).
pub fn stamp() -> i64 {
    STAMP
}

/// The stamp of a schema whose text is <text> (`stamp_of_bytes`).
#[cfg(test)]
pub fn stamp_of_text(text: &str) -> i64 {
    stamp_of_bytes(text.as_bytes())
}

/// The stamp of a schema whose text's bytes are <sql>: the FNV-1a hash
/// (`text::fnv1a_add`) of the text's shape (`sql_shape::next`), so a comment
/// or a change of spacing leaves the stamp as it was, folded into
/// `user_version`'s positive range and kept off 0 (no schema) and 1 (which a
/// hook-stats-only database once carried).
const fn stamp_of_bytes(sql: &[u8]) -> i64 {
    let mut hash = crate::text::FNV1A_START;
    let mut reader = crate::sql_shape::Reader::START;
    while let Some((byte, after)) = crate::sql_shape::next(sql, reader) {
        hash = crate::text::fnv1a_add(hash, byte);
        reader = after;
    }
    (hash % (i32::MAX as u32 - 2)) as i64 + 2
}

fn configure(conn: &Connection, path: &Path) -> Result<()> {
    let what = || format!("configuring {}", path.display());
    conn.busy_timeout(BUSY).context(what)?;
    conn.pragma_update(None, "foreign_keys", true)
        .context(what)?;
    conn.pragma_update(None, "synchronous", "FULL")
        .context(what)
}

/// The stamp a file holds: 0 for none.
pub fn stamp_of(conn: &Connection, path: &Path) -> Result<i64> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .context(|| format!("reading {}", path.display()))
}

/// The stamp the database at <path> holds, read without the stamp check and
/// without a use of the stores: 0 for none. `builds install` reads it to
/// learn whether it moves the store.
pub fn stamp_at(path: &Path) -> Result<i64> {
    stamp_of(&connect_read_only(path)?, path)
}

/// Refuses a stamp that is not this schema's, naming both.
fn require_stamp(found: i64, path: &Path) -> Result<()> {
    if found != stamp() && crate::install_gate::install_ran()? {
        fail!(
            "builds install ran while this command ran, and moved {} to the installed program's schema; run the command again",
            path.display()
        );
    }
    if found != stamp() {
        fail!(
            "{} was made by another builds schema (it carries {found}, this builds' schema is {}); `builds install` moves a store of an older one",
            path.display(),
            stamp()
        );
    }
    Ok(())
}

fn has_tables(conn: &Connection, path: &Path) -> Result<bool> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .context(|| format!("reading {}", path.display()))?;
    Ok(count > 0)
}

/// How a writer may find the file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Make {
    /// A file that is not there is made, with the whole schema.
    Allowed,
    /// A file that is not there is an error.
    Never,
}

/// A connection to a store, and the use of the stores it takes while it is
/// open (install_gate.rs).
pub struct Held {
    // Rust drops fields in the order they are declared, so `conn` closes
    // before `_use` ends the use.
    conn: Connection,
    _use: Option<crate::install_gate::ConnectionUse>,
}

impl std::ops::Deref for Held {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.conn.fmt(f)
    }
}

impl std::ops::DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// The database at <path> for writing, with the schema's stamp. The folder
/// must exist; this never makes it. A new file gets the whole schema and the
/// stamp in its first transaction, in WAL mode.
pub fn open(path: &Path, make: Make) -> Result<Held> {
    let taken = crate::install_gate::for_connection()?;
    let conn = open_connection(path, make)?;
    Ok(Held { conn, _use: taken })
}

fn open_connection(path: &Path, make: Make) -> Result<Connection> {
    let flags = match make {
        Make::Allowed => OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        Make::Never => OpenFlags::SQLITE_OPEN_READ_WRITE,
    };
    let mut conn = Connection::open_with_flags(path, flags)
        .context(|| format!("opening {}", path.display()))?;
    configure(&conn, path)?;
    let found = stamp_of(&conn, path)?;
    if found == 0 {
        if has_tables(&conn, path)? {
            fail!(
                "{} holds tables and no schema stamp; it is no builds.sqlite of this builds",
                path.display()
            );
        }
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))
            .context(|| format!("configuring {}", path.display()))?;
        let what = || format!("making the schema in {}", path.display());
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .context(what)?;
        // Another opener may have made it while this one waited.
        if stamp_of(&tx, path)? == 0 {
            tx.execute_batch(&schema()).context(what)?;
            tx.pragma_update(None, "user_version", stamp())
                .context(what)?;
        }
        tx.commit().context(what)?;
        return Ok(conn);
    }
    require_stamp(found, path)?;
    Ok(conn)
}

/// The database at <path> for reading, read-only; None when there is no file
/// or no schema in it yet.
pub fn open_reader(path: &Path) -> Result<Option<Held>> {
    if !path.exists() {
        return Ok(None);
    }
    let taken = crate::install_gate::for_connection()?;
    Ok(open_read_only(path)?.map(|conn| Held { conn, _use: taken }))
}

/// What tells a reader that runs for long, such as the daemon, that the
/// database at a path changed: a read-only connection it holds open, whose
/// `data_version` moves with every commit another connection makes, and the
/// file's identity, size and modification time, which move when something
/// outside SQLite rewrites or replaces the file. The held connection reads no
/// table and checks no schema stamp. While it is open, the reader's other
/// connections never open as the database's only one, which is when SQLite
/// resets the shared-memory file and writes into the database's folder.
pub struct Watch {
    path: PathBuf,
    conn: Connection,
    file: FileMark,
    data_version: i64,
}

/// A file's device, inode, size and modification time.
#[derive(PartialEq, Eq)]
struct FileMark(u64, u64, u64, i64, i64);

impl FileMark {
    fn of(path: &Path) -> Result<FileMark> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).context(|| format!("reading {}", path.display()))?;
        Ok(FileMark(
            meta.dev(),
            meta.ino(),
            meta.size(),
            meta.mtime(),
            meta.mtime_nsec(),
        ))
    }
}

impl Watch {
    /// Starts watching the database at <path>.
    pub fn open(path: &Path) -> Result<Watch> {
        let conn = connect_read_only(path)?;
        let data_version = data_version(&conn, path)?;
        Ok(Watch {
            path: path.to_path_buf(),
            file: FileMark::of(path)?,
            conn,
            data_version,
        })
    }

    /// Whether the database changed since the watch opened or since the last
    /// call that said so. Fails when the file or the connection can't be
    /// read, which leaves whether it changed unknown.
    pub fn moved(&mut self) -> Result<bool> {
        let file = FileMark::of(&self.path)?;
        let data_version = data_version(&self.conn, &self.path)?;
        let moved = file != self.file || data_version != self.data_version;
        self.file = file;
        self.data_version = data_version;
        Ok(moved)
    }
}

/// The connection's `data_version`, which moves each time another connection
/// commits to the database.
fn data_version(conn: &Connection, path: &Path) -> Result<i64> {
    conn.pragma_query_value(None, "data_version", |row| row.get(0))
        .context(|| format!("reading {}", path.display()))
}

/// A read-only connection to the database at <path> that waits while
/// another connection writes, with no stamp check.
fn connect_read_only(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(BUSY)
        .context(|| format!("configuring {}", path.display()))?;
    Ok(conn)
}

fn open_read_only(path: &Path) -> Result<Option<Connection>> {
    let conn = connect_read_only(path)?;
    let found = stamp_of(&conn, path)?;
    if found == 0 {
        return Ok(None);
    }
    require_stamp(found, path)?;
    Ok(Some(conn))
}

/// A new in-memory database with the whole schema: the same pragmas, nothing
/// on disk. Tests build their lists in one.
pub fn memory() -> Connection {
    let conn = Connection::open_in_memory().expect("an in-memory database opens");
    conn.pragma_update(None, "foreign_keys", true)
        .expect("pragma");
    conn.execute_batch(&schema()).expect("the schema applies");
    conn.pragma_update(None, "user_version", stamp())
        .expect("pragma");
    conn
}

/// The schema as the database holds it: every table and index, by name, with
/// the shape of its SQL (`sql_shape`).
pub fn schema_rows(conn: &Connection) -> Result<Vec<(String, String, String)>> {
    let mut statement = conn
        .prepare("SELECT type, name, COALESCE(sql, '') FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name")
        .context(|| "reading the schema".to_string())?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .context(|| "reading the schema".to_string())?;
    let rows: Vec<(String, String, String)> = rows
        .collect::<std::result::Result<_, _>>()
        .context(|| "reading the schema".to_string())?;
    Ok(rows
        .into_iter()
        .map(|(kind, name, sql)| (kind, name, crate::sql_shape::shape(&sql)))
        .collect())
}

/// Names a refused or failed statement on the lists' database.
pub trait Sql<T> {
    fn sql(self) -> Result<T>;
}

impl<T> Sql<T> for rusqlite::Result<T> {
    fn sql(self) -> Result<T> {
        self.map_err(|error| {
            crate::fail::Fail::Message(format!("builds.sqlite refused the write: {error}"))
        })
    }
}

/// Writes one row of <table>, which must be one of <owned>, with the values
/// given and every constraint holding: the planting functions of the owners
/// that need a row a constraint refuses.
#[cfg(test)]
pub fn plant_row(
    db: &Connection,
    owned: &[&str],
    table: &str,
    columns: &[(&str, rusqlite::types::Value)],
) -> rusqlite::Result<usize> {
    assert!(
        owned.contains(&table),
        "{table} is not one of this owner's tables ({owned:?})"
    );
    let names: Vec<&str> = columns.iter().map(|(name, _)| *name).collect();
    let marks: Vec<String> = (1..=columns.len()).map(|n| format!("?{n}")).collect();
    let sql = format!(
        "INSERT INTO {table} ({}) VALUES ({})",
        names.join(", "),
        marks.join(", ")
    );
    db.execute(
        &sql,
        rusqlite::params_from_iter(columns.iter().map(|(_, value)| value)),
    )
}

/// The names of the constraints a part of the schema gives, in its text.
#[cfg(test)]
pub fn constraint_names(sql: &str) -> Vec<String> {
    let words: Vec<&str> = sql
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let mut names = Vec::new();
    for pair in words.windows(2) {
        if pair[0] == "CONSTRAINT" {
            names.push(pair[1].to_string());
        }
    }
    names
}

#[cfg(test)]
#[path = "db_tests.rs"]
mod tests;
