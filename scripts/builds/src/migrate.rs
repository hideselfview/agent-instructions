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

/// The stamp of the schema before builds indexed the calls that kept a finding
/// open.
const BEFORE_KEPT_OPEN_FINDING_STAMP: i64 = 1_502_772_888;

/// The stamp of the schema before builds stopped recording the most memory
/// each app build step's processes had at once.
const BEFORE_NO_STEP_PEAKS_STAMP: i64 = 1_628_905_613;

/// The stamp of the schema before builds stopped recording the CPU time of
/// each app build step.
const BEFORE_NO_STEP_CPU_STAMP: i64 = 1_535_069_852;

/// The stamp of the schema before builds recorded what each app build step
/// used.
const BEFORE_STEP_USAGE_STAMP: i64 = 1_567_075_959;

/// The stamp of the schema before builds recorded the project's coordinator.
const BEFORE_COORDINATOR_STAMP: i64 = 1_223_515_117;

/// The stamp of the schema before builds recorded what work each app build
/// step did.
const BEFORE_STEP_WORK_STAMP: i64 = 245_121_893;

/// The stamp of the schema before builds recorded the branches over the
/// review's limit.
const BEFORE_OVER_CAP_STAMP: i64 = 1_181_195_782;

/// The stamp of the schema before builds recorded the hosts' CPU use and the
/// simulator boots a step waited for.
const BEFORE_HOST_USAGE_STAMP: i64 = 828_080_699;

/// The stamp of the schema before builds recorded what each cargo run used.
const BEFORE_CARGO_RUN_USAGE_STAMP: i64 = 724_448_396;

/// The stamp of the schema before builds recorded when each judge last gave a
/// verdict.
const BEFORE_JUDGE_VERDICT_STAMP: i64 = 1_085_492_518;

/// The stamp of the schema before builds recorded the calls on shot warnings.
const BEFORE_SHOT_WARNING_CALL_STAMP: i64 = 1_764_680_597;

/// The stamp of the schema before builds recorded which app builds make
/// pictures.
const BEFORE_PICTURE_RUN_STAMP: i64 = 1_391_490_172;

/// The stamp of the schema before builds recorded what each job was granted
/// and its CPU time over its run.
const BEFORE_JOB_RECORD_STAMP: i64 = 130_531_711;

/// The stamp of the schema before builds recorded what each job waited for.
const BEFORE_JOB_WAIT_STAMP: i64 = 1_813_767_683;

/// The stamp of the schema before builds recorded the most memory each cargo
/// run used.
const BEFORE_CARGO_RUN_MEMORY_STAMP: i64 = 781_646_396;

/// The stamp of the schema before builds recorded why each build compiled.
const BEFORE_COMPILE_REASONS_STAMP: i64 = 854_757_435;

/// The stamp of the schema before builds recorded what each `builds run` job
/// used.
pub(crate) const BEFORE_RUN_USAGE_STAMP: i64 = 969_434_588;

/// The stamp of today's schema (`db::STAMP`). A change to the schema changes
/// its stamp, and builds then fails to compile until the change gives it a
/// move from the schema before it, since every store carries that stamp: the
/// change adds the move, puts that stamp in `STAMPS` under a name that says
/// what the schema lacked, and sets this to the new schema's stamp, which the
/// compiler's error names.
const SCHEMA_STAMP: i64 = 316_641_380;

// The compiler refuses a schema whose stamp is not SCHEMA_STAMP. A const
// assert could not print the new stamp, so the check compares two array
// lengths, and the compiler's error names both: the array's expected size is
// SCHEMA_STAMP, and the size it found is the new schema's stamp.
const _: [(); SCHEMA_STAMP as usize] = [(); db::STAMP as usize];

/// Every stamp a store can carry that `move_store` moves.
const STAMPS: [i64; 17] = [
    BEFORE_RUN_USAGE_STAMP,
    BEFORE_COMPILE_REASONS_STAMP,
    BEFORE_CARGO_RUN_MEMORY_STAMP,
    BEFORE_JOB_WAIT_STAMP,
    BEFORE_JOB_RECORD_STAMP,
    BEFORE_PICTURE_RUN_STAMP,
    BEFORE_SHOT_WARNING_CALL_STAMP,
    BEFORE_JUDGE_VERDICT_STAMP,
    BEFORE_KEPT_OPEN_FINDING_STAMP,
    BEFORE_NO_STEP_PEAKS_STAMP,
    BEFORE_NO_STEP_CPU_STAMP,
    BEFORE_STEP_USAGE_STAMP,
    BEFORE_COORDINATOR_STAMP,
    BEFORE_OVER_CAP_STAMP,
    BEFORE_HOST_USAGE_STAMP,
    BEFORE_STEP_WORK_STAMP,
    BEFORE_CARGO_RUN_USAGE_STAMP,
];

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
/// each project's store; also a replay's copy of a store, which it reads in
/// today's schema (replay/copies.rs).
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
    // Every older store lacks the `builds run` jobs' use, and a store of the
    // schema before it lacks only that.
    if found != BEFORE_RUN_USAGE_STAMP {
        // Every older store lacks the units each build compiled, and a store of the
        // schema before them lacks only those.
        if found != BEFORE_COMPILE_REASONS_STAMP {
            // Every older store lacks the cargo runs' peak memory, and a store of the
            // schema before it lacks only that.
            if found != BEFORE_CARGO_RUN_MEMORY_STAMP {
                // Every older store lacks the jobs' waits, and a store of the schema
                // before them lacks only those.
                if found != BEFORE_JOB_WAIT_STAMP {
                    // Every older store lacks the jobs' records, and a store of the schema
                    // before them lacks only those.
                    if found != BEFORE_JOB_RECORD_STAMP {
                        // Every older store lacks the picture builds, and a store of the schema
                        // before them lacks only those.
                        if found != BEFORE_PICTURE_RUN_STAMP {
                            // Every older store lacks the calls on shot warnings, and a store of the
                            // schema before them lacks only those.
                            if found != BEFORE_SHOT_WARNING_CALL_STAMP
                                && found != BEFORE_JUDGE_VERDICT_STAMP
                            {
                                if found != BEFORE_CARGO_RUN_USAGE_STAMP {
                                    if found != BEFORE_STEP_WORK_STAMP {
                                        if found != BEFORE_HOST_USAGE_STAMP {
                                            if found != BEFORE_OVER_CAP_STAMP {
                                                if found != BEFORE_COORDINATOR_STAMP {
                                                    if found == BEFORE_KEPT_OPEN_FINDING_STAMP {
                                                        tx.execute_batch(
                                                            db::REVIEW_KEPT_OPEN_FINDING_PART,
                                                        )
                                                        .sql()?;
                                                    }
                                                    // Every store from before the step usage tables has the table
                                                    // of each step's peak memory and the column of each step's CPU
                                                    // time, which the step usage tables replace.
                                                    if found != BEFORE_STEP_USAGE_STAMP {
                                                        tx.execute_batch(
                                                            "DROP TABLE app_build_step_peaks;",
                                                        )
                                                        .sql()?;
                                                        tx.execute_batch(
                                                        "ALTER TABLE app_build_steps DROP COLUMN cpu_ms;",
                                                    )
                                                    .sql()?;
                                                    }
                                                    tx.execute_batch(db::APP_BUILD_STEP_USAGE_PART)
                                                        .sql()?;
                                                }
                                                tx.execute_batch(db::COORDINATOR_PART).sql()?;
                                            }
                                            tx.execute_batch(db::OVER_CAP_PART).sql()?;
                                        }
                                        tx.execute_batch(db::HOST_USAGE_PART).sql()?;
                                    }
                                    add_step_work(&tx)?;
                                }
                                tx.execute_batch(db::CARGO_RUN_USAGE_PART).sql()?;
                            }
                            if found != BEFORE_SHOT_WARNING_CALL_STAMP {
                                tx.execute_batch(db::JUDGE_VERDICT_PART).sql()?;
                            }
                            tx.execute_batch(db::SHOT_WARNING_CALL_PART).sql()?;
                        }
                        tx.execute_batch(db::APP_BUILD_PICTURE_RUN_PART).sql()?;
                    }
                    for part in db::JOB_RECORD_PARTS {
                        tx.execute_batch(part).sql()?;
                    }
                }
                if found == BEFORE_JOB_WAIT_STAMP {
                    mark_grants_without_waits(&tx)?;
                }
                for part in db::JOB_WAIT_PARTS {
                    tx.execute_batch(part).sql()?;
                }
            }
            tx.execute_batch(db::CARGO_RUN_MEMORY_PART).sql()?;
        }
        for part in db::COMPILE_REASON_PARTS {
            tx.execute_batch(part).sql()?;
        }
    }
    tx.execute_batch(db::RUN_USAGE_PART).sql()?;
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

/// Makes the tables of the jobs' grants again with the column that says
/// whether builds kept a grant's waits, which no grant before had: each row
/// keeps its figures and says no.
fn mark_grants_without_waits(tx: &rusqlite::Transaction) -> Result<()> {
    let tables = [
        (
            "builds_cargo_run_reservation",
            db::CARGO_RUN_RESERVATION_PART,
            "run_id, asked_ms, granted_ms, tools",
        ),
        (
            "app_build_step_reservation",
            db::APP_BUILD_STEP_RESERVATION_PART,
            "run_id, position, asked_ms, granted_ms, tools",
        ),
    ];
    for (table, part, columns) in tables {
        tx.execute_batch(&format!(
            "ALTER TABLE {table} RENAME TO {table}_before_waits;"
        ))
        .sql()?;
        tx.execute_batch(part).sql()?;
        tx.execute_batch(&format!(
            "INSERT INTO {table} ({columns}, waits_kept) SELECT {columns}, 0 FROM {table}_before_waits;
             DROP TABLE {table}_before_waits;"
        ))
        .sql()?;
    }
    Ok(())
}

/// Adds the table of what work each app build step did, and fills it for
/// each step of `.app-build` that builds recorded before: a step of the
/// `step` kind that is no lane's capture step did the work of its own name
/// (app_config.rs `parse_config`, which sets each such `Step::work`). A test
/// run or a shots run gets no row, since its record names neither its test
/// line's program nor whether it read its shots from the picture folder.
fn add_step_work(tx: &rusqlite::Transaction) -> Result<()> {
    tx.execute_batch(db::APP_BUILD_STEP_WORK_PART).sql()?;
    tx.execute_batch(
        "INSERT INTO app_build_step_work (run_id, position, work)
             SELECT run_id, position, 'step ' || name FROM app_build_steps
             WHERE kind = 'step' AND name NOT LIKE 'capture shots %';",
    )
    .sql()
}

#[cfg(test)]
#[path = "migrate_tests.rs"]
pub mod tests;
