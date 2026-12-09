//! How long each step of an app build that reserved its own place waited for
//! each of its hosts for each reason (app_build_step_wait.sql,
//! reservations.rs `Waited`). app_build_step_reservation.rs writes it with
//! the step's grant and reads it back with the grant.

#[cfg(test)]
use std::collections::HashMap;

#[cfg(test)]
use rusqlite::Connection;
use rusqlite::Transaction;

use crate::fail::Result;
use crate::reservations::Waited;

const TABLE: &str = "app_build_step_wait";

/// Records that the step at <position> of run <run_id> waited <waits>.
pub fn record(tx: &Transaction, (run_id, position): (i64, i64), waits: &[Waited]) -> Result<()> {
    crate::wait_rows::insert(
        tx,
        TABLE,
        &[("run_id", run_id), ("position", position)],
        waits,
    )
}

/// What each step of run <run_id> waited for, by its position, each by host
/// and then reason; a step that waited for nothing has no entry.
#[cfg(test)]
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, Vec<Waited>>> {
    let rows = crate::wait_rows::select(db, TABLE, ("run_id", run_id), "position", &|position| {
        format!("step {position} of app build {run_id}")
    })?;
    let mut waits: HashMap<u32, Vec<Waited>> = HashMap::new();
    for (position, waited) in rows {
        waits.entry(position as u32).or_default().push(waited);
    }
    Ok(waits)
}
