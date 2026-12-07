//! What the reservation of each step of an app build gave it
//! (app_build_step_reservation.sql, reservations.rs `Granted`), with what the
//! step waited for (app_build_step_wait.rs). app_timing.rs
//! writes it in the transaction that writes the run and reads it back with
//! the run, and a replay reads it (replay/record.rs).

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, params};

use crate::app_timing::StepRecord;
use crate::db::Sql;
use crate::fail::Result;
use crate::reservations::Granted;

/// Writes what each step of <steps>, the steps of run <run_id> by their
/// position, was granted.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_reservation (run_id, position, asked_ms, granted_ms, tools) VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .sql()?;
    for (position, step) in steps.iter().enumerate() {
        if let Some(granted) = &step.granted {
            insert
                .execute(params![
                    run_id,
                    position as i64,
                    granted.asked_ms,
                    granted.granted_ms,
                    granted.tools
                ])
                .sql()?;
            crate::app_build_step_wait::record(tx, (run_id, position as i64), &granted.waits)?;
        }
    }
    Ok(())
}

/// What each step of run <run_id> was granted, by its position.
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, Granted>> {
    let mut waits = crate::app_build_step_wait::read(db, run_id)?;
    db.prepare(
            "SELECT position, asked_ms, granted_ms, tools FROM app_build_step_reservation WHERE run_id = ?1",
        )
    .sql()?
    .query_map([run_id], |row| {
        let position: u32 = row.get(0)?;
        let waited = waits.remove(&position).unwrap_or_default();
        Ok((position, Granted::from_row(row, 1, waited)?))
    })
    .sql()?
    .collect::<std::result::Result<_, _>>()
    .sql()
}
