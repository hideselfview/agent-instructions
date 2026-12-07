//! How long each step of an app build that booked its own cores waited for
//! each of its hosts for each reason (app_build_step_wait.sql,
//! reservations.rs `Waited`). app_build_step_reservation.rs writes it with
//! the step's grant and reads it back with the grant.

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::reservations::Waited;

/// Records that the step at <position> of run <run_id> waited <waits>.
pub fn record(tx: &Transaction, (run_id, position): (i64, i64), waits: &[Waited]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_wait (run_id, position, host, reason, ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .sql()?;
    for waited in waits {
        insert
            .execute(params![
                run_id,
                position,
                waited.host,
                waited.reason.word(),
                crate::db::stored(waited.ms)?
            ])
            .sql()?;
    }
    Ok(())
}

/// What each step of run <run_id> waited for, by its position, each by host
/// and then reason; a step that waited for nothing has no entry.
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, Vec<Waited>>> {
    let rows: Vec<(u32, (String, String, i64))> = db
        .prepare(
            "SELECT position, host, reason, ms FROM app_build_step_wait WHERE run_id = ?1 ORDER BY position, host, reason",
        )
        .sql()?
        .query_map([run_id], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut waits: HashMap<u32, Vec<Waited>> = HashMap::new();
    for (position, row) in rows {
        let waited = Waited::from_stored(row, &format!("step {position} of app build {run_id}"))?;
        waits.entry(position).or_default().push(waited);
    }
    Ok(waits)
}
