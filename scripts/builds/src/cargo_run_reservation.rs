//! What the reservation of a `builds cargo` run that booked its own cores gave
//! it (cargo_run_reservation.sql, reservations.rs `Given`), with what the
//! run waited for (cargo_run_wait.rs). cargo_run.rs writes it in the
//! transaction that writes the run, and a replay reads it
//! (replay/record.rs).

use rusqlite::{Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::reservations::Given;

/// Records that run <run> was given <given>, with its waits.
pub fn record(tx: &Transaction, run: i64, given: &Given) -> Result<()> {
    let grant = &given.grant;
    tx.execute(
        "INSERT INTO builds_cargo_run_reservation (run_id, asked_ms, granted_ms, tools, waits_kept) VALUES (?1, ?2, ?3, ?4, 1)",
        params![run, grant.asked_ms, grant.granted_ms, grant.tools],
    )
    .sql()?;
    crate::cargo_run_wait::record(tx, run, &given.waits)
}

#[cfg(test)]
#[path = "cargo_run_reservation_tests.rs"]
mod tests;
