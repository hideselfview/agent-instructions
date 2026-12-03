use super::*;
use crate::db::DATABASE;
use crate::review::record::{Change, add_landing};
use crate::testing::Scratch;
use rusqlite::Connection;

/// The index that found a review's landing by its key alone, as record.sql
/// wrote it before builds found a landing by its repo and key.
const LANDING_KEY_INDEX: &str = "CREATE INDEX review_landing_key ON review_landing (key);\n";

/// The indexes that find a review's landing by its repo and key, as
/// record.sql writes them.
const LANDING_CHANGE_INDEXES: &str = "CREATE INDEX review_landing_change ON review_landing (repo, key);\n-- A change has one landing under review at a time.\nCREATE UNIQUE INDEX review_landing_open_once ON review_landing (repo, key) WHERE landed_at IS NULL;\n";

/// The review section's heading, the last column of its table as design.sql
/// writes it.
const REVIEW_SECTION_HEADING: &str = "    heading TEXT NOT NULL CONSTRAINT review_section_heading_says_something CHECK (trim(heading) <> '')\n) STRICT;\n";

/// <schema>, which holds today's design tables, as every schema from before
/// the review section kept only its heading: the section kept the review
/// page's words too.
pub fn with_review_section_words(schema: String) -> String {
    assert_eq!(schema.matches(REVIEW_SECTION_HEADING).count(), 1);
    schema.replacen(
        REVIEW_SECTION_HEADING,
        "    heading TEXT NOT NULL CONSTRAINT review_section_heading_says_something CHECK (trim(heading) <> ''),\n    words TEXT NOT NULL\n) STRICT;\n",
        1,
    )
}

/// The tables of the variants of a design change, as design_variants.sql
/// wrote them before they left the schema.
const DESIGN_VARIANTS_TABLES: &str = "CREATE TABLE design_variants (
    design_id INTEGER PRIMARY KEY REFERENCES design (id) ON DELETE CASCADE,
    board TEXT NOT NULL CONSTRAINT design_variants_board_is_a_board_file CHECK (board GLOB '*.dc.html' AND board NOT GLOB '*#*' AND board NOT GLOB '*/'),
    selector TEXT NOT NULL CONSTRAINT design_variants_selector_says_something CHECK (trim(selector) <> ''),
    theme TEXT NOT NULL CONSTRAINT design_variants_theme_known CHECK (theme IN ('light', 'dark')),
    tip TEXT NOT NULL CONSTRAINT design_variants_tip_is_a_commit CHECK (length(tip) = 40 AND tip NOT GLOB '*[^0-9a-f]*')
) STRICT;
CREATE TABLE design_variant (
    design_id INTEGER NOT NULL,
    position INTEGER NOT NULL CONSTRAINT design_variant_position_not_negative CHECK (position >= 0),
    props TEXT NOT NULL CONSTRAINT design_variant_props_are_an_object CHECK (CASE WHEN json_valid(props) THEN json_type(props) = 'object' ELSE 0 END),
    PRIMARY KEY (design_id, position),
    CONSTRAINT design_variant_is_of_the_variants FOREIGN KEY (design_id) REFERENCES design_variants (design_id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
";

/// <schema>, which holds today's parts up to the circles that surround a
/// box, as every schema from after the variants of a design change joined
/// it until they left: their tables stood after those circles, before the
/// branches over the review's cap if <schema> holds them.
fn with_design_variants(schema: String) -> String {
    match schema.find(db::OVER_CAP_TABLE) {
        Some(at) => format!(
            "{}{DESIGN_VARIANTS_TABLES}\n{}",
            &schema[..at],
            &schema[at..]
        ),
        None => format!("{schema}\n{DESIGN_VARIANTS_TABLES}"),
    }
}

/// <schema>, which holds today's review tables, as a schema from before
/// builds found a review's landing by its repo and key: with the index on
/// the key alone, and the review's texts in a table without row ids, since
/// that move came later.
fn before_landing_repo(schema: String) -> String {
    let schema = before_review_text_rowid(schema);
    assert_eq!(schema.matches(LANDING_CHANGE_INDEXES).count(), 1);
    schema.replacen(LANDING_CHANGE_INDEXES, LANDING_KEY_INDEX, 1)
}

/// The end of the review's texts' table, as record.sql writes it.
const REVIEW_TEXT_END: &str = "    text TEXT NOT NULL\n) STRICT;\n";

/// <schema>, which holds today's review tables, as a schema from before the
/// review's texts sat in a table with row ids.
pub fn before_review_text_rowid(schema: String) -> String {
    assert_eq!(schema.matches(REVIEW_TEXT_END).count(), 1);
    schema.replacen(
        REVIEW_TEXT_END,
        "    text TEXT NOT NULL\n) STRICT, WITHOUT ROWID;\n",
        1,
    )
}

/// The check that lets a design place name no app work yet, as design.sql
/// writes it.
const PLACE_NAMING_CHECK: &str =
    "CONSTRAINT design_place_is_resolved_one_way CHECK (item_id IS NULL OR matches IS NULL)";

/// <schema>, which holds today's design tables, as a schema from before a
/// design place could name no app work yet: the place resolves one way.
pub fn before_design_place_naming(schema: String) -> String {
    assert_eq!(schema.matches(PLACE_NAMING_CHECK).count(), 1);
    schema.replacen(
        PLACE_NAMING_CHECK,
        "CONSTRAINT design_place_is_resolved_one_way CHECK ((item_id IS NULL) <> (matches IS NULL))",
        1,
    )
}

/// The column of a review board that says whether the page shows its now,
/// as design.sql writes it.
const REVIEW_BOARD_SHOW_NOW: &str = "    show_now INTEGER NOT NULL CONSTRAINT review_board_show_now_is_a_flag CHECK (show_now IN (0, 1)),\n";

/// <schema>, which holds today's review board table, as a schema from before
/// a review board said whether the page shows its now.
pub fn before_review_board_show_now(schema: String) -> String {
    assert_eq!(schema.matches(REVIEW_BOARD_SHOW_NOW).count(), 1);
    schema.replacen(REVIEW_BOARD_SHOW_NOW, "", 1)
}

/// The stamp of <schema>, a schema older than today's that holds today's
/// review board table and app build tables, less the column that says
/// whether the page shows a board's now and how an app build run ended,
/// which every older schema lacked.
fn stamp_before_show_now(schema: String) -> i64 {
    db::stamp_of_text(&before_review_board_show_now(before_app_build_stopped(
        schema,
    )))
}

/// How an app build run ended, as app_timing.sql writes the column, with the
/// end of the comment above it, since a cargo run's outcome has the same
/// column.
const APP_BUILD_OUTCOME: &str = "    -- SIGHUP) reached it before it passed.\n    outcome TEXT NOT NULL CHECK (outcome IN ('passed', 'failed', 'stopped')),\n";

/// The results an app build step takes, as app_timing.sql writes them.
const APP_BUILD_STEP_RESULTS: &str =
    "result IN ('passed', 'failed', 'timed out', 'taken over', 'stopped')";

/// <schema>, which holds today's app build tables, as a schema from before an
/// app build run could end stopped: a run says whether it passed, and a step
/// cannot be stopped.
pub fn before_app_build_stopped(schema: String) -> String {
    assert_eq!(schema.matches(APP_BUILD_OUTCOME).count(), 1);
    assert_eq!(schema.matches(APP_BUILD_STEP_RESULTS).count(), 1);
    schema
        .replacen(
            APP_BUILD_OUTCOME,
            "    passed INTEGER NOT NULL CHECK (passed IN (0, 1)),\n",
            1,
        )
        .replacen(
            APP_BUILD_STEP_RESULTS,
            "result IN ('passed', 'failed', 'timed out', 'taken over')",
            1,
        )
}

/// The kinds a landing's step takes, as land_run.sql writes them.
const LAND_STEP_KINDS: &str = "kind IN ('lock', 'lists-check', 'app-wait', 'fetch', 'pick', 'checks', 'app-build', 'push', 'records', 'finish')";

/// <schema>, which holds today's landing tables, as a schema from before a
/// landing's steps took the app wait and the app build.
pub fn before_land_app_steps(schema: String) -> String {
    assert_eq!(schema.matches(LAND_STEP_KINDS).count(), 1);
    schema.replacen(
        LAND_STEP_KINDS,
        "kind IN ('lock', 'lists-check', 'fetch', 'pick', 'checks', 'push', 'records', 'finish')",
        1,
    )
}

/// The column that names who ends a condition, as item.sql writes it.
const CONDITION_ENDER_COLUMN: &str = "    until TEXT NOT NULL CONSTRAINT item_wait_condition_ender_known CHECK (until IN ('agent', 'coordinator', 'ci')),\n";

/// The schema text before a condition named who ends it: the schema before
/// the item events without the ender's column.
fn schema_before_condition_enders() -> String {
    let schema = before_landing_repo(with_review_section_words(db::schema_before_item_event()));
    assert_eq!(schema.matches(CONDITION_ENDER_COLUMN).count(), 1);
    schema.replacen(CONDITION_ENDER_COLUMN, "", 1)
}

/// Creates a store in <dir> with the schema from before the judge: that
/// schema's text and its stamp. Install moves it to today's schema.
pub fn store_before_judge(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(DATABASE);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(&before_app_build_stopped(before_landing_repo(
        with_review_section_words(db::schema_before_judge()),
    )))
    .unwrap();
    conn.pragma_update(None, "user_version", BEFORE_JUDGE_STAMP)
        .unwrap();
    path
}

fn has_judge(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'review_judge'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

/// A store whose stamp no move knows, such as the stamp of a schema older
/// than the first move, is refused with its stamp and left as it was.
#[test]
fn a_store_with_a_stamp_no_move_knows_is_refused_and_left_as_it_was() {
    let scratch = Scratch::new("move-unknown");
    let places = scratch.places();
    let path = store_before_judge(&places.lists.join("bae"));
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 882_817_755)
        .unwrap();
    let refused = migrate_stores(&places, 0).unwrap_err().text();
    assert!(
        refused.contains("stamp 882817755") && refused.contains("does not know"),
        "{refused}"
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        (has_judge(&conn), db::stamp_of(&conn, &path).unwrap()),
        (false, 882_817_755)
    );
}

#[test]
fn a_move_that_would_not_equal_a_fresh_schema_rolls_back() {
    let scratch = Scratch::new("move-drift");
    let places = scratch.places();
    let path = store_before_judge(&places.lists.join("bae"));
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP INDEX idx_hook_runs_started")
        .unwrap();
    let refused = migrate_stores(&places, 0).unwrap_err().text();
    assert!(
        refused.contains("not the one this builds makes"),
        "{refused}"
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        (has_judge(&conn), db::stamp_of(&conn, &path).unwrap()),
        (false, BEFORE_JUDGE_STAMP)
    );
}

#[test]
fn each_stamp_names_one_schema_and_before_counts_the_stamp_and_older_ones() {
    let distinct: std::collections::BTreeSet<i64> = STAMPS.iter().copied().collect();
    assert_eq!(distinct.len(), STAMPS.len());
    assert!(before(BEFORE_LAND_RUN_STAMP, BEFORE_LAND_RUN_STAMP));
    assert!(before(BEFORE_ITEM_EVENT_STAMP, BEFORE_LAND_RUN_STAMP));
    assert!(!before(BEFORE_HOST_SAMPLE_STAMP, BEFORE_LAND_RUN_STAMP));
}

#[test]
fn the_item_event_stamp_is_the_schema_before_the_item_events() {
    assert_eq!(
        stamp_before_show_now(before_design_place_naming(before_landing_repo(
            with_review_section_words(db::schema_before_item_event())
        ))),
        BEFORE_ITEM_EVENT_STAMP
    );
}

/// A store from before the item events gains their empty table and the mark of
/// the move's time, and equals a fresh schema.
#[test]
fn a_store_from_before_the_item_events_gains_their_table_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-item-event");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_landing_repo(
            with_review_section_words(db::schema_before_item_event()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_ITEM_EVENT_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 1_790_000_000).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let events: i64 = conn
        .query_row("SELECT count(*) FROM item_event", [], |row| row.get(0))
        .unwrap();
    assert_eq!(events, 0);
    assert_eq!(
        crate::lists::item_event::read_from(&conn).unwrap(),
        Some(1_790_000_000)
    );
}

#[test]
fn the_land_run_stamp_is_the_schema_before_the_landings_record() {
    assert_eq!(
        stamp_before_show_now(before_design_place_naming(before_landing_repo(
            with_review_section_words(db::schema_before_land_run())
        ))),
        BEFORE_LAND_RUN_STAMP
    );
}

/// A store from before the landings' record gains their empty tables and
/// equals a fresh schema.
#[test]
fn a_store_from_before_the_landings_record_gains_their_tables_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-land-run");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_landing_repo(
            with_review_section_words(db::schema_before_land_run()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_LAND_RUN_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let runs: i64 = conn
        .query_row("SELECT count(*) FROM land_run", [], |row| row.get(0))
        .unwrap();
    assert_eq!(runs, 0);
}

#[test]
fn the_exchange_time_stamp_is_the_schema_before_the_reviewer_processes_times() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_landing_repo(with_review_section_words(db::schema_before_exchange_time()))
        ))),
        BEFORE_EXCHANGE_TIME_STAMP
    );
}

/// A store from before the reviewer processes' times gains their empty table
/// and equals a fresh schema.
#[test]
fn a_store_from_before_the_exchange_times_gains_their_table_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-exchange-time");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_landing_repo(
            with_review_section_words(db::schema_before_exchange_time()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_EXCHANGE_TIME_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let times: i64 = conn
        .query_row("SELECT count(*) FROM review_exchange_time", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(times, 0);
}

#[test]
fn the_host_sample_stamp_is_the_schema_before_the_hosts_samples() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_landing_repo(with_review_section_words(db::schema_before_host_sample()))
        ))),
        BEFORE_HOST_SAMPLE_STAMP
    );
}

/// A store from before the hosts' samples gains their empty table and equals
/// a fresh schema.
#[test]
fn a_store_from_before_the_host_samples_gains_their_table_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-host-sample");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_landing_repo(
            with_review_section_words(db::schema_before_host_sample()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_HOST_SAMPLE_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let samples: i64 = conn
        .query_row("SELECT count(*) FROM host_sample", [], |row| row.get(0))
        .unwrap();
    assert_eq!(samples, 0);
}

#[test]
fn the_cargo_run_crate_stamp_is_the_schema_before_the_cargo_runs_crates() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_landing_repo(with_review_section_words(
                db::schema_before_cargo_run_crate()
            ))
        ))),
        BEFORE_CARGO_RUN_CRATE_STAMP
    );
}

/// A store from before the cargo runs' crates gains their empty table and
/// equals a fresh schema.
#[test]
fn a_store_from_before_the_cargo_run_crates_gains_their_table_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-cargo-run-crate");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_landing_repo(
            with_review_section_words(db::schema_before_cargo_run_crate()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_CARGO_RUN_CRATE_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let crates: i64 = conn
        .query_row("SELECT count(*) FROM builds_cargo_run_crate", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(crates, 0);
}

#[test]
fn the_condition_enders_stamp_is_the_schema_before_conditions_named_an_ender() {
    assert_eq!(
        stamp_before_show_now(before_design_place_naming(schema_before_condition_enders())),
        BEFORE_CONDITION_ENDERS_STAMP
    );
}

/// A store from before conditions named an ender gives each condition the
/// coordinator as its ender and equals a fresh schema.
#[test]
fn a_store_from_before_condition_enders_gives_each_condition_the_coordinator() {
    let scratch = Scratch::new("move-condition-enders");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(schema_before_condition_enders()))
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_CONDITION_ENDERS_STAMP)
            .unwrap();
        use crate::lists::fixtures::v;
        crate::lists::area::plant(&conn, &[("name", v("lists")), ("position", v(0))]).unwrap();
        crate::lists::record::plant(
            &conn,
            "record",
            &[
                ("id", v(1)),
                ("kind", v("item")),
                ("opened_at", v(5)),
                ("opened_by", v("tester")),
            ],
        )
        .unwrap();
        crate::lists::item::plant(
            &conn,
            "item",
            &[
                ("id", v(1)),
                ("record_kind", v("item")),
                ("title", v("Wait for a landing")),
                ("area", v("lists")),
                ("details", v("d")),
                ("audience", v("coordinator")),
            ],
        )
        .unwrap();
        crate::lists::item::plant(
            &conn,
            "item_wait_condition",
            &[
                ("item_id", v(1)),
                ("condition", v("builds lands the change")),
            ],
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let enders: Vec<(String, String)> = conn
        .prepare("SELECT condition, until FROM item_wait_condition")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(
        enders,
        [(
            "builds lands the change".to_string(),
            "coordinator".to_string()
        )]
    );
}

#[test]
fn the_judge_stamp_is_the_schema_before_the_judge() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_landing_repo(with_review_section_words(db::schema_before_judge()))
        ))),
        BEFORE_JUDGE_STAMP
    );
}

/// A store from before the judge gains its empty table and equals a fresh
/// schema.
#[test]
fn a_store_from_before_the_judge_gains_its_table_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-judge");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_landing_repo(
            with_review_section_words(db::schema_before_judge()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_JUDGE_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let judges: i64 = conn
        .query_row("SELECT count(*) FROM review_judge", [], |row| row.get(0))
        .unwrap();
    assert_eq!(judges, 0);
}

#[test]
fn the_landing_repo_stamp_is_the_schema_before_landings_were_found_by_repo() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_landing_repo(with_review_section_words(db::schema_before_card_state()))
        ))),
        BEFORE_LANDING_REPO_STAMP
    );
}

/// A store from before builds found a review's landing by its repo and key,
/// with that schema's text and stamp: project `bae` over repos `bae` and
/// `coven`, and an open landing of `branch:work` for each repo that
/// <landings> names, opened at 1, 2 and on. The owners' own writes make the
/// rows: that schema's project and landing tables are the ones `db::schema`
/// makes, and only the landings' indexes differ.
fn store_before_landing_repo(places: &Places, landings: &[&str]) -> std::path::PathBuf {
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(&before_app_build_stopped(before_landing_repo(
        with_review_section_words(db::schema_before_card_state()),
    )))
    .unwrap();
    crate::lists::project::init(
        &conn,
        &crate::lists::project::NewProject {
            name: "bae".into(),
            canvas: true,
            repos: vec!["bae".into(), "coven".into()],
            places: Default::default(),
            sources: Default::default(),
            specs: Default::default(),
        },
    )
    .unwrap();
    for (at, repo) in (1..).zip(landings) {
        let change = Change {
            repo,
            key: "branch:work",
        };
        add_landing(&conn, change, at).unwrap();
    }
    conn.pragma_update(None, "user_version", BEFORE_LANDING_REPO_STAMP)
        .unwrap();
    path
}

/// A store from before builds found a review's landing by its repo and key
/// gains the indexes that find it so, keeps its landings, and equals a fresh
/// schema; the database then refuses a second open landing of one change.
#[test]
fn a_store_from_before_landings_were_found_by_repo_gains_their_indexes() {
    let scratch = Scratch::new("move-landing-repo");
    let places = scratch.places();
    let path = store_before_landing_repo(&places, &["bae", "coven"]);
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let landings: i64 = conn
        .query_row("SELECT count(*) FROM review_landing", [], |row| row.get(0))
        .unwrap();
    assert_eq!(landings, 2);
    let change = Change {
        repo: "bae",
        key: "branch:work",
    };
    let second = add_landing(&conn, change, 3).unwrap_err().text();
    assert!(second.contains("UNIQUE constraint failed"), "{second}");
}

/// A store with two open landings of one change fails the move, which
/// leaves it as it was.
#[test]
fn a_store_with_two_open_landings_of_one_change_is_left_as_it_was() {
    let scratch = Scratch::new("move-landing-repo-twice");
    let places = scratch.places();
    let path = store_before_landing_repo(&places, &["bae", "bae"]);
    let refused = migrate_stores(&places, 0).unwrap_err().text();
    assert!(refused.contains("UNIQUE constraint failed"), "{refused}");
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        db::stamp_of(&conn, &path).unwrap(),
        BEFORE_LANDING_REPO_STAMP
    );
}

#[test]
fn the_card_states_stamp_is_the_schema_before_them() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_review_text_rowid(with_review_section_words(db::schema_before_card_state()))
        ))),
        BEFORE_CARD_STATE_STAMP
    );
}

/// A store from before the cards' states gains their empty tables and equals
/// a fresh schema.
#[test]
fn a_store_from_before_the_card_states_gains_their_tables_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-card-states");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_review_text_rowid(
            with_review_section_words(db::schema_before_card_state()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_CARD_STATE_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_cargo_run_outcomes_stamp_is_the_schema_before_them() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_review_text_rowid(with_review_section_words(
                db::schema_before_cargo_run_outcome()
            ))
        ))),
        BEFORE_CARGO_RUN_OUTCOME_STAMP
    );
}

/// A store from before the cargo runs' outcomes gains their empty tables and
/// equals a fresh schema.
#[test]
fn a_store_from_before_the_cargo_run_outcomes_gains_their_tables_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-cargo-run-outcomes");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_review_text_rowid(
            with_review_section_words(db::schema_before_cargo_run_outcome()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_CARGO_RUN_OUTCOME_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_step_commits_stamp_is_the_schema_before_them() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_review_text_rowid(with_review_section_words(db::schema_before_step_commits()))
        ))),
        BEFORE_STEP_COMMITS_STAMP
    );
}

/// A store from before the steps' commits gains their empty tables and equals
/// a fresh schema.
#[test]
fn a_store_from_before_the_step_commits_gains_their_tables_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-step-commits");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_review_text_rowid(
            with_review_section_words(db::schema_before_step_commits()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_STEP_COMMITS_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_review_text_stamp_is_the_schema_before_the_texts_had_row_ids() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            before_review_text_rowid(with_review_section_words(
                db::schema_before_hook_check_failure()
            ))
        ))),
        BEFORE_REVIEW_TEXT_ROWID_STAMP
    );
}

#[test]
fn the_hook_check_failures_stamp_is_the_schema_before_them() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            with_review_section_words(db::schema_before_hook_check_failure())
        ))),
        BEFORE_HOOK_CHECK_FAILURE_STAMP
    );
}

/// A store from before the failed hook checks' words gains their empty tables
/// and equals a fresh schema.
#[test]
fn a_store_from_before_the_hook_check_failures_gains_their_tables_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-hook-check-failures");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_review_section_words(
            db::schema_before_hook_check_failure(),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_HOOK_CHECK_FAILURE_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_app_build_step_failures_stamp_is_the_schema_before_them() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            with_review_section_words(db::schema_before_app_build_step_failure())
        ))),
        BEFORE_APP_BUILD_STEP_FAILURE_STAMP
    );
}

/// A store from before the failed app build steps' words gains their empty
/// tables and equals a fresh schema.
#[test]
fn a_store_from_before_the_app_build_step_failures_gains_their_tables_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-app-build-step-failures");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_review_section_words(
            db::schema_before_app_build_step_failure(),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_APP_BUILD_STEP_FAILURE_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_judge_told_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            with_review_section_words(db::schema_before_judge_told())
        ))),
        BEFORE_JUDGE_TOLD_STAMP
    );
}

/// A store from before builds recorded which findings it told the judge of
/// gains the empty table and equals a fresh schema.
#[test]
fn a_store_from_before_the_judge_told_table_gains_it_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-judge-told");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_review_section_words(
            db::schema_before_judge_told(),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_JUDGE_TOLD_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_design_circle_box_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            with_review_section_words(db::schema_before_design_circle_box())
        ))),
        BEFORE_DESIGN_CIRCLE_BOX_STAMP
    );
}

/// A store from before the circles around a box gains the empty table and
/// equals a fresh schema.
#[test]
fn a_store_from_before_the_design_circle_box_table_gains_it_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-design-circle-box");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_review_section_words(
            db::schema_before_design_circle_box(),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_DESIGN_CIRCLE_BOX_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_design_place_naming_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(before_design_place_naming(
            with_review_section_words(db::schema_before_design_variants())
        ))),
        BEFORE_DESIGN_PLACE_NAMING_STAMP
    );
}

/// A store from before a design place could name no app work yet keeps its
/// places and equals a fresh schema.
#[test]
fn a_store_from_before_design_places_named_no_app_work_keeps_its_places_and_equals_a_fresh_schema()
{
    let scratch = Scratch::new("move-design-place-naming");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_design_place_naming(
            with_review_section_words(db::schema_before_design_variants()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_DESIGN_PLACE_NAMING_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_design_variants_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(with_review_section_words(
            db::schema_before_design_variants()
        ))),
        BEFORE_DESIGN_VARIANTS_STAMP
    );
}

/// A store from before the variants of a design change equals a fresh
/// schema, which holds none of their tables either.
#[test]
fn a_store_from_before_the_design_variants_tables_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-design-variants");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_review_section_words(
            db::schema_before_design_variants(),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_DESIGN_VARIANTS_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_over_cap_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(with_review_section_words(
            with_design_variants(db::schema_before_over_cap())
        ))),
        BEFORE_OVER_CAP_STAMP
    );
}

/// A store from before the branches over the review's cap gains the empty
/// table and equals a fresh schema.
#[test]
fn a_store_from_before_the_over_cap_table_gains_it_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-over-cap");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_review_section_words(
            with_design_variants(db::schema_before_over_cap()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_OVER_CAP_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_review_section_heading_only_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(with_review_section_words(
            with_design_variants(db::with_review_texts(db::with_shot_findings(
                db::schema_before_marked_mechanical()
            )))
        ))),
        BEFORE_REVIEW_SECTION_HEADING_ONLY_STAMP
    );
}

/// A store from before the review section kept only its heading drops the
/// words, keeps each change's heading and equals a fresh schema.
#[test]
fn a_store_from_before_the_review_section_kept_only_its_heading_keeps_each_heading() {
    let scratch = Scratch::new("move-review-section-heading");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_review_section_words(
            with_design_variants(db::with_review_texts(db::with_shot_findings(
                db::schema_before_marked_mechanical(),
            ))),
        )))
        .unwrap();
        conn.pragma_update(
            None,
            "user_version",
            BEFORE_REVIEW_SECTION_HEADING_ONLY_STAMP,
        )
        .unwrap();
        use crate::lists::fixtures::v;
        crate::lists::project::plant(&conn, "repo", &[("name", v("bae"))]).unwrap();
        crate::lists::record::plant(
            &conn,
            "record",
            &[
                ("id", v(1)),
                ("kind", v("design")),
                ("opened_at", v(5)),
                ("opened_by", v("tester")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "design",
            &[
                ("id", v(1)),
                ("title", v("People rows")),
                ("details", v("d")),
                ("repo", v("bae")),
                ("worktree", v("/w")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "review_section",
            &[
                ("design_id", v(1)),
                ("heading", v("Rows")),
                ("words", v("The rows")),
            ],
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let headings: Vec<(i64, String)> = conn
        .prepare("SELECT design_id, heading FROM review_section")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(headings, [(1, "Rows".to_string())]);
}

#[test]
fn the_design_variants_left_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(with_design_variants(
            db::with_review_texts(db::with_shot_findings(db::schema_before_marked_mechanical()))
        ))),
        BEFORE_DESIGN_VARIANTS_LEFT_STAMP
    );
}

/// A store from before the variants of a design change left the schema
/// loses their tables, with the variants they kept, keeps its design changes
/// and equals a fresh schema.
#[test]
fn a_store_from_before_the_design_variants_left_loses_their_tables() {
    let scratch = Scratch::new("move-design-variants-left");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(with_design_variants(
            db::with_review_texts(db::with_shot_findings(db::schema_before_marked_mechanical())),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_DESIGN_VARIANTS_LEFT_STAMP)
            .unwrap();
        use crate::lists::fixtures::v;
        crate::lists::project::plant(&conn, "repo", &[("name", v("bae"))]).unwrap();
        crate::lists::record::plant(
            &conn,
            "record",
            &[
                ("id", v(1)),
                ("kind", v("design")),
                ("opened_at", v(5)),
                ("opened_by", v("tester")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "design",
            &[
                ("id", v(1)),
                ("title", v("People rows")),
                ("details", v("d")),
                ("repo", v("bae")),
                ("worktree", v("/w")),
            ],
        )
        .unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO design_variants (design_id, board, selector, theme, tip) VALUES (1, 'design/mocks/A.dc.html', 'p', 'dark', '{}');
INSERT INTO design_variant (design_id, position, props) VALUES (1, 0, '{{}}');",
            "a".repeat(40)
        ))
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let titles: Vec<String> = conn
        .prepare("SELECT title FROM design")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(titles, ["People rows"]);
}

#[test]
fn the_land_app_steps_stamp_is_the_schema_before_it() {
    assert_eq!(
        stamp_before_show_now(before_land_app_steps(db::with_review_texts(
            db::with_shot_findings(db::schema_before_marked_mechanical())
        ))),
        BEFORE_LAND_APP_STEPS_STAMP
    );
}

/// A landing of one step of <kind>.
fn landing(kind: crate::land_run::StepKind) -> crate::land_run::LandRun {
    crate::land_run::LandRun {
        project: "bae".to_string(),
        started_at: 5,
        repo: "bae".to_string(),
        worktree: "/w".to_string(),
        branch: None,
        by: "agent".to_string(),
        ms: 9,
        landed: true,
        items: Vec::new(),
        commits: Vec::new(),
        steps: vec![crate::land_run::Step {
            kind,
            started_at: 5,
            ms: 3,
        }],
    }
}

/// A store from before a landing's steps took the app wait and the app
/// build keeps each step and equals a fresh schema, whose check takes both.
#[test]
fn a_store_from_before_the_app_landing_steps_keeps_its_steps_and_takes_them() {
    let scratch = Scratch::new("move-land-app-steps");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let mut conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_land_app_steps(
            db::with_review_texts(db::with_shot_findings(db::schema_before_marked_mechanical())),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_LAND_APP_STEPS_STAMP)
            .unwrap();
        crate::land_run::write(&mut conn, &landing(crate::land_run::StepKind::Checks)).unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let mut conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    crate::land_run::write(&mut conn, &landing(crate::land_run::StepKind::Fetch)).unwrap();
    let kinds: Vec<String> = conn
        .prepare("SELECT kind FROM land_step ORDER BY land_id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(kinds, ["checks", "fetch"]);
}

#[test]
fn the_review_board_show_now_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&before_review_board_show_now(before_app_build_stopped(
            db::with_review_texts(db::with_shot_findings(db::schema_before_marked_mechanical()))
        ))),
        BEFORE_REVIEW_BOARD_SHOW_NOW_STAMP
    );
}

/// A store from before a review board said whether the page shows its now
/// keeps each board and its circles, and each board shows its now, as every
/// board's page did then; the store then equals a fresh schema.
#[test]
fn a_store_from_before_the_review_boards_show_now_keeps_each_board_with_its_now() {
    let scratch = Scratch::new("move-review-board-show-now");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(before_review_board_show_now(
            db::with_review_texts(db::with_shot_findings(db::schema_before_marked_mechanical())),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_REVIEW_BOARD_SHOW_NOW_STAMP)
            .unwrap();
        use crate::lists::fixtures::v;
        crate::lists::project::plant(&conn, "repo", &[("name", v("bae"))]).unwrap();
        crate::lists::record::plant(
            &conn,
            "record",
            &[
                ("id", v(1)),
                ("kind", v("design")),
                ("opened_at", v(5)),
                ("opened_by", v("tester")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "design",
            &[
                ("id", v(1)),
                ("title", v("People rows")),
                ("details", v("d")),
                ("repo", v("bae")),
                ("worktree", v("/w")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "review_section",
            &[("design_id", v(1)), ("heading", v("Rows"))],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "review_board",
            &[
                ("design_id", v(1)),
                ("position", v(0)),
                ("board", v("design/mocks/A.dc.html")),
                ("caption", v("A")),
                ("theme", v("dark")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "review_circle",
            &[
                ("design_id", v(1)),
                ("board", v(0)),
                ("position", v(0)),
                ("selector", v(".row")),
            ],
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let boards: Vec<(String, i64)> = conn
        .prepare("SELECT board, show_now FROM review_board")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(boards, [("design/mocks/A.dc.html".to_string(), 1)]);
    let circles: i64 = conn
        .query_row("SELECT count(*) FROM review_circle", [], |row| row.get(0))
        .unwrap();
    assert_eq!(circles, 1);
}

#[test]
fn the_app_build_stopped_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&before_app_build_stopped(db::with_review_texts(
            db::with_shot_findings(db::schema_before_marked_mechanical())
        ))),
        BEFORE_APP_BUILD_STOPPED_STAMP
    );
}

/// A store from before an app build run could end stopped keeps each run
/// and step: a run that passed says so, every other run failed. The store
/// then equals a fresh schema, which takes a stopped run and step.
#[test]
fn a_store_from_before_stopped_app_builds_keeps_each_run_with_how_it_ended() {
    let scratch = Scratch::new("move-app-build-stopped");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&before_app_build_stopped(db::with_review_texts(
            db::with_shot_findings(db::schema_before_marked_mechanical()),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_APP_BUILD_STOPPED_STAMP)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, passed) VALUES (1, 5, 'bae', 'mac', 'side-1', 'one', 0, 1), (2, 6, 'bae', 'mac', 'side-1', 'two', 0, 0);
INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) VALUES (1, 0, 'macos', 'step', 5, 1, 1, 'passed'), (2, 0, 'macos', 'step', 6, 1, 1, 'failed');",
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let runs: Vec<(String, String)> = conn
        .prepare("SELECT built_ref, outcome FROM app_build_runs ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(
        runs,
        [
            ("one".to_string(), "passed".to_string()),
            ("two".to_string(), "failed".to_string())
        ]
    );
    let steps: i64 = conn
        .query_row("SELECT count(*) FROM app_build_steps", [], |row| row.get(0))
        .unwrap();
    assert_eq!(steps, 2);
    drop(conn);
    crate::app_timing::record(
        &path,
        &crate::app_timing::RunRecord {
            started_at: 7,
            repo: "bae".into(),
            lane: crate::lane::Lane::MAC,
            checkout: "side-1".into(),
            built_ref: "three".into(),
            requested_commit: None,
            built_commit: None,
            who: None,
            wait_ms: 0,
            outcome: crate::run_end::RunEnd::Stopped,
            load: None,
            steps: vec![crate::app_timing::StepRecord {
                at_merge_base: None,
                name: "macos".into(),
                kind: crate::app_timing::StepKind::Step,
                started_at: 7,
                wall_ms: 1,
                cpu_ms: Some(1),
                peak_kib: None,
                result: crate::app_timing::StepResult::Stopped,
                shots: None,
            }],
            base: None,
        },
    )
    .unwrap();
}

#[test]
fn the_shots_on_volume_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::with_review_texts(db::with_shot_findings(
            db::schema_before_marked_mechanical()
        ))),
        BEFORE_SHOTS_ON_VOLUME_STAMP
    );
}

/// A store from before builds kept the shots runs on the build volume loses
/// the shot findings' table and the folder of reports beside its database,
/// keeps everything else, and equals a fresh schema.
#[test]
fn a_store_from_before_the_shots_runs_left_it_loses_their_table_and_reports() {
    let scratch = Scratch::new("move-shots-on-volume");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    let reports = dir.join("shots/0868b3ff8702-mac-mac.-d4eee7325e0d/img");
    std::fs::create_dir_all(&reports).unwrap();
    std::fs::write(reports.join("a.png"), "png").unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::with_review_texts(db::with_shot_findings(
            db::schema_before_marked_mechanical(),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_SHOTS_ON_VOLUME_STAMP)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO shot_findings (repo, commit_id, platform, prefix, shots_version, recorded_at, exit_code, findings) VALUES ('bae', 'c', 'mac', 'mac.', 'v', 5, 1, 'FAIL x');
INSERT INTO hook_runs (started_at, repo, worktree, passed, plan_ms, total_ms) VALUES (5, 'bae', '/w', 1, 0, 0);",
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    assert!(!dir.join("shots").exists());
    let runs: i64 = conn
        .query_row("SELECT count(*) FROM hook_runs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(runs, 1);
}

/// The move gives the dropped table's pages back to the disk: the store's
/// file shrinks once the findings it held are gone.
#[test]
fn a_store_from_before_the_shots_runs_left_it_shrinks_by_what_their_table_held() {
    let scratch = Scratch::new("move-shots-on-volume-shrinks");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::with_review_texts(db::with_shot_findings(
            db::schema_before_marked_mechanical(),
        )))
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_SHOTS_ON_VOLUME_STAMP)
            .unwrap();
        conn.execute(
            "INSERT INTO shot_findings (repo, commit_id, platform, prefix, shots_version, recorded_at, exit_code, findings) VALUES ('bae', 'c', 'mac', 'mac.', 'v', 5, 1, ?1)",
            ["FAIL x\n".repeat(400_000)],
        )
        .unwrap();
    }
    let size = |path: &std::path::Path| std::fs::metadata(path).unwrap().len();
    let before = size(&path);
    assert!(before > 2_000_000, "{before}");
    migrate_stores(&places, 0).unwrap();
    assert!(size(&path) < 1_000_000, "{} after the move", size(&path));
}

#[test]
fn the_review_texts_on_volume_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::with_review_texts(db::schema_before_marked_mechanical())),
        BEFORE_REVIEW_TEXTS_ON_VOLUME_STAMP
    );
}

/// A store from before builds kept the review texts on the build volume
/// writes each run's texts there, holds the hash of each answer in place of
/// the answer, loses the texts' table, keeps every record, and equals a fresh
/// schema.
#[test]
fn a_store_from_before_the_review_texts_left_it_keeps_them_on_the_volume_and_holds_hashes() {
    use crate::review::texts::{Texts, hash};
    let scratch = Scratch::new("move-review-texts");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::with_review_texts(db::schema_before_marked_mechanical()))
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_REVIEW_TEXTS_ON_VOLUME_STAMP)
            .unwrap();
        crate::review::record::tests::plant_run_with_texts_in_the_store(
            &conn,
            (
                &hash("the prompt"),
                &hash("the system"),
                &hash("the message"),
            ),
        )
        .unwrap();
        crate::review::exchange_time::record(&conn, 6, 5, 7).unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let (prompt, output_hash): (String, String) = conn
        .query_row(
            "SELECT c.prompt, e.output_hash FROM review_exchange e JOIN review_call c ON c.id = e.call_id WHERE e.id = 6",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(output_hash, hash("the answer"));
    let texts = Texts::of(&places, "bae");
    for (hash, text) in [
        (prompt.as_str(), "the prompt"),
        (output_hash.as_str(), "the answer"),
    ] {
        assert_eq!(texts.read(4, hash).unwrap(), text);
    }
    let times: i64 = conn
        .query_row("SELECT count(*) FROM review_exchange_time", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(times, 1);
}

#[test]
fn the_marked_mechanical_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_marked_mechanical()),
        BEFORE_MARKED_MECHANICAL_STAMP
    );
}

/// A store from before the coordinator could mark a branch as mechanical
/// gains the empty table and equals a fresh schema.
#[test]
fn a_store_from_before_the_marked_mechanical_table_gains_it_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-marked-mechanical");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_marked_mechanical())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_MARKED_MECHANICAL_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

/// The stamp the shots drops' move leaves is the schema before them.
#[test]
fn the_app_shots_drop_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_app_shots_drop()),
        BEFORE_APP_SHOTS_DROP_STAMP
    );
}

/// A store from before agents could drop a shots prefix from a landing gains
/// the empty table and equals a fresh schema.
#[test]
fn a_store_from_before_the_shots_drops_gains_the_table_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-shots-drop");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_app_shots_drop())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_APP_SHOTS_DROP_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_ack_repo_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_ack_repo()),
        BEFORE_ACK_REPO_STAMP
    );
}

/// A store from before the acknowledgements stopped being keyed by repo
/// loses them, keeps the table's new shape and equals a fresh schema.
#[test]
fn a_store_from_before_the_acks_left_the_repo_loses_them_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-ack-repo");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_ack_repo()).unwrap();
        crate::ack::record::tests::plant_acks_keyed_by_repo(&conn).unwrap();
        conn.pragma_update(None, "user_version", BEFORE_ACK_REPO_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let rows: i64 = conn
        .query_row("SELECT count(*) FROM ack", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn the_ack_tokens_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_ack_tokens()),
        BEFORE_ACK_TOKENS_STAMP
    );
}

/// A store from before the readings were chained by tokens loses its readings
/// and their made-up words, keeps its acknowledgements and equals a fresh
/// schema.
#[test]
fn a_store_from_before_the_ack_tokens_loses_its_readings_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-ack-tokens");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_ack_tokens()).unwrap();
        crate::ack::record::tests::plant_before_tokens(&conn).unwrap();
        conn.pragma_update(None, "user_version", BEFORE_ACK_TOKENS_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    for (table, expected) in [("ack", 1), ("ack_reading", 0)] {
        let rows: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, expected, "{table}");
    }
}

#[test]
fn the_ack_unread_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_ack_unread()),
        BEFORE_ACK_UNREAD_STAMP
    );
}

/// A store from before nothing read the time of an acknowledgement or the
/// sections of a reading keeps its acknowledgements and readings, loses the
/// time and the sections' table, and equals a fresh schema.
#[test]
fn a_store_from_before_the_unread_columns_keeps_its_acks_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-ack-unread");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_ack_unread()).unwrap();
        crate::ack::record::tests::plant_before_unread(&conn).unwrap();
        conn.pragma_update(None, "user_version", BEFORE_ACK_UNREAD_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let version: String = conn
        .query_row("SELECT version FROM ack", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, "v1");
    for table in ["ack_reading", "ack_token"] {
        let rows: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 1, "{table}");
    }
}

#[test]
fn the_review_component_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_review_component()),
        BEFORE_REVIEW_COMPONENT_STAMP
    );
}

/// A store from before a review page's entry could be a component's preview
/// keeps each entry as a board with its theme and its circles, and equals a
/// fresh schema.
#[test]
fn a_store_from_before_review_components_keeps_each_entry_as_a_board() {
    let scratch = Scratch::new("move-review-component");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_review_component())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_REVIEW_COMPONENT_STAMP)
            .unwrap();
        use crate::lists::fixtures::v;
        crate::lists::project::plant(&conn, "repo", &[("name", v("bae"))]).unwrap();
        crate::lists::record::plant(
            &conn,
            "record",
            &[
                ("id", v(1)),
                ("kind", v("design")),
                ("opened_at", v(5)),
                ("opened_by", v("tester")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "design",
            &[
                ("id", v(1)),
                ("title", v("People rows")),
                ("details", v("d")),
                ("repo", v("bae")),
                ("worktree", v("/w")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "review_section",
            &[("design_id", v(1)), ("heading", v("Rows"))],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "review_board",
            &[
                ("design_id", v(1)),
                ("position", v(0)),
                ("board", v("design/mocks/A.dc.html")),
                ("caption", v("A")),
                ("theme", v("light")),
                ("show_now", v(0)),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "review_circle",
            &[
                ("design_id", v(1)),
                ("board", v(0)),
                ("position", v(0)),
                ("selector", v(".row")),
            ],
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let entries: Vec<String> = conn
        .prepare("SELECT board || ' ' || ifnull(component, 'no component') || ' ' || theme || ' ' || show_now FROM review_board")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(entries, ["design/mocks/A.dc.html no component light 0"]);
    let circles: i64 = conn
        .query_row("SELECT count(*) FROM review_circle", [], |row| row.get(0))
        .unwrap();
    assert_eq!(circles, 1);
}

#[test]
fn the_deleted_component_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_deleted_place()),
        BEFORE_DELETED_COMPONENT_STAMP
    );
}

/// A store from before a design change could delete a component keeps each
/// deleted board, accepts a deleted component's folder, and equals a fresh
/// schema.
#[test]
fn a_store_from_before_deleted_components_keeps_each_deleted_board() {
    let scratch = Scratch::new("move-deleted-component");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_deleted_place())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_DELETED_COMPONENT_STAMP)
            .unwrap();
        use crate::lists::fixtures::v;
        crate::lists::project::plant(&conn, "repo", &[("name", v("bae"))]).unwrap();
        crate::lists::record::plant(
            &conn,
            "record",
            &[
                ("id", v(1)),
                ("kind", v("design")),
                ("opened_at", v(5)),
                ("opened_by", v("tester")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "design",
            &[
                ("id", v(1)),
                ("title", v("Old board")),
                ("details", v("d")),
                ("repo", v("bae")),
                ("worktree", v("/w")),
            ],
        )
        .unwrap();
        crate::lists::design::plant(
            &conn,
            "design_deleted",
            &[("design_id", v(1)), ("path", v("design/mocks/Old.dc.html"))],
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    {
        use crate::lists::fixtures::v;
        crate::lists::design::plant(
            &conn,
            "design_deleted",
            &[
                ("design_id", v(1)),
                ("path", v("design/system/components/Gone/")),
            ],
        )
        .unwrap();
    }
    let kept: Vec<String> = conn
        .prepare("SELECT path FROM design_deleted ORDER BY path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(
        kept,
        ["design/mocks/Old.dc.html", "design/system/components/Gone/"]
    );
}

#[test]
fn the_app_build_at_merge_base_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_app_build_at_merge_base()),
        BEFORE_APP_BUILD_AT_MERGE_BASE_STAMP
    );
}

/// A store from before builds recorded where each step ran keeps each step
/// with no flag, since builds never recorded which it was, and equals a fresh
/// schema.
#[test]
fn a_store_from_before_the_merge_base_flag_keeps_each_step_with_no_flag_and_equals_a_fresh_schema()
{
    let scratch = Scratch::new("move-at-merge-base");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_app_build_at_merge_base())
            .unwrap();
        conn.execute_batch(
            "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, outcome) VALUES (1, 5, 'bae', 'mac', 'side-1', 'one', 0, 'passed');
             INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) VALUES (1, 0, 'macos', 'step', 5, 1, 1, 'passed')",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_APP_BUILD_AT_MERGE_BASE_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    let flag: Option<bool> = conn
        .query_row("SELECT at_merge_base FROM app_build_steps", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(flag, None);
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_app_build_step_shots_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_app_build_step_shots()),
        BEFORE_APP_BUILD_STEP_SHOTS_STAMP
    );
}

/// A store from before the shots steps kept what they used keeps its steps,
/// gains the empty table and equals a fresh schema.
#[test]
fn a_store_from_before_the_shots_uses_keeps_its_steps_and_gains_the_table() {
    let scratch = Scratch::new("move-step-shots");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_app_build_step_shots())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_APP_BUILD_STEP_SHOTS_STAMP)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, outcome) VALUES (1, 5, 'bae', 'mac', 'side-1', 'b', 0, 'passed');
             INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) VALUES (1, 0, 'shots mac.a.', 'shots', 5, 1, 1, 'passed');",
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let steps: i64 = conn
        .query_row("SELECT count(*) FROM app_build_steps", [], |row| row.get(0))
        .unwrap();
    let uses: i64 = conn
        .query_row("SELECT count(*) FROM app_build_step_shots", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!((steps, uses), (1, 0));
}

#[test]
fn a_move_allows_unknown_spec_cost_and_keeps_previous_checks_and_findings() {
    use crate::lists::{fixtures, project, spec_check};
    use crate::review::call::Usage;
    let scratch = Scratch::new("move-spec-check-cost");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    let item = {
        let conn = Connection::open(&path).unwrap();
        let prior = db::schema_before_unreported_usage();
        assert_eq!(db::stamp_of_text(&prior), BEFORE_UNREPORTED_USAGE_STAMP);
        conn.execute_batch(&prior).unwrap();
        conn.pragma_update(None, "user_version", BEFORE_UNREPORTED_USAGE_STAMP)
            .unwrap();
        project::init(
            &conn,
            &project::NewProject {
                name: "demo".into(),
                canvas: true,
                repos: vec!["bae".into()],
                places: Default::default(),
                sources: Default::default(),
                specs: Default::default(),
            },
        )
        .unwrap();
        crate::lists::area::add_area(&conn, "Alpha", None).unwrap();
        let item = fixtures::item(&conn, Vec::new());
        spec_check::tests::plant_before_unreported_usage(&conn, item, "opus", None);
        spec_check::tests::plant_before_unreported_usage(&conn, item, "gpt-6.2-sol", None);
        spec_check::tests::plant_before_unreported_usage(
            &conn,
            item,
            "opus",
            Some("bin/custom-reviewer exited with exit status: 1: limit"),
        );
        item
    };
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    spec_check::tests::record_one(&conn, item, "gpt-6.2-astra", Usage::default());
    assert_eq!(
        spec_check::tests::recorded_usage(&conn),
        [
            (Some(0), Some(0)),
            (Some(0), None),
            (None, None),
            (None, None)
        ]
    );
    let check = &spec_check::read_all(&conn).unwrap()[&item];
    assert_eq!(check.len(), 4);
    assert!(
        check
            .iter()
            .all(|check| check.conflicts == 1 && check.unstated == 1)
    );
}

#[test]
fn a_store_from_before_review_calls_recorded_open_verdicts_gains_the_empty_table() {
    let scratch = Scratch::new("move-review-kept-open");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        let prior = db::schema_before_review_kept_open();
        assert_eq!(db::stamp_of_text(&prior), BEFORE_REVIEW_KEPT_OPEN_STAMP);
        conn.execute_batch(&prior).unwrap();
        conn.pragma_update(None, "user_version", BEFORE_REVIEW_KEPT_OPEN_STAMP)
            .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM review_kept_open", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn earlier_review_findings_keep_their_reported_lines_without_claiming_verification() {
    use crate::review::record::{FindingLine, findings_of_run};

    let scratch = Scratch::new("move-review-finding-site");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        let prior = db::schema_before_finding_site();
        assert_eq!(db::stamp_of_text(&prior), BEFORE_REVIEW_FINDING_SITE_STAMP);
        conn.execute_batch(&prior).unwrap();
        crate::review::record::tests::plant_finding_before_head_sites(&conn);
        conn.pragma_update(None, "user_version", BEFORE_REVIEW_FINDING_SITE_STAMP)
            .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    let findings = findings_of_run(&conn, 1).unwrap();
    assert_eq!(findings[0].line, FindingLine::Legacy(7));
}

#[test]
fn adding_codex_destinations_keeps_registered_claude_inboxes() {
    let old = db::schema_before_codex_inboxes();
    assert_eq!(db::stamp_of_text(&old), BEFORE_CODEX_INBOX_STAMP);
    let scratch = Scratch::new("move-codex-inbox");
    let places = scratch.places();
    let dir = places.lists.join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let db = Connection::open(&path).unwrap();
        db.execute_batch(&old).unwrap();
        db.pragma_update(None, "user_version", BEFORE_CODEX_INBOX_STAMP)
            .unwrap();
        crate::lists::publish::tests::plant_legacy_listener(
            &db,
            ("/tmp/listener.sock", "design-secret"),
            (10, "designer"),
        );
        crate::review::judge::tests::plant_legacy_judge(
            &db,
            ("/tmp/judge.sock", "judge-secret"),
            ("judge-id", 11, "judge"),
        );
    }
    migrate_stores(&places, 12).unwrap();
    let db = db::open(&path, db::Make::Never).unwrap();
    for (table, expected) in [
        (
            "design_listener",
            ("claude", "/tmp/listener.sock", "design-secret"),
        ),
        (
            "review_judge",
            ("claude", "/tmp/judge.sock", "judge-secret"),
        ),
    ] {
        let stored: (String, String, String) = db
            .query_row(
                &format!("SELECT runtime, address, token FROM {table}"),
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (stored.0.as_str(), stored.1.as_str(), stored.2.as_str()),
            expected
        );
    }
}

#[test]
fn the_landing_abandoned_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_landing_abandoned()),
        BEFORE_LANDING_ABANDONED_STAMP
    );
}

#[test]
fn an_app_build_run_keeps_its_checkout_when_the_store_adds_requested_commits() {
    let scratch = Scratch::new("move-app-build-target");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    let schema = db::schema_before_app_build_requested_commit();
    assert_eq!(
        db::stamp_of_text(&schema),
        BEFORE_APP_BUILD_REQUESTED_COMMIT_STAMP
    );
    let commit = "a".repeat(40);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&schema).unwrap();
        conn.execute(
            "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, outcome)
             VALUES (1, 1000, 'demo', 'mac', 'side-1', 'work', 0, 'passed')",
            [],
        )
        .unwrap();
        crate::app_build_commit::record(&conn, 1, &commit).unwrap();
        conn.pragma_update(
            None,
            "user_version",
            BEFORE_APP_BUILD_REQUESTED_COMMIT_STAMP,
        )
        .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let run = crate::app_timing::read_named_run(&path).unwrap();
    assert_eq!(
        run.built_commit.map(|built| built.sha).as_deref(),
        Some(commit.as_str())
    );
    assert_eq!(run.requested_commit, None);
}

/// A store from before a landing could end abandoned keeps each landing, open
/// or landed, equals a fresh schema, and then takes an abandoned landing and
/// a new open landing of the same change together.
#[test]
fn a_store_from_before_abandoned_landings_keeps_its_landings_and_equals_a_fresh_schema() {
    let scratch = Scratch::new("move-landing-abandoned");
    let places = scratch.places();
    let dir = places.lists.join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_landing_abandoned())
            .unwrap();
        crate::lists::project::init(
            &conn,
            &crate::lists::project::NewProject {
                name: "demo".into(),
                canvas: true,
                repos: vec!["demo".into()],
                places: Default::default(),
                sources: Default::default(),
                specs: Default::default(),
            },
        )
        .unwrap();
        crate::review::record::tests::plant_landings_before_abandoned(&conn);
        conn.pragma_update(None, "user_version", BEFORE_LANDING_ABANDONED_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let landings: Vec<(i64, Option<i64>, Option<i64>)> = conn
        .prepare("SELECT id, landed_run, abandoned_at FROM review_landing ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(landings, [(1, None, None), (2, Some(7), None)]);
    crate::review::record::record_abandoned(&conn, 1, "gone", 10).unwrap();
    let change = Change {
        repo: "demo",
        key: "branch:a",
    };
    add_landing(&conn, change, 11).unwrap();
}

#[test]
fn a_store_from_before_reused_shots_keeps_its_steps_and_their_shots_details() {
    use crate::app_build_step_shots::{self, BaseRun, Pictures, ShotsUse};
    use crate::app_timing::{StepKind, StepRecord, StepResult};

    let scratch = Scratch::new("move-reused-shots");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    let schema = db::schema_before_reused_shots();
    assert_eq!(db::stamp_of_text(&schema), BEFORE_REUSED_SHOTS_STAMP);
    {
        let mut conn = Connection::open(&path).unwrap();
        conn.execute_batch(&schema).unwrap();
        conn.pragma_update(None, "user_version", BEFORE_REUSED_SHOTS_STAMP)
            .unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute_batch(
            "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, outcome) VALUES (1, 5, 'bae', 'mac', 'side-1', 'work', 0, 'passed');
             INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, at_merge_base, result) VALUES (1, 0, 'shots mac.a.', 'shots', 5, 1, 1, 1, 'passed');",
        )
        .unwrap();
        crate::app_build_commit::record(&tx, 1, "0123456789abcdef0123456789abcdef01234567")
            .unwrap();
        app_build_step_shots::record(
            &tx,
            1,
            &[StepRecord {
                name: "shots mac.a.".into(),
                kind: StepKind::Shots,
                started_at: 5,
                wall_ms: 1,
                cpu_ms: Some(1),
                peak_kib: None,
                at_merge_base: Some(true),
                result: StepResult::Passed,
                shots: Some(ShotsUse {
                    environment: "26B131-17C529".into(),
                    base_run: BaseRun::NotNeeded,
                    pictures: Some(Pictures {
                        reused: 0,
                        captured: 1,
                    }),
                }),
            }],
        )
        .unwrap();
        tx.commit().unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let run = crate::app_timing::read_named_run(&path).unwrap();
    assert_eq!(run.steps[0].at_merge_base, Some(true));
    assert!(run.built_commit.unwrap().reused_shots.is_empty());
    assert_eq!(
        run.steps[0].shots.as_ref().unwrap().environment,
        "26B131-17C529"
    );
}

#[test]
fn the_ack_version_time_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_ack_version_time()),
        BEFORE_ACK_VERSION_TIME_STAMP
    );
}

/// A store from before builds stopped keeping the time of each acknowledged
/// version keeps the acknowledgements of versions it kept sections of, loses
/// the others (their agents read the text again), and equals a fresh schema.
#[test]
fn a_store_from_before_the_version_time_keeps_the_acks_of_kept_versions_and_equals_a_fresh_schema()
{
    let scratch = Scratch::new("move-ack-version-time");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_ack_version_time())
            .unwrap();
        crate::ack::record::tests::plant_before_version_time(&conn).unwrap();
        conn.pragma_update(None, "user_version", BEFORE_ACK_VERSION_TIME_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let agents: Vec<String> = conn
        .prepare("SELECT agent FROM ack")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(agents, vec!["kept"]);
    let sections: i64 = conn
        .query_row("SELECT count(*) FROM ack_version_section", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(sections, 1);
}

#[test]
fn the_running_tier_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_running_tier()),
        BEFORE_RUNNING_TIER_STAMP
    );
}

/// A store from before running items recorded their tier gives each running
/// item the implementation tier, keeps its places, and equals a fresh schema.
#[test]
fn a_store_from_before_the_tier_gives_each_running_item_the_implementation_tier() {
    let scratch = Scratch::new("move-running-tier");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_running_tier())
            .unwrap();
        crate::lists::fixtures::fill(&conn);
        let item = crate::lists::fixtures::item(&conn, Vec::new());
        crate::lists::running::tests::plant_running_before_tier(&conn, item);
        conn.pragma_update(None, "user_version", BEFORE_RUNNING_TIER_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let tier: String = conn
        .query_row("SELECT tier FROM running", [], |row| row.get(0))
        .unwrap();
    assert_eq!(tier, "implementation");
    let places: i64 = conn
        .query_row("SELECT count(*) FROM running_place", [], |row| row.get(0))
        .unwrap();
    assert_eq!(places, 1);
}

#[test]
fn the_kept_open_reason_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_kept_open_reason()),
        BEFORE_KEPT_OPEN_REASON_STAMP
    );
}

/// A store from before review calls recorded the reason of each verdict that
/// kept a finding open gives each verdict it keeps the reason that says builds
/// recorded none, and equals a fresh schema.
#[test]
fn a_store_from_before_the_kept_open_reason_gives_its_verdicts_the_unrecorded_reason() {
    let scratch = Scratch::new("move-kept-open-reason");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_kept_open_reason())
            .unwrap();
        crate::review::kept_open::tests::plant_before_reason(&conn);
        conn.pragma_update(None, "user_version", BEFORE_KEPT_OPEN_REASON_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let reasons: Vec<String> = conn
        .prepare("SELECT reason FROM review_kept_open")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(reasons, [crate::review::kept_open::UNRECORDED_REASON]);
}

#[test]
fn the_kept_correction_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_kept_correction()),
        BEFORE_KEPT_CORRECTION_STAMP
    );
}

#[test]
fn a_store_from_before_kept_corrections_gains_the_empty_table() {
    let scratch = Scratch::new("move-kept-correction");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_kept_correction())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_KEPT_CORRECTION_STAMP)
            .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM review_kept_correction", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn the_no_board_link_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_no_board_link()),
        BEFORE_NO_BOARD_LINK_STAMP
    );
}

/// A store from before a design change stopped keeping the canvas link of
/// each board loses the links' table and equals a fresh schema.
#[test]
fn a_store_from_before_board_links_left_loses_their_table() {
    let scratch = Scratch::new("move-no-board-link");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_no_board_link())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_NO_BOARD_LINK_STAMP)
            .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'design_board'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

#[test]
fn the_agent_record_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_agent_record()),
        BEFORE_AGENT_RECORD_STAMP
    );
}

#[test]
fn a_store_from_before_agent_records_gains_the_empty_tables() {
    let scratch = Scratch::new("move-agent-record");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_agent_record())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_AGENT_RECORD_STAMP)
            .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    for table in ["agent", "agent_item", "agent_process"] {
        let rows: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_agent_item_given_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_agent_item_given()),
        BEFORE_AGENT_ITEM_GIVEN_STAMP
    );
}

/// A store from before builds recorded when each agent was given each item
/// keeps each agent's items, each given when its agent started.
#[test]
fn a_store_from_before_given_times_gives_each_item_its_agents_start() {
    let scratch = Scratch::new("move-agent-item-given");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_agent_item_given())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_AGENT_ITEM_GIVEN_STAMP)
            .unwrap();
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute_batch(
            "INSERT INTO agent (session, role, model, tier, folder, brief, started_at, started_by) \
             VALUES ('s1', 'planner', 'm', 'strongest', '/w', 'b.md', 70, 'coordinator');
             INSERT INTO record (id, kind, opened_at, opened_by) VALUES (1, 'item', 5, 'coordinator');
             INSERT INTO area (name, position) VALUES ('A', 0);
             INSERT INTO item (id, title, area, details, audience) VALUES (1, 'T', 'A', 'D', 'coordinator');
             INSERT INTO agent_item (session, item) VALUES ('s1', 1);",
        )
        .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    let given: (String, i64, i64) = conn
        .query_row(
            "SELECT session, item, given_at FROM agent_item",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(given, ("s1".into(), 1, 70));
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_no_over_cap_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_no_over_cap()),
        BEFORE_NO_OVER_CAP_STAMP
    );
}

/// A store from before the review lost its cap loses the table of branches
/// over it, settles a question about one that still waits on the person,
/// leaves a question the person dropped as it is, and equals a fresh schema.
#[test]
fn a_store_from_before_the_review_lost_its_cap_loses_the_table_and_settles_open_questions() {
    let scratch = Scratch::new("move-no-over-cap");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_no_over_cap())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_NO_OVER_CAP_STAMP)
            .unwrap();
        let stamp = crate::lists::Stamp {
            at: 1,
            by: "a".to_string(),
        };
        crate::lists::project::init(
            &conn,
            &crate::lists::project::NewProject {
                name: "demo".to_string(),
                canvas: false,
                repos: vec!["demo".to_string()],
                places: Default::default(),
                sources: Default::default(),
                specs: Default::default(),
            },
        )
        .unwrap();
        for key in ["one", "two"] {
            let id = crate::lists::question::ask(
                &conn,
                crate::lists::question::NewQuestion {
                    title: format!("Review {key}?"),
                    details: "d".to_string(),
                    kind: crate::lists::question::QuestionKind::Question,
                    effect: crate::lists::question::Effect::SlowsAgents,
                    blocks_nothing: Some("x".to_string()),
                    first: None,
                    plan: None,
                    origin: None,
                },
                &stamp,
            )
            .unwrap();
            conn.execute(
                "INSERT INTO review_over_cap (repo, key, patch_id, at, question_id) VALUES ('demo', ?1, '0123456789012345678901234567890123456789', 1, ?2)",
                rusqlite::params![key, id],
            )
            .unwrap();
            if key == "two" {
                crate::lists::record::close(
                    &conn,
                    id,
                    crate::lists::How::Dropped("no".into()),
                    &stamp,
                )
                .unwrap();
            }
        }
    }
    move_store(&places, &path, 5).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let closed: Vec<(i64, String)> = conn
        .prepare("SELECT record_id, how FROM closing ORDER BY record_id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        closed,
        [(1, "settled".to_string()), (2, "dropped".to_string())]
    );
}

#[test]
fn the_item_change_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_item_change()),
        BEFORE_ITEM_CHANGE_STAMP
    );
}

#[test]
fn a_store_from_before_item_changes_gains_the_empty_tables() {
    let scratch = Scratch::new("move-item-change");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_item_change())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_ITEM_CHANGE_STAMP)
            .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    for table in ["item_change", "item_change_read"] {
        let rows: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}

#[test]
fn the_backlog_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_backlog()),
        BEFORE_BACKLOG_STAMP
    );
}

/// A store of the schema before the backlog, with project `demo` and area
/// Alpha, at <path>.
fn store_before_backlog(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&db::schema_before_backlog()).unwrap();
    conn.pragma_update(None, "user_version", BEFORE_BACKLOG_STAMP)
        .unwrap();
    crate::lists::project::init(
        &conn,
        &crate::lists::project::NewProject {
            name: "demo".to_string(),
            canvas: false,
            repos: vec!["demo".to_string()],
            places: Default::default(),
            sources: Default::default(),
            specs: Default::default(),
        },
    )
    .unwrap();
    crate::lists::area::add_area(&conn, "Alpha", None).unwrap();
    conn
}

fn old_record(conn: &Connection, kind: &str) -> i64 {
    conn.execute(
        "INSERT INTO record (kind, opened_at, opened_by) VALUES (?1, 1, 'a')",
        [kind],
    )
    .unwrap();
    conn.last_insert_rowid()
}

fn old_question(conn: &Connection, kind: &str, title: &str) -> i64 {
    let id = old_record(conn, "question");
    conn.execute(
        "INSERT INTO question (id, title, details, kind, effect, blocks_nothing) VALUES (?1, ?2, 'the details', ?3, 'cleanup', 'x')",
        rusqlite::params![id, title, kind],
    )
    .unwrap();
    id
}

fn old_item(conn: &Connection, title: &str, waits_on: &[i64]) -> i64 {
    let id = old_record(conn, "item");
    conn.execute(
        "INSERT INTO item (id, title, area, details, audience) VALUES (?1, ?2, 'Alpha', 'd', 'coordinator')",
        rusqlite::params![id, title],
    )
    .unwrap();
    for question in waits_on {
        conn.execute(
            "INSERT INTO item_wait_question (item_id, on_question) VALUES (?1, ?2)",
            [id, *question],
        )
        .unwrap();
    }
    id
}

fn old_closing(conn: &Connection, id: i64, kind: &str, how: &str, reason: &str) {
    conn.execute(
        "INSERT INTO closing (record_id, kind, how, at, by, reason) VALUES (?1, ?2, ?3, 2, 'a', ?4)",
        rusqlite::params![id, kind, how, reason],
    )
    .unwrap();
}

#[test]
fn a_store_from_before_the_backlog_moves_held_work_into_it_and_drops_deferred_closings() {
    let scratch = Scratch::new("move-backlog");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    let (entry, first, second, closed_entry, deferred_item, deferred_question) = {
        let conn = store_before_backlog(&path);
        let entry = old_question(&conn, "held", "Start the fixes");
        let first = old_item(&conn, "Fix the first thing now", &[entry]);
        let second = old_item(&conn, "Fix the second thing now", &[entry]);
        let closed_entry = old_question(&conn, "held", "Start the old fixes");
        old_closing(&conn, closed_entry, "question", "dropped", "no");
        let deferred_item = old_item(&conn, "Do the later thing now", &[]);
        old_closing(&conn, deferred_item, "item", "deferred", "https://x/1");
        let deferred_question = old_question(&conn, "question", "Ask the later thing");
        old_closing(
            &conn,
            deferred_question,
            "question",
            "deferred",
            "https://x/2",
        );
        (
            entry,
            first,
            second,
            closed_entry,
            deferred_item,
            deferred_question,
        )
    };
    move_store(&places, &path, 5).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let backlog: Vec<(i64, String, i64, String)> = conn
        .prepare("SELECT item_id, why, at, by FROM item_backlog ORDER BY item_id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let why = "Start the fixes: the details".to_string();
    assert_eq!(
        backlog,
        [
            (first, why.clone(), 5, "builds install".to_string()),
            (second, why, 5, "builds install".to_string())
        ]
    );
    let waits: i64 = conn
        .query_row("SELECT COUNT(*) FROM item_wait_question", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(waits, 0);
    let closing = |id: i64| -> (String, String) {
        conn.query_row(
            "SELECT how, reason FROM closing WHERE record_id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(
        closing(entry),
        (
            "done".to_string(),
            format!("moved to the backlog with items {first}, {second}")
        )
    );
    assert_eq!(
        closing(closed_entry),
        ("dropped".to_string(), "no".to_string())
    );
    assert_eq!(
        closing(deferred_item),
        ("dropped".to_string(), "deferred to https://x/1".to_string())
    );
    assert_eq!(
        closing(deferred_question),
        ("dropped".to_string(), "deferred to https://x/2".to_string())
    );
    let held: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM question WHERE kind = 'your-step'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(held, 2, "each held entry is a your-step entry now");
    assert!(
        crate::lists::check::faults(&conn, "demo")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_store_whose_held_entry_gates_a_running_item_or_no_item_refuses_the_move_and_names_it() {
    for (name, running) in [
        ("move-backlog-running", true),
        ("move-backlog-empty", false),
    ] {
        let scratch = Scratch::new(name);
        let places = scratch.places();
        let path = scratch.dir.join(DATABASE);
        let (entry, item) = {
            let conn = store_before_backlog(&path);
            let entry = old_question(&conn, "held", "Start the fixes");
            let item = if running {
                let item = old_item(&conn, "Fix the first thing now", &[entry]);
                crate::lists::running::start(
                    &conn,
                    &[crate::lists::Id(item as u32)],
                    &[crate::lists::Running {
                        worktree: "/d/demo-worktrees/side-1".to_string(),
                        branch: "work".to_string(),
                        brief: "plans/b.md".to_string(),
                        since: crate::lists::Stamp {
                            at: 1,
                            by: "a".to_string(),
                        },
                        tier: crate::model_tier::Tier::Implementation,
                    }],
                )
                .unwrap();
                item
            } else {
                0
            };
            (entry, item)
        };
        let said = move_store(&places, &path, 5).unwrap_err().text();
        assert!(said.contains(&format!("#{entry}")), "{said}");
        if running {
            assert!(said.contains(&format!("#{item}")), "{said}");
        }
        let conn = Connection::open(&path).unwrap();
        assert_eq!(
            db::stamp_of(&conn, &path).unwrap(),
            BEFORE_BACKLOG_STAMP,
            "the store is left as it was"
        );
    }
}

#[test]
fn a_store_whose_item_waits_on_two_open_held_entries_refuses_the_move_and_names_both() {
    let scratch = Scratch::new("move-backlog-two");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    let (first, second, item) = {
        let conn = store_before_backlog(&path);
        let first = old_question(&conn, "held", "Start the fixes");
        let second = old_question(&conn, "held", "Start the other fixes");
        let item = old_item(&conn, "Fix the first thing now", &[first, second]);
        (first, second, item)
    };
    let said = move_store(&places, &path, 5).unwrap_err().text();
    assert!(
        said.contains(&format!("#{item}"))
            && said.contains(&format!("#{first}"))
            && said.contains(&format!("#{second}")),
        "{said}"
    );
}

#[test]
fn the_reopen_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_reopen()),
        BEFORE_REOPEN_STAMP
    );
}

/// A store from before a closed finding could close again keeps every
/// `review_closed` row, equals a fresh schema, and takes a second close of
/// the same finding.
#[test]
fn a_store_from_before_findings_could_close_again_keeps_each_close() {
    let scratch = Scratch::new("move-reopen");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_reopen()).unwrap();
        crate::review::record::tests::plant_finding_before_head_sites(&conn);
        crate::review::record::tests::plant_close_before_reopen(&conn);
        conn.pragma_update(None, "user_version", BEFORE_REOPEN_STAMP)
            .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let closes: Vec<(i64, i64)> = conn
        .prepare("SELECT finding_id, run_id FROM review_closed")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(closes, [(1, 2)]);
    assert!(crate::review::record::tests::close_again(&conn));
}

#[test]
fn the_base_misses_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_base_misses()),
        BEFORE_BASE_MISSES_STAMP
    );
}

/// A store from before builds recorded why the merge base's saved run was
/// missing keeps its built steps, which read as having an unrecorded cause, and
/// equals a fresh schema.
#[test]
fn a_store_from_before_the_miss_causes_keeps_its_built_steps_with_an_unrecorded_cause() {
    use crate::shots_cache::MissCause;

    let scratch = Scratch::new("move-base-misses");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_base_misses())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_BASE_MISSES_STAMP)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, outcome) VALUES (1, 5, 'bae', 'mac', 'side-1', 'b', 0, 'passed');
             INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) VALUES (1, 0, 'shots mac.a.', 'shots', 5, 1, 1, 'passed');
             INSERT INTO app_build_step_shots (run_id, position, environment, base_run) VALUES (1, 0, 'E', 'built');",
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let run = crate::app_timing::read_named_run(&path).unwrap();
    assert_eq!(
        run.steps[0].shots.as_ref().unwrap().base_run,
        crate::app_build_step_shots::BaseRun::Built(MissCause::Unrecorded)
    );
}

#[test]
fn the_foreign_waits_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_foreign_waits()),
        BEFORE_FOREIGN_WAITS_STAMP
    );
}

/// A store from before an item could wait on an item of another project gets
/// the empty table, keeps its items and waits, and equals a fresh schema.
#[test]
fn a_store_from_before_foreign_waits_gets_the_table_and_keeps_its_waits() {
    let scratch = Scratch::new("move-foreign-waits");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_foreign_waits())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_FOREIGN_WAITS_STAMP)
            .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let waits: i64 = conn
        .query_row("SELECT COUNT(*) FROM item_wait_foreign", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(waits, 0);
}

#[test]
fn the_named_lanes_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_named_lanes()),
        BEFORE_NAMED_LANES_STAMP
    );
}

/// A store from before a lane could be any app keeps each app build run, with
/// its step, and each dropped prefix, equals a fresh schema, and then takes a
/// web lane's run and drop.
#[test]
fn a_store_from_before_named_lanes_keeps_its_runs_and_drops_and_takes_a_web_lane() {
    let scratch = Scratch::new("move-named-lanes");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    const RUN: &str = "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, wait_ms, outcome) VALUES";
    const DROP: &str =
        "INSERT INTO app_shots_drop (id, repo, branch, lane, prefix, at, by, why) VALUES";
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_named_lanes())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_NAMED_LANES_STAMP)
            .unwrap();
        conn.execute_batch(&format!(
            "INSERT INTO repo (name) VALUES ('bae');
             {RUN} (1, 5, 'bae', 'mac', 'side-1', 'b', 0, 'passed');
             INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) VALUES (1, 0, 'shots mac.a.', 'shots', 5, 1, 1, 'passed');
             {DROP} (7, 'bae', 'b', 'android', 'android.a.', 5, 'agent', 'why');"
        ))
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let kept: (String, String, i64, String) = conn
        .query_row(
            "SELECT r.lane, s.name, d.id, d.lane FROM app_build_runs r
             JOIN app_build_steps s ON s.run_id = r.id JOIN app_shots_drop d ON d.branch = r.built_ref",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        kept,
        ("mac".into(), "shots mac.a.".into(), 7, "android".into())
    );
    conn.execute_batch(&format!(
        "{RUN} (2, 6, 'bae', 'web', 'side-1', 'b', 0, 'passed');
         {DROP} (8, 'bae', 'b', 'web', 'web.a.', 6, 'agent', 'why');"
    ))
    .unwrap();
}

#[test]
fn the_no_spec_decided_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_no_spec_decided()),
        BEFORE_NO_SPEC_DECIDED_STAMP
    );
}

/// A store from before a spec check stopped keeping the decision a take gave
/// for a conflict keeps each check, with its items and findings, and equals a
/// fresh schema.
#[test]
fn a_store_from_before_no_spec_decided_keeps_its_checks_and_findings() {
    use crate::lists::{fixtures, project, spec_check};
    let scratch = Scratch::new("move-no-spec-decided");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    let item = {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_no_spec_decided())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_NO_SPEC_DECIDED_STAMP)
            .unwrap();
        project::init(
            &conn,
            &project::NewProject {
                name: "demo".into(),
                canvas: true,
                repos: vec!["bae".into()],
                places: Default::default(),
                sources: Default::default(),
                specs: Default::default(),
            },
        )
        .unwrap();
        crate::lists::area::add_area(&conn, "Alpha", None).unwrap();
        let item = fixtures::item(&conn, Vec::new());
        spec_check::tests::record_one(&conn, item, "opus", crate::review::call::Usage::ZERO);
        let question = fixtures::question(&conn);
        conn.execute(
            "UPDATE spec_check SET decided_id = ?1, decided_kind = 'question'",
            [question],
        )
        .unwrap();
        item
    };
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let checks = &spec_check::read_all(&conn).unwrap()[&item];
    assert_eq!(checks.len(), 1);
    assert_eq!((checks[0].conflicts, checks[0].unstated), (1, 1));
}

#[test]
fn the_app_build_bases_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_app_build_bases()),
        BEFORE_APP_BUILD_BASES_STAMP
    );
}

/// A store from before builds recorded the merge base each app build built
/// gets the empty table, keeps its runs, and equals a fresh schema.
#[test]
fn a_store_from_before_app_build_bases_gets_the_table_and_keeps_its_runs() {
    let scratch = Scratch::new("move-app-build-bases");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_app_build_bases())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_APP_BUILD_BASES_STAMP)
            .unwrap();
        conn.execute(
            "INSERT INTO app_build_runs (started_at, repo, lane, checkout, built_ref, wait_ms, outcome) VALUES (5, 'bae', 'mac', 'side-1', 'b', 0, 'passed')",
            [],
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    assert_eq!((count("app_build_runs"), count("app_build_bases")), (1, 0));
}

#[test]
fn the_app_build_step_peaks_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_app_build_step_peaks()),
        BEFORE_APP_BUILD_STEP_PEAKS_STAMP
    );
}

/// A store from before builds recorded each step's peak memory gets the empty
/// table, keeps its runs and steps, and equals a fresh schema.
#[test]
fn a_store_from_before_app_build_step_peaks_gets_the_table_and_keeps_its_steps() {
    let scratch = Scratch::new("move-app-build-step-peaks");
    let places = scratch.places();
    let dir = places.lists.join("bae");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_app_build_step_peaks())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_APP_BUILD_STEP_PEAKS_STAMP)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO app_build_runs (started_at, repo, lane, checkout, built_ref, wait_ms, outcome) VALUES (5, 'bae', 'mac', 'side-1', 'b', 0, 'passed');
             INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) VALUES (1, 0, 'macos', 'step', 5, 1, 1, 'passed');",
        )
        .unwrap();
    }
    migrate_stores(&places, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    let count = |table: &str| -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    assert_eq!(
        (count("app_build_steps"), count("app_build_step_peaks")),
        (1, 0)
    );
    let cpu: Option<i64> = conn
        .query_row("SELECT cpu_ms FROM app_build_steps", [], |row| row.get(0))
        .unwrap();
    assert_eq!(cpu, Some(1));
    conn.execute("UPDATE app_build_steps SET cpu_ms = NULL", [])
        .unwrap();
}

#[test]
fn the_judge_agent_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_judge_agent()),
        BEFORE_JUDGE_AGENT_STAMP
    );
}

/// A store from before `builds agent run` could start a judge keeps each
/// agent's row with its brief and its places, and takes a judge afterwards.
#[test]
fn a_store_from_before_judge_agents_keeps_its_agents_and_takes_a_judge() {
    let scratch = Scratch::new("move-judge-agent");
    let places = scratch.places();
    let path = scratch.dir.join(DATABASE);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&db::schema_before_judge_agent())
            .unwrap();
        conn.pragma_update(None, "user_version", BEFORE_JUDGE_AGENT_STAMP)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO agent (session, role, model, tier, folder, brief, started_at, started_by) \
             VALUES ('s1', 'planner', 'm', 'strongest', '/w', 'b.md', 70, 'coordinator');
             INSERT INTO agent_process (session, number, pid, started_at, message) VALUES ('s1', 1, 5, 70, 'h');",
        )
        .unwrap();
    }
    move_store(&places, &path, 0).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    let kept: (String, Option<String>) = conn
        .query_row(
            "SELECT role, brief FROM agent WHERE session = 's1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(kept, ("planner".into(), Some("b.md".into())));
    let processes: i64 = conn
        .query_row("SELECT COUNT(*) FROM agent_process", [], |row| row.get(0))
        .unwrap();
    assert_eq!(processes, 1);
    conn.execute(
        "INSERT INTO agent (session, role, model, tier, folder, started_at, started_by) \
         VALUES ('j1', 'judge', 'm', 'strongest', '/r', 80, 'builds')",
        [],
    )
    .unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}
