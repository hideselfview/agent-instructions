use super::*;
use crate::testing::Scratch;

#[test]
fn the_schema_applies_to_an_empty_database_and_every_table_is_strict() {
    let conn = memory();
    let tables: Vec<(String, i64)> = conn
        .prepare("SELECT name, strict FROM pragma_table_list WHERE schema = 'main' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    assert!(tables.len() > 30, "{tables:?}");
    for (name, strict) in tables {
        assert_eq!(strict, 1, "{name} is not STRICT");
    }
    let violations = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |_| Ok(()))
        .unwrap()
        .count();
    assert_eq!(violations, 0);
}

#[test]
fn a_new_file_gets_the_whole_schema_the_stamp_and_wal_in_its_first_transaction() {
    let scratch = Scratch::new("db-new");
    let path = scratch.dir.join(DATABASE);
    let conn = open(&path, Make::Allowed).unwrap();
    assert_eq!(stamp_of(&conn, &path).unwrap(), stamp());
    assert!(stamp() > 1, "the stamp stays off 0 and 1");
    let mode: String = conn
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let sync: i64 = conn
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .unwrap();
    assert_eq!(sync, 2, "FULL");
    let keys: i64 = conn
        .pragma_query_value(None, "foreign_keys", |row| row.get(0))
        .unwrap();
    assert_eq!(keys, 1);
    assert_eq!(schema_rows(&conn).unwrap(), schema_rows(&memory()).unwrap());
    // Opened again, it is the same database; read-only, too.
    drop(conn);
    open(&path, Make::Never).unwrap();
    assert!(open_reader(&path).unwrap().is_some());
}

#[test]
fn a_file_that_is_not_there_is_not_made_by_a_reader_or_a_writer_that_may_not() {
    let scratch = Scratch::new("db-missing");
    let path = scratch.dir.join(DATABASE);
    assert!(open(&path, Make::Never).is_err());
    assert!(open_reader(&path).unwrap().is_none());
    assert!(!path.exists());
}

#[test]
fn a_stamp_of_another_schema_and_tables_without_a_stamp_are_refused() {
    let scratch = Scratch::new("db-stamp");
    let path = scratch.dir.join(DATABASE);
    let made = open(&path, Make::Allowed).unwrap();
    made.execute_batch("DROP INDEX idx_hook_runs_started")
        .unwrap();
    made.pragma_update(None, "user_version", 12345).unwrap();
    drop(made);
    assert!(
        open(&path, Make::Allowed)
            .unwrap_err()
            .text()
            .contains("another builds schema")
    );
    assert!(
        open_reader(&path)
            .unwrap_err()
            .text()
            .contains("another builds schema")
    );
    let bare = scratch.dir.join("bare.sqlite");
    Connection::open(&bare)
        .unwrap()
        .execute_batch("CREATE TABLE t (x)")
        .unwrap();
    assert!(
        open(&bare, Make::Allowed)
            .unwrap_err()
            .text()
            .contains("no schema stamp")
    );
}

#[test]
fn the_stamp_follows_the_schema_text() {
    let a = stamp();
    assert_eq!(a, stamp());
    assert!((2..i64::from(i32::MAX)).contains(&a));
}

#[test]
fn a_busy_store_waits_for_the_other_write_to_end_and_names_nothing_to_time_out() {
    let scratch = Scratch::new("db-busy");
    let path = scratch.dir.join(DATABASE);
    let first = open(&path, Make::Allowed).unwrap();
    first.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let second = {
        let path = path.clone();
        std::thread::spawn(move || {
            let conn = open(&path, Make::Never).unwrap();
            tx.send(()).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            conn.execute_batch("COMMIT").unwrap();
        })
    };
    rx.recv().unwrap();
    first.execute_batch("COMMIT").unwrap();
    second.join().unwrap();
}

/// Each table's owner files, from the SQL files that create them: the `.rs`
/// beside the `.sql`, and its `_tests.rs`.
fn table_owners(dir: &Path) -> Vec<(String, Vec<String>)> {
    let mut owners = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "sql") {
                let stem = path.file_stem().unwrap().to_string_lossy().to_string();
                let beside = |suffix: &str| {
                    path.with_file_name(format!("{stem}{suffix}.rs"))
                        .strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .to_string()
                };
                let text = std::fs::read_to_string(&path).unwrap();
                let words: Vec<&str> = text
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .filter(|w| !w.is_empty())
                    .collect();
                for w in words.windows(3) {
                    if w[0] == "CREATE" && w[1] == "TABLE" {
                        owners.push((w[2].to_string(), vec![beside(""), beside("_tests")]));
                    }
                }
            }
        }
    }
    owners
}

/// The tables a source text writes: after `INSERT INTO`, `INSERT OR <x> INTO`,
/// `UPDATE` or `DELETE FROM`.
fn tables_written(source: &str) -> Vec<String> {
    let words: Vec<&str> = source
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let mut written = Vec::new();
    for (at, word) in words.iter().enumerate() {
        let after = |n: usize| words.get(at + n).copied().unwrap_or("");
        let table = match *word {
            "INSERT" if after(1) == "INTO" => after(2),
            "INSERT" if after(1) == "OR" && after(3) == "INTO" => after(4),
            "UPDATE" => after(1),
            "DELETE" if after(1) == "FROM" => after(2),
            _ => continue,
        };
        written.push(table.to_string());
    }
    written
}

/// Every write in <sources> (path, text) to a table of <owners> from a file
/// that is not one of its owner files.
fn foreign_writes(sources: &[(String, String)], owners: &[(String, Vec<String>)]) -> Vec<String> {
    let mut found = Vec::new();
    for (path, text) in sources {
        for table in tables_written(text) {
            if let Some((_, files)) = owners.iter().find(|(name, _)| *name == table)
                && !files.contains(path)
            {
                found.push(format!("{path} writes {table}, which {} owns", files[0]));
            }
        }
    }
    found
}

fn rust_sources(dir: &Path) -> Vec<(String, String)> {
    let mut sources = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let name = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .to_string();
                sources.push((name, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    sources.sort();
    sources
}

#[test]
fn a_write_to_a_table_outside_the_file_that_owns_it_is_found() {
    let owners = vec![(
        "area".to_string(),
        vec![
            "lists/area.rs".to_string(),
            "lists/area_tests.rs".to_string(),
        ],
    )];
    // The statements are built so this file does not hold them as text.
    let write = format!("{} INTO area (name) VALUES (?1)", "INSERT");
    let other = format!("{} OR IGNORE INTO area (name) VALUES (?1)", "INSERT");
    let delete = format!("{} FROM area", "DELETE");
    let update = format!("{} area SET name = ?1", "UPDATE");
    let source = |path: &str, text: &str| (path.to_string(), format!("db.execute(\"{text}\")"));
    let sources = vec![
        source("lists/area.rs", &write),
        source("lists/area_tests.rs", &delete),
        source("lists/item.rs", &write),
        source("lists/item_tests.rs", &other),
        source("lists/store.rs", &delete),
        source("lists/project.rs", &update),
        source("lists/project.rs", "SELECT name FROM area"),
    ];
    assert_eq!(
        foreign_writes(&sources, &owners),
        vec![
            "lists/item.rs writes area, which lists/area.rs owns",
            "lists/item_tests.rs writes area, which lists/area.rs owns",
            "lists/store.rs writes area, which lists/area.rs owns",
            "lists/project.rs writes area, which lists/area.rs owns",
        ]
    );
}

#[test]
fn every_table_is_written_only_by_the_file_that_owns_it() {
    let src =
        Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("the test run sets it")).join("src");
    let owners = table_owners(&src);
    assert!(owners.len() > 30, "{owners:?}");
    // The tables of the cargo runs and of the hook runs stay in the schema
    // with no owner left, which no file writes (`foreign_writes` below finds
    // any that does).
    let retired = [
        "hook_stats.rs",
        "hook_check_starts.rs",
        "hook_check_failure.rs",
    ];
    for (table, files) in &owners {
        for file in files {
            if !file.ends_with("_tests.rs")
                && !table.starts_with("builds_cargo_run")
                && !retired.contains(&file.as_str())
            {
                assert!(src.join(file).exists(), "{table}'s owner {file} is missing");
            }
        }
    }
    // A move rewrites rows of tables in the shape of an older schema, which
    // the owner files' functions cannot write, so migrate.rs and its tests
    // write any table.
    let sources: Vec<_> = rust_sources(&src)
        .into_iter()
        .filter(|(path, _)| path != "migrate.rs" && path != "migrate_tests.rs")
        .collect();
    let found = foreign_writes(&sources, &owners);
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn the_stamp_follows_the_schema_shape_and_ignores_comments_and_spacing() {
    let plain = "CREATE TABLE t (\n    x TEXT NOT NULL CHECK (x <> '-- a')\n) STRICT;";
    let remarked = "CREATE TABLE t (\n    -- Says\n    -- what x holds.\n    x   TEXT NOT NULL /* inline */ CHECK (x <> '-- a')\n) STRICT;";
    assert_eq!(stamp_of_text(plain), stamp_of_text(remarked));
    for other in [
        "CREATE TABLE t (\n    x TEXT NOT NULL CHECK (x <> '-- b')\n) STRICT;",
        "CREATE TABLE t (\n    x TEXT NOT NULL CHECK (x <> '--  a')\n) STRICT;",
        "CREATE TABLE t (\n    y TEXT NOT NULL CHECK (y <> '-- a')\n) STRICT;",
    ] {
        assert_ne!(stamp_of_text(plain), stamp_of_text(other), "{other}");
    }
}

/// A store whose tables were made from text with other comments is the same
/// schema as a fresh store.
#[test]
fn a_store_made_with_other_comments_has_the_schema_of_a_fresh_store() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&schema().replace(
        "-- 1 when the project publishes",
        "-- Is 1 when the project publishes",
    ))
    .unwrap();
    assert_eq!(schema_rows(&conn).unwrap(), schema_rows(&memory()).unwrap());
}

/// A store at <path> with this program's schema, then <change>, stamped as
/// another program's schema.
fn store_of_another_schema(path: &Path, change: &str) {
    drop(open(path, Make::Allowed).unwrap());
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(change).unwrap();
    conn.pragma_update(None, "user_version", stamp() + 1)
        .unwrap();
}

/// A program opens a store that a later program's schema moved by adding a
/// table, for writing and for reading.
#[test]
fn a_store_that_a_later_schema_moved_by_adding_a_table_opens() {
    let scratch = Scratch::new("db-later-adds");
    let path = scratch.dir.join(DATABASE);
    store_of_another_schema(&path, "CREATE TABLE later_table (x INTEGER) STRICT");
    open(&path, Make::Never).unwrap();
    assert!(open_reader(&path).unwrap().is_some());
}

/// A program refuses a store of another stamp whose schema lacks what this
/// program's has, and says to install.
#[test]
fn a_store_of_another_schema_that_lacks_an_index_is_refused() {
    let scratch = Scratch::new("db-other-schema");
    let path = scratch.dir.join(DATABASE);
    store_of_another_schema(&path, "DROP INDEX idx_hook_runs_started");
    let refused = open(&path, Make::Never).unwrap_err().text();
    assert!(
        refused.contains("made by another builds schema"),
        "{refused}"
    );
}

/// A store of a stamp the move knows that lacks only what this program's
/// schema adds, which the installed program moves when it opens it. No store
/// that a program made lacks only that, because each earlier store also has the
/// table of reused shots that this schema dropped, so this one is built by
/// hand: today's schema without the table of the takes.
fn store_that_lacks_a_table(scratch: &Scratch) -> std::path::PathBuf {
    let path = scratch.dir.join(DATABASE);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(&without_parts(schema(), &[SHOTS_TAKE_PART]))
        .unwrap();
    conn.pragma_update(
        None,
        "user_version",
        crate::migrate::BEFORE_SHOTS_TAKE_STAMP,
    )
    .unwrap();
    path
}

#[test]
fn the_installed_program_moves_a_store_that_lacks_only_additions() {
    let scratch = Scratch::new("db-moves");
    let path = store_that_lacks_a_table(&scratch);
    let conn = connect_read_only(&path).unwrap();
    let found = stamp_of(&conn, &path).unwrap();
    drop(conn);
    let writer = Connection::open(&path).unwrap();
    assert_eq!(moved_stamp(&writer, found, &path, true).unwrap(), stamp());
    assert_eq!(stamp_at(&path).unwrap(), stamp());
}

#[test]
fn another_build_leaves_a_store_that_lacks_only_additions_as_it_is() {
    let scratch = Scratch::new("db-moves-not");
    let path = store_that_lacks_a_table(&scratch);
    let writer = Connection::open(&path).unwrap();
    let found = stamp_of(&writer, &path).unwrap();
    assert_eq!(moved_stamp(&writer, found, &path, false).unwrap(), found);
    assert_eq!(stamp_at(&path).unwrap(), found);
}
