//! The CPU time of each interval of each measured step of an app build
//! (app_build_step_cpu.sql). app_build_step_usage.rs writes it with the step's
//! usage and reads it back with it, and a replay reads it (replay/record.rs).

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::step_meter::CpuSample;

/// Records that the step at <position> of run <run_id> used <cpu> in its
/// intervals.
pub fn record(tx: &Transaction, (run_id, position): (i64, i64), cpu: &[CpuSample]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_cpu (run_id, position, at_ms, cpu_ms) VALUES (?1, ?2, ?3, ?4)",
        )
        .sql()?;
    for sample in cpu {
        insert
            .execute(params![
                run_id,
                position,
                crate::db::stored(sample.at_ms)?,
                crate::db::stored(sample.cpu_ms)?
            ])
            .sql()?;
    }
    Ok(())
}

/// The CPU time of each interval of each step of run <run_id>, in order, by
/// the step's position.
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, Vec<CpuSample>>> {
    let rows: Vec<(u32, CpuSample)> = db
        .prepare(
            "SELECT position, at_ms, cpu_ms FROM app_build_step_cpu WHERE run_id = ?1 ORDER BY position, at_ms",
        )
        .sql()?
        .query_map([run_id], |row| Ok((row.get(0)?, CpuSample::from_row(row, 1)?)))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut found: HashMap<u32, Vec<CpuSample>> = HashMap::new();
    for (position, sample) in rows {
        found.entry(position).or_default().push(sample);
    }
    Ok(found)
}
