//! The CPU of a Mac worker's own process, which `builds worker-action` records
//! when it ends an action (worker_action_macos.rs). The worker is the
//! NativeLink process that started the action. At most every `EVERY` seconds
//! for each worker, the end of an action appends a line to NL_LOGS/worker-cpu.log:
//!
//!   at=EPOCH worker=NAME pid=PID started=EPOCH cpu_s=SECONDS
//!
//! `cpu_s` is the CPU the worker process has used since it started at
//! `started`, so a restart begins a new count, and the CPU of the actions the
//! worker runs is not in it. action-summary.py counts the actions of each
//! stretch from actions.log, and prints the worker's own CPU per action and per
//! hour.

use std::path::Path;

use crate::fail;
use crate::fail::{Context, Result};
use crate::procs::{Process, Processes};

/// The log, beside actions.log.
pub const LOG: &str = "worker-cpu.log";

/// The fewest seconds between two lines of one worker.
const EVERY: i64 = 60;

/// How much of the log's end `due` reads: far more than the lines of the
/// workers of one Mac for `EVERY` seconds.
const TAIL: u64 = 64 * 1024;

/// The name the kernel gives the NativeLink worker's process.
const WORKER_PROGRAM: &str = "nativelink";

/// One reading of a worker's process.
#[derive(Debug, PartialEq)]
pub struct Reading {
    pub at: i64,
    pub worker: String,
    pub pid: i32,
    pub started: i64,
    pub cpu: f64,
}

impl Reading {
    fn line(&self) -> String {
        format!(
            "at={} worker={} pid={} started={} cpu_s={:.3}",
            self.at, self.worker, self.pid, self.started, self.cpu
        )
    }
}

/// The worker process that started <me>: its nearest ancestor that is
/// NativeLink.
fn worker_process(processes: &Processes, me: i32) -> Result<&Process> {
    match processes
        .ancestry(me)
        .into_iter()
        .skip(1)
        .find(|process| process.name == WORKER_PROGRAM)
    {
        Some(process) => Ok(process),
        None => fail!("none of the processes that started pid {me} is {WORKER_PROGRAM}"),
    }
}

/// The `at` of the newest line of <worker> in <log>; None when it has none.
/// A line of <worker> with no readable `at` is an error.
fn last_at(log: &str, worker: &str) -> Result<Option<i64>> {
    let named = format!(" worker={worker} ");
    let Some(line) = log.lines().rev().find(|line| line.contains(&named)) else {
        return Ok(None);
    };
    let at = line.split(' ').find_map(|word| word.strip_prefix("at="));
    match at.map(str::parse) {
        Some(Ok(at)) => Ok(Some(at)),
        _ => fail!("the last line of {worker} in {LOG} has no readable at=: {line}"),
    }
}

/// Whether <worker>'s last line in <logs> is at least `EVERY` seconds before
/// <now>, or it has none.
fn due(logs: &Path, worker: &str, now: i64) -> Result<bool> {
    let file = logs.join(LOG);
    match crate::text::file_end(&file, TAIL) {
        Ok((tail, _)) => Ok(last_at(&tail, worker)?.is_none_or(|at| now - at >= EVERY)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error).context(|| format!("reading {}", file.display())),
    }
}

/// Reads <worker>'s process, the one that started <me>, with <cpu> reading a
/// process's CPU time.
fn reading(
    processes: &Processes,
    me: i32,
    worker: &str,
    now: i64,
    cpu: impl Fn(i32) -> Option<f64>,
) -> Result<Reading> {
    let process = worker_process(processes, me)?;
    match cpu(process.pid) {
        Some(cpu) => Ok(Reading {
            at: now,
            worker: worker.to_string(),
            pid: process.pid,
            started: process.started,
            cpu,
        }),
        None => fail!(
            "could not read the CPU of {WORKER_PROGRAM} pid {}",
            process.pid
        ),
    }
}

/// Appends a line for <worker> to the log in <logs> when its last is at least
/// `EVERY` seconds old. Two actions that end together may each append one.
pub fn record(logs: &Path, worker: &str, me: i32, now: i64) -> Result<()> {
    if !due(logs, worker, now)? {
        return Ok(());
    }
    let reading = reading(&Processes::read()?, me, worker, now, crate::procs::cpu)?;
    crate::worker_action::log(logs, LOG, &reading.line())
}

#[cfg(test)]
#[path = "worker_cpu_tests.rs"]
mod tests;
