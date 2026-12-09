//! The token time of each measured step's job (app_build_step_tokens.sql).
//! app_build_step_usage.rs writes it with the step's usage and reads it back
//! with it.

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::step_tokens::TokenTime;

/// Records that the job of the step at <position> of run <run_id> held
/// <tokens>.
pub fn record(tx: &Transaction, (run_id, position): (i64, i64), tokens: &TokenTime) -> Result<()> {
    tx.execute(
        "INSERT INTO app_build_step_tokens (run_id, position, held_ms, taken_ms) VALUES (?1, ?2, ?3, ?4)",
        params![
            run_id,
            position,
            crate::db::stored(tokens.held_ms)?,
            crate::db::stored(tokens.taken_ms)?
        ],
    )
    .sql()?;
    Ok(())
}

/// The token time of the job of each step of run <run_id> that has one, by
/// the step's position.
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, TokenTime>> {
    let rows: Vec<(u32, i64, i64)> = db
        .prepare("SELECT position, held_ms, taken_ms FROM app_build_step_tokens WHERE run_id = ?1")
        .sql()?
        .query_map([run_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let figure = |value: i64| match u64::try_from(value) {
        Ok(read) => Ok(read),
        Err(_) => crate::fail!("a step's stored token time is {value}"),
    };
    rows.into_iter()
        .map(|(position, held, taken)| {
            Ok((
                position,
                TokenTime {
                    held_ms: figure(held)?,
                    taken_ms: figure(taken)?,
                },
            ))
        })
        .collect()
}
