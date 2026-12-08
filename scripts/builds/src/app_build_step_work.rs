//! What work each app build step did (app_build_step_work.sql), by which
//! bookings.rs pools the step's runs with those of every step that did the
//! same work. app_timing.rs calls `record` in the transaction that writes the
//! run.

#[cfg(test)]
use std::collections::HashMap;

#[cfg(test)]
use rusqlite::Connection;
use rusqlite::{Transaction, params};

use crate::app_timing::StepRecord;
use crate::db::Sql;
use crate::fail::Result;

/// Writes the work of each of <steps>, as the steps of run <run_id>, by
/// their position.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare("INSERT INTO app_build_step_work (run_id, position, work) VALUES (?1, ?2, ?3)")
        .sql()?;
    for (position, step) in steps.iter().enumerate() {
        insert
            .execute(params![run_id, position as i64, step.work])
            .sql()?;
    }
    Ok(())
}

/// The work of each step of run <run_id> that has its work recorded, by the
/// step's position.
#[cfg(test)]
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, String>> {
    db.prepare("SELECT position, work FROM app_build_step_work WHERE run_id = ?1")
        .sql()?
        .query_map([run_id], |row| Ok((row.get::<_, u32>(0)?, row.get(1)?)))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()
}
