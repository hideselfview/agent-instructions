//! How long each `builds cargo` run that booked its own cores waited for each
//! of its hosts for each reason (cargo_run_wait.sql, reservations.rs
//! `Waited`). cargo_run_reservation.rs writes it with the run's grant, and a
//! replay reads it (replay/record.rs).

use rusqlite::{Connection, Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::reservations::Waited;

/// Records that run <run> waited <waits>.
pub fn record(tx: &Transaction, run: i64, waits: &[Waited]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO builds_cargo_run_wait (run_id, host, reason, ms) VALUES (?1, ?2, ?3, ?4)",
        )
        .sql()?;
    for waited in waits {
        insert
            .execute(params![
                run,
                waited.host,
                waited.reason.word(),
                crate::db::stored(waited.ms)?
            ])
            .sql()?;
    }
    Ok(())
}

/// What run <run> waited for, by host and then reason.
pub fn read(db: &Connection, run: i64) -> Result<Vec<Waited>> {
    let rows: Vec<(String, String, i64)> = db
        .prepare(
            "SELECT host, reason, ms FROM builds_cargo_run_wait WHERE run_id = ?1 ORDER BY host, reason",
        )
        .sql()?
        .query_map([run], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    rows.into_iter()
        .map(|row| Waited::from_stored(row, &format!("cargo run {run}")))
        .collect()
}
