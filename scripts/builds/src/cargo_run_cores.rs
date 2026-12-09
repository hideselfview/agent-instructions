//! What a `builds cargo` run that reserved its own place used, beside the
//! tokens it held (cargo_run_cores.sql): the CPU time of every process cargo
//! started and how long cargo ran, measured on the host that ran it with the
//! meter of an app build's steps (step_meter.rs), and the token time its job
//! held meanwhile, which the host's token pool says
//! (`token_pool_serve::held`).
//!
//! A run on this Mac measures itself while cargo runs (`Metered`). A run on
//! another host starts `builds cargo` there with `MEASURE_VARIABLE`, and that
//! `builds` measures cargo and prints the figures as a line (`Used::line`),
//! which the `builds` here reads in cargo's output (cargo_run_outcome.rs
//! `Watch`) and does not print. A run inside a step's or a job's reservation
//! measures nothing: the step's own meter counts its cargo.

use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use crate::db::Sql;
use crate::fail;
use crate::fail::Result;

/// The variable that tells the `builds cargo` that a host runs for a run
/// here to measure cargo; its value is `1`.
pub const MEASURE_VARIABLE: &str = "BUILDS_CARGO_MEASURE";

/// The words that start the line of a run's figures.
pub const MARKER: &str = "builds cargo usage: ";

/// What cargo used on its host, and the tokens its job held meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub cpu_ms: u64,
    pub wall_ms: u64,
    /// The token-milliseconds the run's job held while cargo ran.
    pub held_ms: u64,
}

impl Used {
    /// The line a host prints.
    pub fn line(&self) -> String {
        crate::text::marked_line(MARKER, self)
    }

    /// The figures <line> carries, None for a line without `MARKER`, and an
    /// error for one whose figures do not read.
    pub fn in_line(line: &str) -> Option<std::result::Result<Used, String>> {
        let json = line.strip_prefix(MARKER)?;
        Some(crate::text::read_marked(json, line, "the run's figures"))
    }
}

/// The token time the job whose FIFO is <fifo> held so far, as the pool
/// beside the FIFO says; fails when no pool says.
fn held_now(fifo: &Path) -> Result<crate::token_pool_serve::HeldSoFar> {
    let Some(socket) = crate::token_pool::socket_of_fifo(fifo) else {
        fail!("{} is in no pool's jobs folder", fifo.display());
    };
    match crate::token_pool_serve::held(&socket, fifo)? {
        Some(ms) => Ok(ms),
        None => fail!("no token pool listens on {}", socket.display()),
    }
}

/// A meter of cargo on this host's processes, started before cargo, with
/// what the run's job had held when it started.
pub struct Metered {
    running: crate::step_meter::Running,
    began: Instant,
    fifo: PathBuf,
    held_before: crate::token_pool_serve::HeldSoFar,
}

impl Metered {
    /// Starts measuring the processes <watch> names, whose job takes its
    /// tokens from <fifo>. Fails when the job's pool does not say what the
    /// job held, as while the pool starts again.
    pub fn start(watch: crate::step_meter::Watch, fifo: &Path) -> Result<Metered> {
        let held_before = held_now(fifo)?;
        Ok(Metered {
            running: crate::step_meter::start(watch, None)?,
            began: Instant::now(),
            fifo: fifo.to_path_buf(),
            held_before,
        })
    }

    /// Looks once more, once cargo has exited and been waited for, and gives
    /// what it used and the tokens its job held meanwhile. Fails when the
    /// job's pool does not say what the job held, or when another pool says
    /// it: a pool that started again while cargo ran counts the job's tokens
    /// only from the job's join to it.
    pub fn finish(self) -> Result<Used> {
        let wall_ms = self.began.elapsed().as_millis() as u64;
        let measured = self.running.finish()?;
        let held = held_now(&self.fifo)?;
        if held.pool != self.held_before.pool {
            fail!(
                "the token pool started again while cargo ran (process {}, then {}), so no pool counted all the tokens the run held",
                self.held_before.pool,
                held.pool
            );
        }
        Ok(Used {
            cpu_ms: measured.cpu_ms,
            wall_ms,
            held_ms: held.ms.saturating_sub(self.held_before.ms),
        })
    }
}

/// Records that run <run> used <used>.
pub fn record(tx: &Transaction, run: i64, used: &Used) -> Result<()> {
    tx.execute(
        "INSERT INTO builds_cargo_run_cores (run_id, cpu_ms, wall_ms, held_ms) VALUES (?1, ?2, ?3, ?4)",
        params![
            run,
            crate::db::stored(used.cpu_ms)?,
            crate::db::stored(used.wall_ms)?,
            crate::db::stored(used.held_ms)?
        ],
    )
    .sql()?;
    Ok(())
}

#[cfg(test)]
#[path = "cargo_run_cores_tests.rs"]
mod tests;
