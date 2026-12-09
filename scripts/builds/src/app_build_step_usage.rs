//! What each step of an app build used (app_build_step_usage.sql): the host
//! it ran on, the CPU time over the whole step and in each interval of it
//! (app_build_step_cpu.sql) and the most memory of every process it started,
//! the memory of the simulator device and of the Gradle daemons it used,
//! when it began and at most while it ran, and the token time its job held
//! (app_build_step_tokens.sql). The `builds programs hold` that
//! runs the step measures it on the step's host and prints the figures as the
//! step's last line (step_meter.rs).
//!
//! app_build.rs reads each line of a step's output as it passes through
//! (`UsageRead`), builds the step's `StepUsage`, and prints its figures after
//! the step; app_timing.rs calls `record` in the transaction that writes the
//! run, and `builds item times` shows the figures beside each step
//! (card_profile.rs).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, Transaction, params};

use crate::app_timing::StepRecord;
use crate::db::Sql;
use crate::fail;
use crate::fail::Result;
use crate::group_run::EachLine;
use crate::hook_stats::seconds;
use crate::step_meter::{CpuSample, Measured, WarmMemory};
use crate::step_tokens::TokenTime;
use crate::text::human_bytes;

/// The simulator device a step ran in, by its name, with its memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceUse {
    pub device: String,
    pub memory: WarmMemory,
}

/// What one step used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepUsage {
    /// The host the step ran on (`local` for this Mac).
    pub host: String,
    pub cpu_ms: u64,
    /// The CPU time of each interval of the step's run, in order
    /// (app_build_step_cpu.sql); None for a step builds recorded before it
    /// kept them.
    pub cpu: Option<Vec<CpuSample>>,
    /// The most memory the step's processes, its device and daemons
    /// included, had at once.
    pub peak_bytes: u64,
    /// None for a step in no simulator device.
    pub device: Option<DeviceUse>,
    /// The Gradle daemons' memory; None for a step that did not use them.
    pub gradle: Option<WarmMemory>,
    /// The token time the step's job held; None for a step whose job had no
    /// pool.
    pub tokens: Option<TokenTime>,
}

impl StepUsage {
    /// The usage of a step that ran on <host> in the simulator device named
    /// <device>, from what its hold <measured>. Fails when the hold measured
    /// a device and the step leased none, or the other way round.
    pub fn of(
        measured: Measured,
        host: &str,
        device: Option<String>,
    ) -> std::result::Result<StepUsage, String> {
        let device = match (device, measured.simulator) {
            (Some(device), Some(memory)) => Some(DeviceUse { device, memory }),
            (None, None) => None,
            (Some(device), None) => {
                return Err(format!(
                    "the step leased the simulator device {device} and its hold measured no device"
                ));
            }
            (None, Some(_)) => {
                return Err(
                    "the step's hold measured a simulator device and the step leased none"
                        .to_string(),
                );
            }
        };
        Ok(StepUsage {
            host: host.to_string(),
            cpu_ms: measured.cpu_ms,
            cpu: Some(measured.cpu),
            peak_bytes: measured.peak_bytes,
            device,
            gradle: measured.gradle,
            tokens: measured.tokens,
        })
    }

    /// The figures in words: `412.3s of CPU, 380.0s of core tokens (40.1s of
    /// them for work that held none) and at most 6.1G of memory on m1;
    /// builds-1 4.5G before the step, at most 5.6G`.
    pub fn words(&self) -> String {
        let tokens = self.tokens.map_or(String::new(), |tokens| {
            format!(
                ", {} of core tokens ({} of them for work that held none)",
                seconds(tokens.held_ms),
                seconds(tokens.taken_ms)
            )
        });
        let mut said = format!(
            "{} of CPU{tokens} and at most {} of memory on {}",
            seconds(self.cpu_ms),
            human_bytes(self.peak_bytes),
            self.host
        );
        let named = self
            .device
            .as_ref()
            .map(|device| (device.device.as_str(), device.memory))
            .into_iter()
            .chain(self.gradle.map(|gradle| ("the Gradle daemons", gradle)));
        for (thing, memory) in named {
            let before = match memory.idle_bytes {
                Some(bytes) => format!("{} before the step", human_bytes(bytes)),
                None => "not running before the step".to_string(),
            };
            said.push_str(&format!(
                "; {thing} {before}, at most {}",
                human_bytes(memory.peak_bytes)
            ));
        }
        said
    }
}

/// Reads each line of a step's output, from both streams, for the figures
/// its hold prints. Clones share what they read.
#[derive(Clone, Default)]
pub struct UsageRead(Arc<Mutex<Option<std::result::Result<Measured, String>>>>);

impl UsageRead {
    /// Reads one line, without its newline.
    pub fn line(&self, text: &str) {
        if let Some(read) = Measured::in_line(text) {
            *self.0.lock().expect("no panic holding it") = Some(read);
        }
    }

    /// The reader a run gives each line of the step's output to.
    pub fn each_line(&self) -> EachLine {
        let read = self.clone();
        Arc::new(move |text: &str| read.line(text))
    }

    /// The figures the step's hold printed; None when it printed none, and an
    /// error when they did not read.
    pub fn measured(&self) -> Option<std::result::Result<Measured, String>> {
        self.0.lock().expect("no panic holding it").clone()
    }
}

/// A stored figure of a step, which the table's checks keep at 0 or more;
/// fails for a negative one.
pub fn read_back(value: i64) -> Result<u64> {
    match u64::try_from(value) {
        Ok(read) => Ok(read),
        Err(_) => fail!("a step's stored figure is {value}"),
    }
}

/// The stored memory of a warm thing, from its columns: None when the step
/// did not use it, which leaves its peak NULL.
fn warm_read_back(idle: Option<i64>, peak: Option<i64>) -> Result<Option<WarmMemory>> {
    match peak {
        Some(peak) => Ok(Some(WarmMemory {
            idle_bytes: idle.map(read_back).transpose()?,
            peak_bytes: read_back(peak)?,
        })),
        None => Ok(None),
    }
}

/// Writes what each measured step of <steps> used, as the steps of run
/// <run_id>, by their position.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_usage (run_id, position, host, cpu_ms, peak_bytes, device, device_idle_bytes, device_peak_bytes, gradle_idle_bytes, gradle_peak_bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .sql()?;
    for (position, record) in steps.iter().enumerate() {
        let Some(usage) = &record.usage else {
            continue;
        };
        let device = usage.device.as_ref();
        let device_memory = device.map(|device| device.memory);
        insert
            .execute(params![
                run_id,
                position as i64,
                usage.host,
                crate::db::stored(usage.cpu_ms)?,
                crate::db::stored(usage.peak_bytes)?,
                device.map(|device| device.device.as_str()),
                device_memory
                    .and_then(|memory| memory.idle_bytes)
                    .map(crate::db::stored)
                    .transpose()?,
                device_memory
                    .map(|memory| crate::db::stored(memory.peak_bytes))
                    .transpose()?,
                usage
                    .gradle
                    .and_then(|gradle| gradle.idle_bytes)
                    .map(crate::db::stored)
                    .transpose()?,
                usage
                    .gradle
                    .map(|gradle| crate::db::stored(gradle.peak_bytes))
                    .transpose()?,
            ])
            .sql()?;
        if let Some(cpu) = &usage.cpu {
            crate::app_build_step_cpu::record(tx, (run_id, position as i64), cpu)?;
        }
        if let Some(tokens) = &usage.tokens {
            crate::app_build_step_tokens::record(tx, (run_id, position as i64), tokens)?;
        }
    }
    Ok(())
}

/// A stored row: position, host, CPU, peak, the device's name, its memory
/// before and at most, and the Gradle daemons' memory before and at most.
type StoredStep = (
    u32,
    String,
    i64,
    i64,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

/// What each measured step of run <run_id> used, by its position, with the
/// CPU time of each interval of its run (app_build_step_cpu.rs) and its
/// job's token time (app_build_step_tokens.rs).
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, StepUsage>> {
    let mut cpu = crate::app_build_step_cpu::read(db, run_id)?;
    let mut tokens = crate::app_build_step_tokens::read(db, run_id)?;
    let rows: Vec<StoredStep> = db
        .prepare(
            "SELECT position, host, cpu_ms, peak_bytes, device, device_idle_bytes, device_peak_bytes, gradle_idle_bytes, gradle_peak_bytes
             FROM app_build_step_usage WHERE run_id = ?1",
        )
        .sql()?
        .query_map([run_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut found = HashMap::new();
    for (
        position,
        host,
        cpu_ms,
        peak_bytes,
        device,
        device_idle,
        device_peak,
        gradle_idle,
        gradle_peak,
    ) in rows
    {
        // The table's checks keep a device's name and its peak together.
        let device = match (device, warm_read_back(device_idle, device_peak)?) {
            (Some(device), Some(memory)) => Some(DeviceUse { device, memory }),
            (None, None) => None,
            _ => fail!(
                "step {position} of run {run_id} has a device's name without its memory, or memory without a name"
            ),
        };
        found.insert(
            position,
            StepUsage {
                host,
                cpu_ms: read_back(cpu_ms)?,
                cpu: cpu.remove(&position),
                peak_bytes: read_back(peak_bytes)?,
                device,
                gradle: warm_read_back(gradle_idle, gradle_peak)?,
                tokens: tokens.remove(&position),
            },
        );
    }
    Ok(found)
}

#[cfg(test)]
#[path = "app_build_step_usage_tests.rs"]
mod tests;
