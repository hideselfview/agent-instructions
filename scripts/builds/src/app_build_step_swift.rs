//! The Swift files that xcodebuild compiled in each step of an app build, for
//! each target (app_build_step_swift.sql).
//!
//! No app build runs now: the readers stay until the tables go, and only tests
//! write the rows, as the readers' fixtures.

#[cfg(test)]
use rusqlite::{Transaction, params};

#[cfg(test)]
use crate::app_timing::StepRecord;
#[cfg(test)]
use crate::db::Sql;
#[cfg(test)]
use crate::fail::Result;

/// The files one target compiled in a step.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(test)]
pub struct TargetFiles {
    pub target: String,
    /// In path order, each once.
    pub files: Vec<String>,
}

/// Writes the files each of <steps> compiled, as the steps of run <run_id>,
/// by their position.
#[cfg(test)]
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_swift_file (run_id, position, target, file) VALUES (?1, ?2, ?3, ?4)",
        )
        .sql()?;
    for (position, step) in steps.iter().enumerate() {
        for compiled in &step.swift {
            for file in &compiled.files {
                insert
                    .execute(params![run_id, position as i64, compiled.target, file])
                    .sql()?;
            }
        }
    }
    Ok(())
}

/// The files each target compiled in each step of run <run_id> that has
/// some, by the step's position.
#[cfg(test)]
pub fn read(
    db: &rusqlite::Connection,
    run_id: i64,
) -> Result<std::collections::HashMap<u32, Vec<TargetFiles>>> {
    let rows: Vec<(u32, String, String)> = db
        .prepare(
            "SELECT position, target, file FROM app_build_step_swift_file
             WHERE run_id = ?1 ORDER BY position, target, file",
        )
        .sql()?
        .query_map([run_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut found: std::collections::HashMap<u32, Vec<TargetFiles>> = Default::default();
    for (position, target, file) in rows {
        let targets = found.entry(position).or_default();
        match targets.last_mut() {
            Some(last) if last.target == target => last.files.push(file),
            _ => targets.push(TargetFiles {
                target,
                files: vec![file],
            }),
        }
    }
    Ok(found)
}
