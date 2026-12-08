use super::*;

/// An in-memory database with <schema>.
fn database(schema: &str) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(schema).unwrap();
    conn
}

const EARLIER: &str = "
    CREATE TABLE run (id INTEGER PRIMARY KEY, name TEXT NOT NULL, size INTEGER CHECK (size >= 0));
    CREATE INDEX run_by_name ON run (name);
    CREATE TABLE step (id INTEGER PRIMARY KEY, run_id INTEGER NOT NULL REFERENCES run (id));
";

/// Whether <later> only adds to `EARLIER`.
fn adds(later: &str) -> bool {
    only_adds(&database(EARLIER), &database(later)).unwrap()
}

#[test]
fn the_same_schema_only_adds_to_itself() {
    assert!(adds(EARLIER));
}

#[test]
fn a_new_table_a_new_index_and_new_columns_that_a_write_may_leave_out_only_add() {
    assert!(adds(&format!(
        "{EARLIER}
         CREATE TABLE usage (run_id INTEGER NOT NULL REFERENCES run (id), ms INTEGER NOT NULL);
         CREATE INDEX step_by_run ON step (run_id);"
    )));
    let later = database(EARLIER);
    later
        .execute_batch(
            "ALTER TABLE run ADD COLUMN note TEXT;
             ALTER TABLE run ADD COLUMN kept INTEGER NOT NULL DEFAULT 0;",
        )
        .unwrap();
    assert!(only_adds(&database(EARLIER), &later).unwrap());
}

#[test]
fn a_new_column_that_a_write_must_fill_is_no_addition() {
    let later = database(EARLIER);
    later
        .execute_batch("ALTER TABLE run ADD COLUMN kept INTEGER NOT NULL DEFAULT 0")
        .unwrap();
    // A fresh schema may name such a column with no default only by making
    // the table again, which has the earlier program's writes fail.
    let remade = database(&EARLIER.replace(
        "size INTEGER CHECK (size >= 0)",
        "size INTEGER CHECK (size >= 0), kept INTEGER NOT NULL",
    ));
    assert!(!only_adds(&database(EARLIER), &remade).unwrap());
    assert!(only_adds(&database(EARLIER), &later).unwrap());
}

#[test]
fn a_dropped_table_is_no_addition() {
    assert!(!adds(
        "CREATE TABLE run (id INTEGER PRIMARY KEY, name TEXT NOT NULL, size INTEGER CHECK (size >= 0));
         CREATE INDEX run_by_name ON run (name);"
    ));
}

#[test]
fn a_renamed_column_is_no_addition() {
    assert!(!adds(&EARLIER.replace("name", "label")));
}

#[test]
fn a_retyped_column_is_no_addition() {
    assert!(!adds(&EARLIER.replace("size INTEGER", "size TEXT")));
}

#[test]
fn a_dropped_index_is_no_addition() {
    assert!(!adds(
        &EARLIER.replace("CREATE INDEX run_by_name ON run (name);", "")
    ));
}

#[test]
fn a_changed_check_is_no_addition() {
    assert!(!adds(&EARLIER.replace("size >= 0", "size > 0")));
}

#[test]
fn a_new_unique_constraint_is_no_addition() {
    assert!(!adds(
        &EARLIER.replace("size INTEGER CHECK", "size INTEGER UNIQUE CHECK")
    ));
}

#[test]
fn a_new_unique_index_is_no_addition() {
    assert!(!adds(&format!(
        "{EARLIER} CREATE UNIQUE INDEX run_names ON run (name);"
    )));
}

#[test]
fn a_new_trigger_is_no_addition() {
    assert!(!adds(&format!(
        "{EARLIER} CREATE TRIGGER refuse BEFORE INSERT ON step BEGIN SELECT RAISE(ABORT, 'no'); END;"
    )));
}

#[test]
fn a_dropped_foreign_key_is_no_addition() {
    assert!(!adds(&EARLIER.replace("REFERENCES run (id)", "")));
}

#[test]
fn a_new_foreign_key_on_a_column_the_earlier_program_writes_is_no_addition() {
    assert!(!adds(&EARLIER.replace(
        "name TEXT NOT NULL,",
        "name TEXT NOT NULL REFERENCES step (id),"
    )));
}

#[test]
fn checks_are_read_by_their_balanced_parentheses() {
    assert_eq!(
        checks("CREATE TABLE t ( a CHECK (a IN ('x)', 'y')), b INTEGER, CHECK(b > (1 + 2)) )"),
        ["(a IN ('x)', 'y'))", "(b > (1 + 2))"]
    );
    assert!(checks("CREATE TABLE t ( recheck TEXT, check_in INTEGER )").is_empty());
}
