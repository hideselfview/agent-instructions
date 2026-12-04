//! What each step of an app build used (app_build_step_usage.sql): the host
//! it ran on, the CPU time and the most memory of every process it started,
//! and the memory of each simulator device and of the Gradle daemons it used,
//! when it began and at most while it ran. The `builds programs hold` that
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
use crate::hook_stats::seconds;
use crate::lock::EachLine;
use crate::step_meter::{Measured, Watched};
use crate::text::human_bytes;

/// The memory of a warm thing during one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WarmUse {
    /// Its memory when the step began; None when it did not run then.
    pub idle_bytes: Option<u64>,
    /// The most memory it had at once while the step ran.
    pub peak_bytes: u64,
}

/// A simulator device a step ran in, by its name, with its memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceUse {
    pub device: String,
    pub memory: WarmUse,
}

/// What one step used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepUsage {
    /// The host the step ran on (`local` for this Mac).
    pub host: String,
    pub cpu_ms: u64,
    /// The most memory the step's processes, its devices and daemons
    /// included, had at once.
    pub peak_bytes: u64,
    pub devices: Vec<DeviceUse>,
    /// The Gradle daemons' memory; None for a step that did not use them.
    pub gradle: Option<WarmUse>,
}

impl StepUsage {
    /// The usage of a step that ran on <host> in the simulator devices
    /// <devices> (each a name and its id), from what its hold <measured>.
    /// Fails when the hold measured a device the step did not lease.
    pub fn of(
        measured: Measured,
        host: &str,
        devices: &[(String, String)],
    ) -> std::result::Result<StepUsage, String> {
        let mut usage = StepUsage {
            host: host.to_string(),
            cpu_ms: measured.cpu_ms,
            peak_bytes: measured.peak_bytes,
            devices: Vec::new(),
            gradle: None,
        };
        for warm in measured.warm {
            let memory = WarmUse {
                idle_bytes: warm.idle_bytes,
                peak_bytes: warm.peak_bytes,
            };
            match warm.thing {
                Watched::Simulator(id) => {
                    let Some((device, _)) = devices.iter().find(|(_, udid)| *udid == id) else {
                        return Err(format!(
                            "the step's hold measured the simulator device {id}, which the step did not lease"
                        ));
                    };
                    usage.devices.push(DeviceUse {
                        device: device.clone(),
                        memory,
                    });
                }
                Watched::Gradle => usage.gradle = Some(memory),
            }
        }
        // In the order the store reads them back.
        usage.devices.sort_by(|a, b| a.device.cmp(&b.device));
        Ok(usage)
    }

    /// The figures in words: `412.3s of CPU and at most 6.1G of memory on m1;
    /// builds-1 4.5G before the step, at most 5.6G`.
    pub fn words(&self) -> String {
        let mut said = format!(
            "{} of CPU and at most {} of memory on {}",
            seconds(self.cpu_ms),
            human_bytes(self.peak_bytes),
            self.host
        );
        let named = self
            .devices
            .iter()
            .map(|device| (device.device.as_str(), device.memory))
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

fn stored(bytes: u64) -> Result<i64> {
    match i64::try_from(bytes) {
        Ok(stored) => Ok(stored),
        Err(_) => fail!("{bytes} is too large to store"),
    }
}

fn read_back(value: i64) -> Result<u64> {
    match u64::try_from(value) {
        Ok(read) => Ok(read),
        Err(_) => fail!("a step's stored figure is {value}"),
    }
}

/// Writes what each measured step of <steps> used, as the steps of run
/// <run_id>, by their position.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut step = tx
        .prepare(
            "INSERT INTO app_build_step_usage (run_id, position, host, cpu_ms, peak_bytes, gradle_idle_bytes, gradle_peak_bytes) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .sql()?;
    let mut device = tx
        .prepare(
            "INSERT INTO app_build_step_devices (run_id, position, device, idle_bytes, peak_bytes) VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .sql()?;
    for (position, record) in steps.iter().enumerate() {
        let Some(usage) = &record.usage else {
            continue;
        };
        let gradle_idle = usage.gradle.and_then(|gradle| gradle.idle_bytes);
        step.execute(params![
            run_id,
            position as i64,
            usage.host,
            stored(usage.cpu_ms)?,
            stored(usage.peak_bytes)?,
            gradle_idle.map(stored).transpose()?,
            usage
                .gradle
                .map(|gradle| stored(gradle.peak_bytes))
                .transpose()?,
        ])
        .sql()?;
        for used in &usage.devices {
            device
                .execute(params![
                    run_id,
                    position as i64,
                    used.device,
                    used.memory.idle_bytes.map(stored).transpose()?,
                    stored(used.memory.peak_bytes)?,
                ])
                .sql()?;
        }
    }
    Ok(())
}

/// A stored step row: position, host, CPU, peak, and the Gradle daemons'
/// memory before and at most.
type StoredStep = (u32, String, i64, i64, Option<i64>, Option<i64>);

/// What each measured step of run <run_id> used, by its position.
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, StepUsage>> {
    let rows: Vec<StoredStep> = db
        .prepare(
            "SELECT position, host, cpu_ms, peak_bytes, gradle_idle_bytes, gradle_peak_bytes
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
            ))
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    let mut found = HashMap::new();
    for (position, host, cpu_ms, peak_bytes, gradle_idle, gradle_peak) in rows {
        let gradle = match gradle_peak {
            Some(peak) => Some(WarmUse {
                idle_bytes: gradle_idle.map(read_back).transpose()?,
                peak_bytes: read_back(peak)?,
            }),
            None => None,
        };
        found.insert(
            position,
            StepUsage {
                host,
                cpu_ms: read_back(cpu_ms)?,
                peak_bytes: read_back(peak_bytes)?,
                devices: Vec::new(),
                gradle,
            },
        );
    }
    let devices: Vec<(u32, String, Option<i64>, i64)> = db
        .prepare(
            "SELECT position, device, idle_bytes, peak_bytes FROM app_build_step_devices
             WHERE run_id = ?1 ORDER BY position, device",
        )
        .sql()?
        .query_map([run_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    for (position, device, idle, peak) in devices {
        let Some(usage) = found.get_mut(&position) else {
            fail!("run {run_id} has a device row for step {position}, which has no usage row");
        };
        usage.devices.push(DeviceUse {
            device,
            memory: WarmUse {
                idle_bytes: idle.map(read_back).transpose()?,
                peak_bytes: read_back(peak)?,
            },
        });
    }
    Ok(found)
}

#[cfg(test)]
#[path = "app_build_step_usage_tests.rs"]
mod tests;
