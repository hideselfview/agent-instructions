//! What the store records of each job that booked its own cores beyond its
//! run's tables (job_record.sql): when it asked for its reservation and got
//! it, the cores it got and its tools ran with (`Granted`), and the CPU time
//! of each interval of its run (step_meter.rs `CpuSample`). A replay of the
//! recorded jobs through builds' admission reads them (replay/record.rs): each
//! job's wait, how long it held its cores, and its peaks.
//!
//! cargo_run.rs writes a cargo run's rows, and app_timing.rs each step's, in
//! the transaction that writes the run, and both read them back with the
//! run.

use std::collections::HashMap;

use rusqlite::{Connection, Transaction, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::step_meter::CpuSample;

/// When a job asked for its reservation and got it, in milliseconds since
/// 1970, and the cores it got and the cores its tools ran with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Granted {
    pub asked_ms: i64,
    pub granted_ms: i64,
    pub cores: u32,
    pub tools: u32,
}

impl Granted {
    /// What <reservation> gave its job.
    pub fn of(reservation: &crate::reservations::Reservation) -> Granted {
        Granted {
            asked_ms: reservation.asked_ms,
            granted_ms: reservation.granted_ms,
            cores: reservation.cores,
            tools: reservation.tools,
        }
    }
}

/// Writes what cargo run <run> was granted, when it booked its own cores,
/// and the CPU time of each interval its meter measured (<cpu>).
pub fn record_cargo(
    tx: &Transaction,
    run: i64,
    granted: Option<&Granted>,
    cpu: &[CpuSample],
) -> Result<()> {
    if let Some(granted) = granted {
        tx.execute(
            "INSERT INTO builds_cargo_run_reservation (run_id, asked_ms, granted_ms, cores, tools) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                run,
                granted.asked_ms,
                granted.granted_ms,
                granted.cores,
                granted.tools
            ],
        )
        .sql()?;
    }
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

/// Writes what each step of <steps>, the steps of app build run <run> by
/// their position, was granted and the CPU time of each interval of its run.
pub fn record_steps(
    tx: &Transaction,
    run: i64,
    steps: &[crate::app_timing::StepRecord],
) -> Result<()> {
    let mut granted = tx
        .prepare(
            "INSERT INTO app_build_step_reservation (run_id, position, asked_ms, granted_ms, cores, tools) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .sql()?;
    let mut cpu = tx
        .prepare(
            "INSERT INTO app_build_step_cpu (run_id, position, at_ms, cpu_ms) VALUES (?1, ?2, ?3, ?4)",
        )
        .sql()?;
    for (position, step) in steps.iter().enumerate() {
        let position = position as i64;
        if let Some(got) = &step.granted {
            granted
                .execute(params![
                    run,
                    position,
                    got.asked_ms,
                    got.granted_ms,
                    got.cores,
                    got.tools
                ])
                .sql()?;
        }
        for sample in step
            .usage
            .iter()
            .flat_map(|usage| usage.cpu.iter().flatten())
        {
            cpu.execute(params![
                run,
                position,
                crate::db::stored(sample.at_ms)?,
                crate::db::stored(sample.cpu_ms)?
            ])
            .sql()?;
        }
    }
    Ok(())
}

/// The CPU time of each interval of cargo run <run>, in order.
pub fn cargo_cpu(db: &Connection, run: i64) -> Result<Vec<CpuSample>> {
    db.prepare("SELECT at_ms, cpu_ms FROM builds_cargo_run_cpu WHERE run_id = ?1 ORDER BY at_ms")
        .sql()?
        .query_map([run], sample_row)
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()
}

/// What each step of app build run <run> was granted, by its position.
pub fn steps_granted(db: &Connection, run: i64) -> Result<HashMap<u32, Granted>> {
    db.prepare(
        "SELECT position, asked_ms, granted_ms, cores, tools FROM app_build_step_reservation WHERE run_id = ?1",
    )
    .sql()?
    .query_map([run], |row| {
        Ok((
            row.get(0)?,
            Granted {
                asked_ms: row.get(1)?,
                granted_ms: row.get(2)?,
                cores: row.get(3)?,
                tools: row.get(4)?,
            },
        ))
    })
    .sql()?
    .collect::<std::result::Result<_, _>>()
    .sql()
}

/// The CPU time of each interval of each step of app build run <run>, in
/// order, by the step's position.
pub fn steps_cpu(db: &Connection, run: i64) -> Result<HashMap<u32, Vec<CpuSample>>> {
    let rows: Vec<(u32, CpuSample)> = db
        .prepare(
            "SELECT position, at_ms, cpu_ms FROM app_build_step_cpu WHERE run_id = ?1 ORDER BY position, at_ms",
        )
        .sql()?
        .query_map([run], |row| Ok((row.get(0)?, sample_at(row, 1)?)))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut found: HashMap<u32, Vec<CpuSample>> = HashMap::new();
    for (position, sample) in rows {
        found.entry(position).or_default().push(sample);
    }
    Ok(found)
}

/// The interval of a row that selects its end and its CPU time first.
fn sample_row(row: &rusqlite::Row) -> rusqlite::Result<CpuSample> {
    sample_at(row, 0)
}

/// The interval of a row whose end and CPU time are its columns <at> and
/// the one after it.
fn sample_at(row: &rusqlite::Row, at: usize) -> rusqlite::Result<CpuSample> {
    Ok(CpuSample {
        at_ms: row.get::<_, i64>(at)? as u64,
        cpu_ms: row.get::<_, i64>(at + 1)? as u64,
    })
}

#[cfg(test)]
#[path = "job_record_tests.rs"]
mod tests;
