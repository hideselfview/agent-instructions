//! What the reservation of each step of an app build gave it
//! (app_build_step_reservation.sql, reservations.rs `Granted`), with what the
//! step waited for (app_build_step_wait.rs). app_timing.rs
//! writes it in the transaction that writes the run and reads it back with
//! the run, and a replay reads it (replay/record.rs).

#[cfg(test)]
use std::collections::HashMap;

#[cfg(test)]
use rusqlite::Connection;
use rusqlite::{Transaction, params};

use crate::app_timing::StepRecord;
use crate::db::Sql;
use crate::fail::Result;
#[cfg(test)]
use crate::reservations::{GrantRow, Granted};

/// Writes what each step of <steps>, the steps of run <run_id> by their
/// position, was granted.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_reservation (run_id, position, asked_ms, granted_ms, tools, waits_kept) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .sql()?;
    for (position, step) in steps.iter().enumerate() {
        if let Some(granted) = &step.granted {
            insert
                .execute(params![
                    run_id,
                    position as i64,
                    granted.grant.asked_ms,
                    granted.grant.granted_ms,
                    granted.grant.tools,
                    granted.waits.is_some()
                ])
                .sql()?;
            if let Some(waits) = &granted.waits {
                crate::app_build_step_wait::record(tx, (run_id, position as i64), waits)?;
            }
        }
    }
    Ok(())
}

/// What each step of run <run_id> was granted, by its position.
#[cfg(test)]
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, Granted>> {
    let mut waits = crate::app_build_step_wait::read(db, run_id)?;
    db.prepare(
            "SELECT position, asked_ms, granted_ms, tools, waits_kept FROM app_build_step_reservation WHERE run_id = ?1",
        )
    .sql()?
    .query_map([run_id], |row| {
        let position: u32 = row.get(0)?;
        // A step whose waits builds kept and that has no rows waited for
        // nothing.
        let waited = waits.remove(&position).unwrap_or_default();
        Ok((position, GrantRow::from_row(row, 1)?.with_waits(waited)))
    })
    .sql()?
    .collect::<std::result::Result<_, _>>()
    .sql()
}
