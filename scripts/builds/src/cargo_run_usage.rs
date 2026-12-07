//! What a `builds cargo` run that booked its own cores used
//! (cargo_run_usage.sql): the CPU time of every process cargo started, over
//! the whole run and in each interval of it (cargo_run_cpu.sql), the most
//! memory those processes had at once (cargo_run_memory.sql), and how long
//! cargo ran, measured on the host that ran it with the meter that
//! measures an app build's steps (step_meter.rs).
//!
//! A run on this Mac measures itself while cargo runs (`Metered`). A run on
//! another host starts `builds cargo` there with `MEASURE_VARIABLE`, and that
//! `builds` measures cargo and prints the figures as a line (`Used::line`),
//! which the `builds` here reads in cargo's output (cargo_run_outcome.rs
//! `Watch`) and does not print. A run inside a step's or a job's booking
//! measures nothing: the step's own meter counts its cargo.

use std::time::Instant;

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use crate::db::Sql;
use crate::fail::Result;
use crate::step_meter::CpuSample;

/// The variable that tells the `builds cargo` that a host runs for a run
/// here to measure cargo; its value is `1`.
pub const MEASURE_VARIABLE: &str = "BUILDS_CARGO_MEASURE";

/// The words that start the line of a run's figures.
pub const MARKER: &str = "builds cargo usage: ";

/// What cargo used on its host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub cpu_ms: u64,
    pub wall_ms: u64,
    /// The CPU time of each interval of the run, in order
    /// (cargo_run_cpu.sql); None for a run builds recorded before it kept
    /// them.
    pub cpu: Option<Vec<CpuSample>>,
    /// The most physical memory (footprint) the run's processes had at
    /// once.
    pub peak_bytes: u64,
}

impl Used {
    /// The line a host prints.
    pub fn line(&self) -> String {
        let json = serde_json::to_string(self).expect("the figures serialize");
        format!("{MARKER}{json}")
    }

    /// The figures <line> carries, None for a line without `MARKER`, and an
    /// error for one whose figures do not read.
    pub fn in_line(line: &str) -> Option<std::result::Result<Used, String>> {
        let json = line.strip_prefix(MARKER)?;
        Some(
            serde_json::from_str(json)
                .map_err(|error| format!("the run's figures do not read ({error}): {line}")),
        )
    }
}

/// What a run used, with what pools it with other runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunUsage {
    pub repo: String,
    /// The kind of the run's `cores` line: `cargo test`.
    pub kind: String,
    pub used: Used,
}

/// A meter on this host's processes, started before cargo.
pub struct Metered {
    running: crate::step_meter::Running,
    began: Instant,
}

impl Metered {
    /// Starts measuring the processes <watch> names.
    pub fn start(watch: crate::step_meter::Watch) -> Result<Metered> {
        Ok(Metered {
            running: crate::step_meter::start(watch)?,
            began: Instant::now(),
        })
    }

    /// Looks once more, once cargo has exited and been waited for, and gives
    /// what it used.
    pub fn finish(self) -> Result<Used> {
        let wall_ms = self.began.elapsed().as_millis() as u64;
        let measured = self.running.finish()?;
        Ok(Used {
            cpu_ms: measured.cpu_ms,
            wall_ms,
            cpu: Some(measured.cpu),
            peak_bytes: measured.peak_bytes,
        })
    }
}

/// Records that run <run> used <usage>, with the CPU time of each interval
/// of its run (cargo_run_cpu.rs) and its peak memory.
pub fn record(tx: &Transaction, run: i64, usage: &RunUsage) -> Result<()> {
    tx.execute(
        "INSERT INTO builds_cargo_run_usage (run_id, repo, kind, cpu_ms, wall_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            run,
            usage.repo,
            usage.kind,
            crate::db::stored(usage.used.cpu_ms)?,
            crate::db::stored(usage.used.wall_ms)?
        ],
    )
    .sql()?;
    if let Some(cpu) = &usage.used.cpu {
        crate::cargo_run_cpu::record(tx, run, cpu)?;
    }
    tx.execute(
        "INSERT INTO builds_cargo_run_memory (run_id, peak_bytes) VALUES (?1, ?2)",
        params![run, crate::db::stored(usage.used.peak_bytes)?],
    )
    .sql()?;
    Ok(())
}

#[cfg(test)]
#[path = "cargo_run_usage_tests.rs"]
mod tests;
