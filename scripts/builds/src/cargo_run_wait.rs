//! How long each `builds cargo` run that booked its own cores waited for each
//! of its hosts for each reason (cargo_run_wait.sql, reservations.rs
//! `Waited`). cargo_run_reservation.rs writes it with the run's grant, and a
//! replay reads it (replay/record.rs).

use rusqlite::{Connection, Transaction};

use crate::fail::Result;
use crate::reservations::Waited;

const TABLE: &str = "builds_cargo_run_wait";

/// Records that run <run> waited <waits>.
pub fn record(tx: &Transaction, run: i64, waits: &[Waited]) -> Result<()> {
    crate::wait_rows::insert(tx, TABLE, &[("run_id", run)], waits)
}

/// What run <run> waited for, by host and then reason.
pub fn read(db: &Connection, run: i64) -> Result<Vec<Waited>> {
    let rows = crate::wait_rows::select(db, TABLE, ("run_id", run), "run_id", &|run| {
        format!("cargo run {run}")
    })?;
    Ok(rows.into_iter().map(|(_, waited)| waited).collect())
}
