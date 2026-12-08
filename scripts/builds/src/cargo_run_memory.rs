//! The most memory the processes of each measured `builds cargo` run had at
//! once (cargo_run_memory.sql). cargo_run_usage.rs writes it with the run's
//! usage.

use rusqlite::{Transaction, params};

use crate::db::Sql;
use crate::fail::Result;

/// Records that the processes of run <run> had <peak_bytes> at once.
pub fn record(tx: &Transaction, run: i64, peak_bytes: u64) -> Result<()> {
    tx.execute(
        "INSERT INTO builds_cargo_run_memory (run_id, peak_bytes) VALUES (?1, ?2)",
        params![run, crate::db::stored(peak_bytes)?],
    )
    .sql()?;
    Ok(())
}
