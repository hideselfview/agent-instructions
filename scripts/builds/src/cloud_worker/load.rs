//! What the dashboard reads of the boxes: their state from the file the run
//! job writes, and each running box's load, CPU use, memory, swap and free
//! disk over the run job's tunnel. Both are on the server's Mac, so another
//! Mac asks it (`builds cloud-worker load`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::cloud_worker::state::{BoxState, State};
use crate::cloud_worker::{Files, box_ssh, worker_name};
use crate::fail::{Context, Result};
use crate::host::Ssh;
use crate::places::Places;
use crate::system::System;

/// The words of the command that prints a `Reading` as one line of JSON.
const COMMAND: &str = "cloud-worker load";

/// Prints a box's readings, as `parse` reads them: its cores, its load
/// averages, the CPU times of all cores a second apart, the memory lines, the
/// pages swapped since boot, and `df`'s line of the cache volume.
const SCRIPT: &str = "set -e
nproc
cat /proc/loadavg
head -n 1 /proc/stat
sleep 1
head -n 1 /proc/stat
grep -E '^(MemTotal|MemAvailable):' /proc/meminfo
grep -E '^pswp(in|out) ' /proc/vmstat
df -Pk /var/lib/builds | tail -n 1";

/// One running box's readings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxLoad {
    pub cores: u32,
    /// The 1, 5 and 15-minute load averages.
    pub load: [f64; 3],
    /// The share of all the cores in use over one second, in whole percent.
    pub cpu_percent: u32,
    pub memory_total_bytes: u64,
    /// The memory that is not available to a new program.
    pub memory_used_bytes: u64,
    /// The pages swapped in and out since boot.
    pub swapped_pages: u64,
    /// The kibibytes free on the cache volume.
    pub free_kib: u64,
}

/// What one look at the boxes found.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// The state file; None before the run job first wrote it.
    pub state: Option<State>,
    /// The readings of each box the state says runs, by its number, or why
    /// the box gave none.
    pub loads: BTreeMap<usize, std::result::Result<BoxLoad, String>>,
}

/// Reads the boxes, on this Mac when it runs the NativeLink server, else by
/// asking the Mac that does.
pub fn read(places: &Places, system: &System, ssh: &Ssh) -> Result<Reading> {
    let name = crate::nativelink_server::host(places)?;
    if name == crate::host::LOCAL {
        return read_here(places, system);
    }
    let host = crate::host::named(places, &name)?;
    let said = crate::host_setup::run_builds_there(
        places,
        ssh,
        &host,
        COMMAND,
        "reading the cloud boxes",
    )?;
    // What builds notes on the way comes before the answer's line.
    let answer = said.trim_end().lines().next_back().unwrap_or_default();
    serde_json::from_str(answer).context(|| format!("reading host {name}'s answer about the boxes"))
}

/// Reads the boxes on the server's Mac, the running ones at the same time.
fn read_here(places: &Places, system: &System) -> Result<Reading> {
    let files = Files::of(places);
    let state = State::read(&files.state())?;
    let running: Vec<usize> = state
        .iter()
        .flat_map(|state| &state.boxes)
        .filter(|line| matches!(line.report.state, BoxState::Running(_)))
        .map(|line| line.report.number)
        .collect();
    let loads = crate::checkout::parallel_map(&running, |number| {
        read_box(system, &files, *number).map_err(crate::fail::Fail::text)
    });
    Ok(Reading {
        state,
        loads: running.into_iter().zip(loads).collect(),
    })
}

fn read_box(system: &System, files: &Files, number: usize) -> Result<BoxLoad> {
    let name = worker_name(number);
    let output = box_ssh::over_tunnel(system, files, number, SCRIPT)?
        .output()
        .context(|| format!("reading {name}'s load"))?;
    if !output.status.success() {
        crate::fail!(
            "reading {name}'s load failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let printed = String::from_utf8_lossy(&output.stdout);
    match parse(&printed) {
        Some(load) => Ok(load),
        None => crate::fail!("{name} printed no readings builds can read: {printed:?}"),
    }
}

/// The readings `SCRIPT` printed; None when a figure is missing.
fn parse(printed: &str) -> Option<BoxLoad> {
    let mut lines = printed.lines();
    let cores = lines.next()?.trim().parse().ok()?;
    let mut averages = lines.next()?.split_whitespace();
    let mut load = [0.0; 3];
    for average in &mut load {
        *average = averages.next()?.parse().ok()?;
    }
    let (total_before, idle_before) = cpu_times(lines.next()?)?;
    let (total_after, idle_after) = cpu_times(lines.next()?)?;
    let total = total_after.checked_sub(total_before).filter(|t| *t > 0)?;
    // The kernel's idle and I/O wait times can step back between reads.
    let idle = idle_after.saturating_sub(idle_before).min(total);
    let cpu_percent = ((total - idle) as f64 * 100.0 / total as f64).round() as u32;
    let (mut memory_total, mut memory_available) = (None, None);
    let (mut swapped_in, mut swapped_out) = (None, None);
    let mut free_kib = None;
    for line in lines {
        let mut words = line.split_whitespace();
        let first = words.next()?;
        let mut number = |skip: usize| words.nth(skip)?.parse::<u64>().ok();
        match first {
            "MemTotal:" => memory_total = Some(number(0)? * 1024),
            "MemAvailable:" => memory_available = Some(number(0)? * 1024),
            "pswpin" => swapped_in = Some(number(0)?),
            "pswpout" => swapped_out = Some(number(0)?),
            // `df`: the device, its blocks, those used and those available.
            _ => free_kib = Some(number(2)?),
        }
    }
    let memory_total_bytes: u64 = memory_total?;
    Some(BoxLoad {
        cores,
        load,
        cpu_percent,
        memory_total_bytes,
        memory_used_bytes: memory_total_bytes.saturating_sub(memory_available?),
        swapped_pages: swapped_in? + swapped_out?,
        free_kib: free_kib?,
    })
}

/// The time all cores spent in all, and idle or waiting for I/O, from
/// `/proc/stat`'s `cpu` line.
fn cpu_times(line: &str) -> Option<(u64, u64)> {
    let mut words = line.split_whitespace();
    if words.next()? != "cpu" {
        return None;
    }
    // user, nice, system, idle, iowait, irq, softirq, steal; the guest times
    // after them are part of user and nice.
    let times: Vec<u64> = words
        .take(8)
        .map(|word| word.parse().ok())
        .collect::<Option<_>>()?;
    (times.len() == 8).then(|| (times.iter().sum(), times[3] + times[4]))
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;
