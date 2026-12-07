//! The CPU time of each interval of each measured `builds cargo` run
//! (cargo_run_cpu.sql). cargo_run_usage.rs writes it with the run's usage, and
//! a replay reads it (replay/record.rs).

use rusqlite::{Connection, Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::step_meter::CpuSample;

/// Records that run <run> used <cpu> in its intervals.
pub fn record(tx: &Transaction, run: i64, cpu: &[CpuSample]) -> Result<()> {
    let mut insert = tx
        .prepare("INSERT INTO builds_cargo_run_cpu (run_id, at_ms, cpu_ms) VALUES (?1, ?2, ?3)")
        .sql()?;
    for sample in cpu {
        insert
            .execute(params![
                run,
                crate::db::stored(sample.at_ms)?,
                crate::db::stored(sample.cpu_ms)?
            ])
            .sql()?;
    }
    Ok(())
}

/// The CPU time of each interval of run <run>, in order; empty for a run
/// recorded before builds kept them.
pub fn read(db: &Connection, run: i64) -> Result<Vec<CpuSample>> {
    db.prepare("SELECT at_ms, cpu_ms FROM builds_cargo_run_cpu WHERE run_id = ?1 ORDER BY at_ms")
        .sql()?
        .query_map([run], |row| CpuSample::from_row(row, 0))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()
}
