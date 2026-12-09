//! The rows of what jobs waited for, each a host, a reason and its
//! milliseconds under a job's key (reservations.rs `Waited`), which
//! cargo_run_wait.rs and app_build_step_wait.rs keep for their jobs in their
//! own tables.

#[cfg(test)]
use rusqlite::Connection;
use rusqlite::Transaction;

use crate::db::Sql;
use crate::fail::Result;
use crate::reservations::Waited;

/// Writes <waits> to <table>, each row under the key columns and values of
/// <key>.
pub fn insert(tx: &Transaction, table: &str, key: &[(&str, i64)], waits: &[Waited]) -> Result<()> {
    let names: Vec<&str> = key.iter().map(|(name, _)| *name).collect();
    let marks: Vec<String> = (1..=key.len() + 3).map(|at| format!("?{at}")).collect();
    let mut insert = tx
        .prepare(&format!(
            "INSERT INTO {table} ({}, host, reason, ms) VALUES ({})",
            names.join(", "),
            marks.join(", ")
        ))
        .sql()?;
    for waited in waits {
        let mut values: Vec<rusqlite::types::Value> =
            key.iter().map(|(_, value)| (*value).into()).collect();
        values.push(waited.host.clone().into());
        values.push(waited.reason.word().to_string().into());
        values.push(crate::db::stored(waited.ms)?.into());
        insert.execute(rusqlite::params_from_iter(values)).sql()?;
    }
    Ok(())
}

/// The waits in the rows of <table> whose <run> column holds <id>, each with
/// its <part> column's value, by that value, host and reason; <what> names
/// the job of a row in a refusal of a reason builds does not know.
#[cfg(test)]
pub fn select(
    db: &Connection,
    table: &str,
    (run, id): (&str, i64),
    part: &str,
    what: &dyn Fn(i64) -> String,
) -> Result<Vec<(i64, Waited)>> {
    let rows: Vec<(i64, (String, String, i64))> = db
        .prepare(&format!(
            "SELECT {part}, host, reason, ms FROM {table} WHERE {run} = ?1 ORDER BY {part}, host, reason"
        ))
        .sql()?
        .query_map([id], |row| {
            Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    rows.into_iter()
        .map(|(at, row)| Ok((at, Waited::from_stored(row, &what(at))?)))
        .collect()
}
