//! What the reservation of a `builds cargo` run that booked its own cores gave
//! it (cargo_run_reservation.sql, reservations.rs `Granted`), with what the
//! run waited for (cargo_run_wait.rs). cargo_run.rs writes it in the
//! transaction that writes the run, and a replay reads it
//! (replay/record.rs).

use rusqlite::{Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::reservations::Granted;

/// Records that run <run> got <granted>.
pub fn record(tx: &Transaction, run: i64, granted: &Granted) -> Result<()> {
    tx.execute(
        "INSERT INTO builds_cargo_run_reservation (run_id, asked_ms, granted_ms, tools, waits_kept) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            run,
            granted.asked_ms,
            granted.granted_ms,
            granted.tools,
            granted.waits.is_some()
        ],
    )
    .sql()?;
    match &granted.waits {
        Some(waits) => crate::cargo_run_wait::record(tx, run, waits),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "cargo_run_reservation_tests.rs"]
mod tests;
