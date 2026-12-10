//! `builds.sqlite`, the one database in each project's store folder: the
//! lists (every table of `lists/*.sql`), the hook-run stats (`hook_stats.sql`
//! and `hook_check_starts.sql`), the app-build timings (`app_timing.sql`), the
//! review's tables, the `builds cargo` runs
//! (`cargo_run.sql`), the Bazel invocations (`bazel_run.sql`), the spec checks (`lists/spec_check.sql`), the agents'
//! acknowledgements (`ack/record.sql`), the judge (`review/judge.sql`), the
//! coordinator (`coordinator.sql`). This module does all opening:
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

/// What each app build step used (app_build_step_usage.sql); the schema
/// holds it after the index of the calls that kept a finding open.
pub const APP_BUILD_STEP_USAGE_PART: &str = include_str!("app_build_step_usage.sql");

/// The coordinator of the project (coordinator.sql); the schema holds it
/// after what each app build step used.
pub const COORDINATOR_PART: &str = include_str!("coordinator.sql");

/// The branches whose review would give a reviewer more diff than the
/// review's limit (review/over_cap.sql); the schema holds it after the
/// coordinator.
pub const OVER_CAP_PART: &str = include_str!("review/over_cap.sql");

/// When each judge session last gave a verdict (review/judge_stall.sql);
/// the schema holds it after the branches over the review's cap.
pub const JUDGE_VERDICT_PART: &str = include_str!("review/judge_stall.sql");

/// What agents said of the shot warnings that failed their runs
/// (shot_warning_calls.sql); the schema holds it after the judges' verdicts.
pub const SHOT_WARNING_CALL_PART: &str = include_str!("shot_warning_calls.sql");

/// The app build runs `builds shots picture` started
/// (app_build_purpose.sql); the schema holds it after the calls on shot
/// warnings.
pub const APP_BUILD_PICTURE_RUN_PART: &str = include_str!("app_build_purpose.sql");

/// The CPU time of each interval of each measured step of an app build
/// (app_build_step_cpu.sql); the schema holds it after the app builds that
/// make pictures.
pub const APP_BUILD_STEP_CPU_PART: &str = include_str!("app_build_step_cpu.sql");

/// The units each `builds cargo` run compiled and why (cargo_run_unit.sql);
/// the schema holds it after the CPU time of the app build steps' intervals.
pub const CARGO_RUN_UNIT_PART: &str = include_str!("cargo_run_unit.sql");

/// The Swift files each app build step compiled, for each target
/// (app_build_step_swift.sql); the schema holds it after the cargo runs'
/// units.
pub const APP_BUILD_STEP_SWIFT_PART: &str = include_str!("app_build_step_swift.sql");

/// The token time of each measured app build step's job
/// (app_build_step_tokens.sql); the schema holds it after the Swift files
/// each step compiled.
pub const APP_BUILD_STEP_TOKENS_PART: &str = include_str!("app_build_step_tokens.sql");

/// What each `builds cargo` run that reserved its own place used, beside
/// the tokens it held (cargo_run_cores.sql); the schema holds it after the
/// token time of each app build step's job.
pub const CARGO_RUN_CORES_PART: &str = include_str!("cargo_run_cores.sql");

/// Every Bazel invocation of builds (bazel_run.sql); the schema holds it after
/// what each cargo run used beside the tokens it held.
pub const BAZEL_RUNS_PART: &str = include_str!("bazel_run.sql");

/// The parts that record why each build compiled, in the order the schema
/// holds them.
pub const COMPILE_REASON_PARTS: [&str; 2] = [CARGO_RUN_UNIT_PART, APP_BUILD_STEP_SWIFT_PART];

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
/// review's cap, then when each judge last gave a verdict, then the calls on shot warnings, then the app builds that make pictures, then each app build step's CPU time over its run, then the units each cargo run compiled and the Swift files each app build step compiled, then the token time of each app build step's job, then what each cargo run used beside the tokens it held, then the Bazel invocations. A table points at ones earlier or
/// later (SQLite resolves foreign keys when rows are written), but the order is
/// the one to read the schema in. A part that joins the schema goes at the end.
const SCHEMA_PARTS: [&str; 59] = [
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
    REVIEW_KEPT_OPEN_FINDING_PART,
    APP_BUILD_STEP_USAGE_PART,
    COORDINATOR_PART,
    OVER_CAP_PART,
    JUDGE_VERDICT_PART,
    SHOT_WARNING_CALL_PART,
    APP_BUILD_PICTURE_RUN_PART,
    APP_BUILD_STEP_CPU_PART,
    CARGO_RUN_UNIT_PART,
    APP_BUILD_STEP_SWIFT_PART,
    APP_BUILD_STEP_TOKENS_PART,
    CARGO_RUN_CORES_PART,
    BAZEL_RUNS_PART,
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

/// The schema as it was before builds recorded what each job waited for:
/// without the waits' tables.
#[cfg(test)]
pub fn schema_before_job_wait() -> String {
    schema_without_wait_parts()
}

/// The schema as it was before builds recorded which app builds make
/// pictures.
#[cfg(test)]
pub fn schema_before_picture_run() -> String {
    without_parts(schema_before_job_record(), &[APP_BUILD_PICTURE_RUN_PART])
}

/// <schema> without each of <parts> and the newline before it.
#[cfg(test)]
fn without_parts(schema: String, parts: &[&str]) -> String {
    parts.iter().fold(schema, |schema, part| {
        schema.replacen(&format!("\n{part}"), "", 1)
    })
}

/// The tables of what jobs used that builds no longer records, as the
/// schemas before it held them: a store's move drops each, whatever its
/// columns, so each stands in with one.
#[cfg(test)]
const STEP_WORK_TABLE: &str = "CREATE TABLE app_build_step_work (run_id INTEGER);";
#[cfg(test)]
const CARGO_RUN_USAGE_TABLE: &str = "CREATE TABLE builds_cargo_run_usage (run_id INTEGER);";
#[cfg(test)]
const CARGO_RUN_CPU_TABLE: &str = "CREATE TABLE builds_cargo_run_cpu (run_id INTEGER);";
#[cfg(test)]
const CARGO_RUN_MEMORY_TABLE: &str = "CREATE TABLE builds_cargo_run_memory (run_id INTEGER);";
#[cfg(test)]
const RUN_USAGE_TABLE: &str = "CREATE TABLE builds_run_usage (run_id INTEGER);";

/// The tables of each host's CPU use, the simulator boots a step waited for,
/// the outcome of the Rust release check and the merge base each app build
/// built that builds no longer records, as
/// the schemas before it held them, each standing in with one column as above.
#[cfg(test)]
const HOST_CPU_SAMPLE_TABLE: &str = "CREATE TABLE host_cpu_sample (host TEXT);";
#[cfg(test)]
const SIMULATOR_BOOT_WAIT_TABLE: &str = "CREATE TABLE simulator_boot_wait (host TEXT);";
#[cfg(test)]
const RUST_CHECK_TABLE: &str = "CREATE TABLE rust_check (at INTEGER);";
#[cfg(test)]
const APP_BUILD_BASES_TABLE: &str = "CREATE TABLE app_build_bases (run_id INTEGER);";

/// The schema as it was before builds stopped recording each host's CPU use,
/// the simulator boots a step waited for, the outcome of the Rust release
/// check and the merge base each app build built, which nothing read.
#[cfg(test)]
pub fn schema_before_no_report_records() -> String {
    [
        schema_before_job_tokens().as_str(),
        HOST_CPU_SAMPLE_TABLE,
        SIMULATOR_BOOT_WAIT_TABLE,
        RUST_CHECK_TABLE,
        APP_BUILD_BASES_TABLE,
    ]
    .join("\n")
}

/// The tables of what each job was granted and waited for that builds no
/// longer records, as the schemas before it held them, each standing in with
/// one column as above.
#[cfg(test)]
const CARGO_RUN_RESERVATION_TABLE: &str =
    "CREATE TABLE builds_cargo_run_reservation (run_id INTEGER);";
#[cfg(test)]
const CARGO_RUN_WAIT_TABLE: &str = "CREATE TABLE builds_cargo_run_wait (run_id INTEGER);";
#[cfg(test)]
const STEP_RESERVATION_TABLE: &str = "CREATE TABLE app_build_step_reservation (run_id INTEGER);";
#[cfg(test)]
const STEP_WAIT_TABLE: &str = "CREATE TABLE app_build_step_wait (run_id INTEGER);";

/// The schema as it was before builds stopped recording what each job was
/// granted and waited for, which nothing read.
#[cfg(test)]
pub fn schema_before_no_job_grants() -> String {
    [
        schema_before_no_report_records().as_str(),
        CARGO_RUN_RESERVATION_TABLE,
        CARGO_RUN_WAIT_TABLE,
        STEP_RESERVATION_TABLE,
        STEP_WAIT_TABLE,
    ]
    .join("\n")
}

/// The schema as it was before builds stopped recording what each `builds
/// cargo` run and `builds run` job used and what work each app build step
/// did.
#[cfg(test)]
pub fn schema_before_no_job_usage() -> String {
    [
        schema_before_no_job_grants().as_str(),
        STEP_WORK_TABLE,
        CARGO_RUN_USAGE_TABLE,
        CARGO_RUN_CPU_TABLE,
        CARGO_RUN_MEMORY_TABLE,
        RUN_USAGE_TABLE,
    ]
    .join("\n")
}

/// The schema as it was before builds recorded what each `builds run` job
/// used.
#[cfg(test)]
pub fn schema_before_run_usage() -> String {
    without_parts(schema_before_no_job_usage(), &[RUN_USAGE_TABLE])
}

/// The schema as it was before builds recorded why each build compiled.
#[cfg(test)]
pub fn schema_before_compile_reasons() -> String {
    without_parts(schema_before_run_usage(), &COMPILE_REASON_PARTS)
}

/// The schema as it was before builds recorded the token time of each app
/// build step's job and what each cargo run used beside the tokens it held,
/// under `migrate::BEFORE_JOB_TOKENS_STAMP`.
#[cfg(test)]
pub fn schema_before_job_tokens() -> String {
    without_parts(
        schema_before_bazel_runs(),
        &[APP_BUILD_STEP_TOKENS_PART, CARGO_RUN_CORES_PART],
    )
}

/// The schema as it was before builds recorded each Bazel invocation: a
/// store that lacks only what today's schema adds, under
/// `migrate::BEFORE_BAZEL_RUNS_STAMP`, whose move adds that table.
#[cfg(test)]
pub fn schema_before_bazel_runs() -> String {
    without_parts(schema(), &[BAZEL_RUNS_PART])
}

/// The schema as it was before builds recorded the most memory each cargo
/// run used.
#[cfg(test)]
pub fn schema_before_cargo_run_memory() -> String {
    without_parts(schema_before_compile_reasons(), &[CARGO_RUN_MEMORY_TABLE])
}

/// The schema without the tables of what each job waited for, nor the
/// tables after them.
#[cfg(test)]
fn schema_without_wait_parts() -> String {
    without_parts(
        schema_before_cargo_run_memory(),
        &[CARGO_RUN_WAIT_TABLE, STEP_WAIT_TABLE],
    )
}

/// The schema as it was before builds recorded what each job was granted
/// and its CPU time over its run.
#[cfg(test)]
pub fn schema_before_job_record() -> String {
    without_parts(
        without_parts(
            schema_without_wait_parts(),
            &[
                CARGO_RUN_RESERVATION_TABLE,
                STEP_RESERVATION_TABLE,
                APP_BUILD_STEP_CPU_PART,
            ],
        ),
        &[CARGO_RUN_CPU_TABLE],
    )
}

/// The schema as it was before builds recorded the calls on shot warnings.
#[cfg(test)]
pub fn schema_before_shot_warning_call() -> String {
    without_parts(schema_before_picture_run(), &[SHOT_WARNING_CALL_PART])
}

/// The schema as it was before builds recorded when each judge last gave a
/// verdict.
#[cfg(test)]
pub fn schema_before_judge_verdict() -> String {
    without_parts(schema_before_shot_warning_call(), &[JUDGE_VERDICT_PART])
}

/// The schema as it was before builds recorded what each cargo run used.
#[cfg(test)]
pub fn schema_before_cargo_run_usage() -> String {
    without_parts(schema_before_judge_verdict(), &[CARGO_RUN_USAGE_TABLE])
}

/// The schema as it was before builds recorded what work each app build step
/// did.
#[cfg(test)]
pub fn schema_before_step_work() -> String {
    without_parts(schema_before_cargo_run_usage(), &[STEP_WORK_TABLE])
}

/// The schema as it was before builds recorded the hosts' CPU use and the
/// simulator boots a step waited for: the one of before the work of each app
/// build step, which holds neither.
#[cfg(test)]
pub fn schema_before_host_usage() -> String {
    schema_before_step_work()
}

/// The schema as it was before builds recorded the branches over the
/// review's limit.
#[cfg(test)]
pub fn schema_before_over_cap() -> String {
    without_parts(schema_before_host_usage(), &[OVER_CAP_PART])
}

/// The schema as it was before builds recorded the project's coordinator.
#[cfg(test)]
pub fn schema_before_coordinator() -> String {
    without_parts(schema_before_over_cap(), &[COORDINATOR_PART])
}

/// The schema as it was before builds recorded what each app build step
/// used.
#[cfg(test)]
pub fn schema_before_step_usage() -> String {
    without_parts(schema_before_coordinator(), &[APP_BUILD_STEP_USAGE_PART])
}

/// The schema as it was before builds indexed the calls that kept a finding
/// open.
#[cfg(test)]
pub fn schema_before_kept_open_finding() -> String {
    without_parts(schema_before_step_usage(), &[REVIEW_KEPT_OPEN_FINDING_PART])
}

/// <value> as SQLite stores it; fails for one that is too large.
pub fn stored(value: u64) -> Result<i64> {
    match i64::try_from(value) {
        Ok(stored) => Ok(stored),
        Err(_) => fail!("{value} is too large to store"),
    }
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

/// The steps of SQLite's plan for <sql>, as `EXPLAIN QUERY PLAN` words them,
/// with its parameters left unbound.
#[cfg(test)]
pub fn query_plan(conn: &Connection, sql: &str) -> Vec<String> {
    let mut statement = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let mut rows = statement.raw_query();
    let mut steps = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        steps.push(row.get::<_, String>(3).unwrap());
    }
    steps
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

/// Whether the running program is the installed builds, which
/// `learn_installed_program` set at the start of the process: a worktree's
/// debug build opens the live stores too, and must not move them to a schema
/// that may never land.
static INSTALLED_PROGRAM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Learns, at the start of the process, whether the running program is the
/// one at `~/.local/bin/builds` under <home>. Fails when the program cannot
/// find its own path, or when the installed one exists and cannot be read; an
/// absent one means it is not.
pub fn learn_installed_program(home: &Path) -> Result<()> {
    let me = crate::this_program()?;
    let me = std::fs::canonicalize(&me).context(|| format!("resolving {}", me.display()))?;
    let installed = crate::links::path(home, "builds");
    let is_installed = match std::fs::canonicalize(&installed) {
        Ok(installed) => me == installed,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => fail!("resolving {}: {error}", installed.display()),
    };
    let _ = INSTALLED_PROGRAM.set(is_installed);
    Ok(())
}

/// A test's process is no installed builds.
#[cfg(test)]
pub fn learn_not_installed() {
    let _ = INSTALLED_PROGRAM.set(false);
}

/// The stamp of <conn>, the store at <path>, after the installed builds moved
/// it to this schema (`move_store`) because it carries a stamp that move knows
/// and its schema only lacks what this program's adds: an earlier program that
/// ran past an install that only added made such a store, and the move is one
/// transaction that does nothing when another process moved the store first.
fn stamp_after_move(conn: &Connection, found: i64, path: &Path) -> Result<i64> {
    let Some(installed) = INSTALLED_PROGRAM.get() else {
        fail!("this process opened a store before it learned whether it is the installed builds")
    };
    moved_stamp(conn, found, path, *installed)
}

/// `stamp_after_move`, told whether the running program is the installed one.
fn moved_stamp(conn: &Connection, found: i64, path: &Path, installed: bool) -> Result<i64> {
    if !installed
        || found == stamp()
        || !crate::migrate::moves_stamp(found)
        || !crate::schema_adds::only_adds(conn, &memory())?
    {
        return Ok(found);
    }
    crate::migrate::move_store(path)?;
    Ok(stamp())
}

/// Refuses a stamp that is not this schema's, naming both, unless the schema
/// of <conn>, the store at <path>, only adds to this program's: an install
/// moved the store to a later program's schema in a way that leaves what this
/// program reads and writes as it was (`schema_adds::only_adds`).
fn require_stamp(conn: &Connection, found: i64, path: &Path) -> Result<()> {
    if found == stamp() {
        return Ok(());
    }
    // A store whose schema is this program's yet carries another stamp is no
    // later schema's store.
    let mine = memory();
    if schema_rows(conn)? != schema_rows(&mine)? && crate::schema_adds::only_adds(&mine, conn)? {
        return Ok(());
    }
    if crate::install_gate::install_ran()? {
        fail!(
            "builds install ran while this command ran, and moved {} to the installed program's schema; run the command again",
            path.display()
        );
    }
    fail!(
        "{} was made by another builds schema (it carries {found}, this builds' schema is {}); `builds install` moves a store of an older one",
        path.display(),
        stamp()
    )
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
    require_stamp(&conn, stamp_after_move(&conn, found, path)?, path)?;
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
pub fn connect_read_only(path: &Path) -> Result<Connection> {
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
    require_stamp(&conn, stamp_after_move(&conn, found, path)?, path)?;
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
