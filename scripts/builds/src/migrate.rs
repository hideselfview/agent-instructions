//! Moves a store from the schema before today's to today's, done in place by
//! `builds install`. A change to the schema adds the stamp of the schema
//! before it to `STAMPS`, a step to `move_store`, and the new `SCHEMA_STAMP`;
//! a store of any other stamp is refused.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension};

use crate::db::{self, Sql};
use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;

/// The stamp of the schema before builds dropped the records of the app
/// builds, the `builds cargo` runs and the hook runs, which nothing writes.
pub(crate) const BEFORE_NO_BUILD_RECORDS_STAMP: i64 = 619_970_105;

/// The stamp of the schema before a review run recorded what it left out of
/// the diff it read.
pub(crate) const BEFORE_REVIEW_LEFT_OUT_STAMP: i64 = 1_742_966_272;

/// The stamp of today's schema (`db::STAMP`). A change to the schema changes
/// its stamp, and builds then fails to compile until the change gives it a
/// move from the schema before it, since every store carries that stamp: the
/// change adds the move, puts that stamp in `STAMPS` under a name that says
/// what the schema lacked, and sets this to the new schema's stamp, which the
/// compiler's error names.
const SCHEMA_STAMP: i64 = 765_277_081;

// The compiler refuses a schema whose stamp is not SCHEMA_STAMP. A const
// assert could not print the new stamp, so the check compares two array
// lengths, and the compiler's error names both: the array's expected size is
// SCHEMA_STAMP, and the size it found is the new schema's stamp.
const _: [(); SCHEMA_STAMP as usize] = [(); db::STAMP as usize];

/// Every stamp a store can carry that `move_store` moves.
const STAMPS: [i64; 2] = [BEFORE_NO_BUILD_RECORDS_STAMP, BEFORE_REVIEW_LEFT_OUT_STAMP];

/// Drops the tables of the records that no code writes or reads, each table
/// before the table its rows point at.
const DROP_BUILD_RECORDS: &str = "
     DROP TABLE IF EXISTS app_build_step_cpu;
     DROP TABLE IF EXISTS app_build_step_swift_file;
     DROP TABLE IF EXISTS app_build_step_tokens;
     DROP TABLE IF EXISTS app_build_step_usage;
     DROP TABLE IF EXISTS app_build_base_misses;
     DROP TABLE IF EXISTS app_build_step_shots;
     DROP TABLE IF EXISTS app_build_step_failed_shot;
     DROP TABLE IF EXISTS app_build_step_failure;
     DROP TABLE IF EXISTS app_build_steps;
     DROP TABLE IF EXISTS app_build_picture_runs;
     DROP TABLE IF EXISTS app_build_requested_commit;
     DROP TABLE IF EXISTS app_build_run_commit;
     DROP TABLE IF EXISTS app_build_runs;
     DROP TABLE IF EXISTS builds_cargo_run_cores;
     DROP TABLE IF EXISTS builds_cargo_run_fresh;
     DROP TABLE IF EXISTS builds_cargo_run_unit;
     DROP TABLE IF EXISTS builds_cargo_run_failed_test;
     DROP TABLE IF EXISTS builds_cargo_run_outcome;
     DROP TABLE IF EXISTS builds_cargo_run_commit;
     DROP TABLE IF EXISTS builds_cargo_run_crate;
     DROP TABLE IF EXISTS builds_cargo_runs;
     DROP TABLE IF EXISTS hook_check_starts;
     DROP TABLE IF EXISTS hook_check_failed_file;
     DROP TABLE IF EXISTS hook_check_failure;
     DROP TABLE IF EXISTS hook_run_checks;
     DROP TABLE IF EXISTS hook_run_files;
     DROP TABLE IF EXISTS hook_runs;
";

/// Moves each project's `builds.sqlite` to today's schema. The moves run in
/// one transaction, the store is stamped as today's schema, and it must then
/// equal a fresh database's schema or the transaction rolls back. A store
/// already at today's stamp, or with no database, is left alone; any other
/// stamp is refused, and the refusal names it.
pub fn migrate_stores(places: &Places) -> Result<()> {
    for store in crate::lists::store::database_paths(places)? {
        move_store(&store)?;
    }
    Ok(())
}

/// What `builds install` does to the stores.
#[derive(Debug, PartialEq, Eq)]
pub enum StoresMove {
    /// Every store that has a schema has this program's, so install moves
    /// none.
    Nothing,
    /// Every store has this program's schema or one that this program's only
    /// adds to (`schema_adds::only_adds`), so the program that wrote the
    /// store goes on reading and writing it as it did, and install moves the
    /// stores at once.
    Adds,
    /// A store's schema differs from this program's by more than additions,
    /// or no store has a schema, so the install moves the stores only once no
    /// app build of the earlier builds is left.
    Changes,
}

/// What moving every store to this program's schema does. A store with no
/// schema yet is skipped. When no store has a schema, the function cannot tell
/// which schema the installed program writes, so it returns `Changes`.
pub fn stores_move(places: &Places) -> Result<StoresMove> {
    let mut any = false;
    let mut adds = false;
    let mut fresh = None;
    for store in crate::lists::store::database_paths(places)? {
        if !store.is_file() {
            continue;
        }
        match db::stamp_at(&store)? {
            0 => {}
            found if found == db::stamp() => any = true,
            _ => {
                let fresh = fresh.get_or_insert_with(db::memory);
                if !crate::schema_adds::only_adds(&db::connect_read_only(&store)?, fresh)? {
                    return Ok(StoresMove::Changes);
                }
                any = true;
                adds = true;
            }
        }
    }
    Ok(match (any, adds) {
        (false, _) => StoresMove::Changes,
        (true, false) => StoresMove::Nothing,
        (true, true) => StoresMove::Adds,
    })
}

/// Whether `move_store` knows how to move a store that carries <stamp>.
pub fn moves_stamp(stamp: i64) -> bool {
    STAMPS.contains(&stamp)
}

/// Moves the store at <path> to today's schema, as `migrate_stores` moves
/// each project's store.
pub fn move_store(path: &Path) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let mut conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .context(|| format!("opening {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_millis(i32::MAX as u64))
        .sql()?;
    let found = db::stamp_of(&conn, path)?;
    if found == db::stamp() || found == 0 {
        return Ok(());
    }
    if !STAMPS.contains(&found) {
        let known: Vec<String> = STAMPS.iter().map(i64::to_string).collect();
        fail!(
            "{} carries stamp {found}, which this builds does not know how to move (it knows {}, and today's {})",
            path.display(),
            known.join(", "),
            db::stamp()
        );
    }
    // Off for the moves, so a table made again keeps the references to it as
    // they are written; every reference is checked before the commit.
    conn.pragma_update(None, "foreign_keys", false).sql()?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .sql()?;
    // Another process may have moved the store while this one waited for the
    // write lock: the installed builds moves a store it opens (db.rs
    // `stamp_after_move`) as an install does.
    let now = db::stamp_of(&tx, path)?;
    if now == db::stamp() {
        return Ok(());
    }
    if now != found {
        fail!(
            "{} changed its stamp from {found} to {now} while it waited to be moved",
            path.display()
        );
    }
    // Each stamp above lacks the column; only the older one holds the records.
    tx.execute_batch(DROP_BUILD_RECORDS).sql()?;
    tx.execute_batch(db::REVIEW_LEFT_OUT_PART).sql()?;
    tx.pragma_update(None, "user_version", db::stamp()).sql()?;
    let broken: Option<String> = tx
        .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
        .optional()
        .sql()?;
    if let Some(table) = broken {
        fail!(
            "{} holds a row of {table} that points at no row after the move; it is left as it was",
            path.display()
        );
    }
    if db::schema_rows(&tx)? != db::schema_rows(&db::memory())? {
        fail!(
            "{} holds a schema that is not the one this builds makes; it is left as it was",
            path.display()
        );
    }
    tx.commit().sql()?;
    crate::output::note(format!("moved {} to today's schema", path.display()));
    Ok(())
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
pub mod tests;
