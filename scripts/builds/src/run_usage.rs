//! What each `builds run` job used (run_usage.sql), recorded when the job's
//! command exits with status 0 (adhoc_run.rs) and read by the next job of
//! the same name to book by (bookings.rs `run_use`).

use std::path::Path;

use rusqlite::params;

use crate::cargo_run_usage::Used;
use crate::db::Sql;
use crate::fail::Result;

/// Writes that the job named <name>, which began at <started_at>, used <used>,
/// to the database at <path>.
pub fn record(path: &Path, name: &str, started_at: i64, used: &Used) -> Result<()> {
    let conn = crate::db::open(path, crate::db::Make::Allowed)?;
    conn.execute(
        "INSERT INTO builds_run_usage (name, started_at, cpu_ms, wall_ms, peak_bytes)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            name,
            started_at,
            crate::db::stored(used.cpu_ms)?,
            crate::db::stored(used.wall_ms)?,
            crate::db::stored(used.peak_bytes)?
        ],
    )
    .sql()?;
    Ok(())
}

#[cfg(test)]
#[path = "run_usage_tests.rs"]
mod tests;
