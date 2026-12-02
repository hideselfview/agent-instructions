//! The most memory each app build step's processes had at once
//! (app_build_step_peaks.sql), measured on the host that ran the step
//! (step_measure.rs). app_timing.rs calls `record` in the transaction that
//! writes the run and `read` when it reads one.

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, params};

use crate::app_timing::StepRecord;
use crate::db::Sql;
use crate::fail::Result;

/// Writes the peak of each of <steps> that has one, as the steps of run
/// <run_id>.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_peaks (run_id, position, peak_kib) VALUES (?1, ?2, ?3)",
        )
        .sql()?;
    for (position, peak_kib) in steps
        .iter()
        .enumerate()
        .filter_map(|(position, step)| Some((position, step.peak_kib?)))
    {
        insert
            .execute(params![run_id, position as i64, peak_kib as i64])
            .sql()?;
    }
    Ok(())
}

/// The peak of each step of run <run_id> that has one, by its position.
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, u64>> {
    let mut select = db
        .prepare("SELECT position, peak_kib FROM app_build_step_peaks WHERE run_id = ?1")
        .sql()?;
    let rows = select
        .query_map([run_id], |row| {
            Ok((row.get::<_, u32>(0)?, row.get::<_, i64>(1)? as u64))
        })
        .sql()?;
    rows.map(|row| row.sql()).collect()
}
