use super::*;
use crate::db::DATABASE;
use crate::testing::Scratch;

/// A store in <dir> with the schema from before the index of the calls that
/// kept a finding open, stamped so.
pub fn store_before_kept_open_finding(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(DATABASE);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(&db::schema_before_kept_open_finding())
        .unwrap();
    conn.pragma_update(None, "user_version", BEFORE_KEPT_OPEN_FINDING_STAMP)
        .unwrap();
    path
}

fn has_index(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'review_kept_open_finding'",
        [],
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
    let path = store_before_kept_open_finding(&places.lists.join("bae"));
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
        (has_index(&conn), db::stamp_of(&conn, &path).unwrap()),
        (false, 882_817_755)
    );
}

#[test]
fn a_move_that_would_not_equal_a_fresh_schema_rolls_back() {
    let scratch = Scratch::new("move-drift");
    let places = scratch.places();
    let path = store_before_kept_open_finding(&places.lists.join("bae"));
    Connection::open(&path)
        .unwrap()
        .execute_batch("DROP INDEX idx_hook_runs_started")
        .unwrap();
    let refused = migrate_stores(&places).unwrap_err().text();
    assert!(
        refused.contains("not the one this builds makes"),
        "{refused}"
    );
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        (has_index(&conn), db::stamp_of(&conn, &path).unwrap()),
        (false, BEFORE_KEPT_OPEN_FINDING_STAMP)
    );
}

#[test]
fn the_kept_open_finding_stamp_is_the_schema_before_it() {
    assert_eq!(
        db::stamp_of_text(&db::schema_before_kept_open_finding()),
        BEFORE_KEPT_OPEN_FINDING_STAMP
    );
}

/// A store from before builds indexed the calls that kept a finding open gets
/// the index and equals a fresh schema.
#[test]
fn a_store_from_before_the_kept_open_finding_index_gets_it() {
    let scratch = Scratch::new("move-kept-open-finding");
    let places = scratch.places();
    let path = store_before_kept_open_finding(&places.lists.join("bae"));
    migrate_stores(&places).unwrap();
    let conn = db::open(&path, db::Make::Never).unwrap();
    assert_eq!(
        db::schema_rows(&conn).unwrap(),
        db::schema_rows(&db::memory()).unwrap()
    );
    assert!(has_index(&conn));
}
