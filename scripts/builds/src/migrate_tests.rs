use super::*;
use crate::db::DATABASE;
use crate::testing::Scratch;

/// The tables of the records that no code writes or reads, as the schema
/// before today's held them: the move drops each, whatever its columns, so
/// each stands in with one.
const DROPPED: [&str; 27] = [
    "app_build_step_cpu",
    "app_build_step_swift_file",
    "app_build_step_tokens",
    "app_build_step_usage",
    "app_build_base_misses",
    "app_build_step_shots",
    "app_build_step_failed_shot",
    "app_build_step_failure",
    "app_build_steps",
    "app_build_picture_runs",
    "app_build_requested_commit",
    "app_build_run_commit",
    "app_build_runs",
    "builds_cargo_run_cores",
    "builds_cargo_run_fresh",
    "builds_cargo_run_unit",
    "builds_cargo_run_failed_test",
    "builds_cargo_run_outcome",
    "builds_cargo_run_commit",
    "builds_cargo_run_crate",
    "builds_cargo_runs",
    "hook_check_starts",
    "hook_check_failed_file",
    "hook_check_failure",
    "hook_run_checks",
    "hook_run_files",
    "hook_runs",
];

/// A store in <dir> from before builds dropped those records.
pub fn store_before_no_build_records(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(DATABASE);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(db::SCHEMA).unwrap();
    conn.execute_batch("ALTER TABLE review_run DROP COLUMN left_out")
        .unwrap();
    for table in DROPPED {
        conn.execute_batch(&format!(
            "CREATE TABLE {table} (run_id INTEGER); INSERT INTO {table} VALUES (1);"
        ))
        .unwrap();
    }
    conn.pragma_update(None, "user_version", BEFORE_NO_BUILD_RECORDS_STAMP)
        .unwrap();
    path
}

fn has_table(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE name = ?1",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

/// A store whose stamp no move knows is refused with its stamp and left as it
/// was.
#[test]
fn a_store_with_a_stamp_no_move_knows_is_refused_and_left_as_it_was() {
    let scratch = Scratch::new("move-unknown");
    let places = scratch.places();
    let path = store_before_no_build_records(&places.lists.join("bae"));
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 882_817_755)
        .unwrap();
    let refused = migrate_stores(&places).unwrap_err().text();
    assert!(
        refused.contains("stamp 882817755") && refused.contains("does not know"),
        "{refused}"
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        (
            has_table(&conn, "app_build_runs"),
            db::stamp_of(&conn, &path).unwrap()
        ),
        (true, 882_817_755)
    );
}

#[test]
fn a_move_that_would_not_equal_a_fresh_schema_rolls_back() {
    let scratch = Scratch::new("move-drift");
    let places = scratch.places();
    let path = store_before_no_build_records(&places.lists.join("bae"));
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP INDEX review_kept_open_finding")
        .unwrap();
    let refused = migrate_stores(&places).unwrap_err().text();
    assert!(
        refused.contains("not the one this builds makes"),
        "{refused}"
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        (
            has_table(&conn, "app_build_runs"),
            db::stamp_of(&conn, &path).unwrap()
        ),
        (true, BEFORE_NO_BUILD_RECORDS_STAMP)
    );
}

#[test]
fn a_store_from_before_no_build_records_loses_their_tables() {
    let scratch = Scratch::new("move-no-build-records");
    let places = scratch.places();
    let path = store_before_no_build_records(&places.lists.join("bae"));
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
}
