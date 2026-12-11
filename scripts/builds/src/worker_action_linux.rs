//! What a Linux worker's action gets before the steps every action shares
//! (worker_action.rs):
//!
//! 1. A failure when its environment names a simulator device type
//!    (`SIMULATOR_TYPE`): a Linux worker offers no simulator, so the
//!    scheduler gives it no test that asks for one.
//! 2. A wait while memory is short: while more than `SHORT_ABOVE` percent of
//!    the last 10 seconds had a task stalled on memory, as the kernel's
//!    pressure stall information (PSI) reads. A Linux worker has no
//!    precondition, so the action waits here. When the file cannot be read,
//!    the action fails with the reading's error.
//!
//! It names no Xcode and no device count, which a Linux worker's config does
//! not set.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use super::{Environment, SIMULATOR_TYPE, Worker, describe, record, run_held, value};
use crate::fail;
use crate::fail::{Context, Result};

/// The kernel's pressure stall information for memory.
#[cfg(target_os = "linux")]
const PRESSURE: &str = "/proc/pressure/memory";

/// The share, in percent, of the last 10 seconds that had a task stalled on
/// memory above which memory is short.
const SHORT_ABOVE: f64 = 10.0;

/// How often the kernel updates the averages, so how often a waiting action
/// reads them: the file tells of no fall in pressure to wait on.
const UPDATED_EVERY: Duration = Duration::from_secs(2);

/// Whether <text>, what /proc/pressure/memory holds, says memory is short:
/// its `some avg10` is above `SHORT_ABOVE`.
pub(super) fn short_of_memory(text: &str) -> Result<bool> {
    let some = text
        .lines()
        .find_map(|line| line.strip_prefix("some "))
        .and_then(|rest| {
            rest.split_whitespace()
                .find_map(|word| word.strip_prefix("avg10="))
        })
        .and_then(|share| share.parse::<f64>().ok());
    match some {
        Some(share) => Ok(share > SHORT_ABOVE),
        None => fail!("the memory pressure reading has no `some avg10`: {text:?}"),
    }
}

/// Waits until the memory pressure at <pressure> says memory is not short.
fn wait_for_memory(pressure: &Path) -> Result<()> {
    let read = || {
        std::fs::read_to_string(pressure)
            .context(|| format!("reading the memory pressure in {}", pressure.display()))
    };
    while short_of_memory(&read()?)? {
        std::thread::sleep(UPDATED_EVERY);
    }
    Ok(())
}

/// Runs the action <command> in <environment>, the action's own with what the
/// worker's config adds, once the memory pressure at <pressure> lets it, and
/// returns the command's exit status.
pub(super) fn act(environment: Environment, command: &[OsString], pressure: &Path) -> Result<u8> {
    let worker = Worker::of(&environment)?;
    if let Some(device_type) = value(&environment, SIMULATOR_TYPE)? {
        // What an action with no argument makes is empty.
        let (tool, what) = describe(command);
        let action = format!("{tool} {what}");
        fail!(
            "the action {} asks for a {device_type} simulator ({SIMULATOR_TYPE}), and a Linux worker has none",
            action.trim_end()
        );
    }
    wait_for_memory(pressure)?;
    let ran = run_held(&worker, environment, command)?;
    record(&worker, command, &ran, ran.status)?;
    Ok(ran.status)
}

/// Runs the action <command> in <environment> on this Linux worker.
#[cfg(target_os = "linux")]
pub(super) fn start(environment: Environment, command: &[OsString]) -> Result<u8> {
    act(environment, command, Path::new(PRESSURE))
}

/// The processes of this process's group, itself among them.
#[cfg(target_os = "linux")]
fn group_processes() -> Result<Vec<i32>> {
    // SAFETY: getpgrp takes nothing and always succeeds.
    let group = unsafe { libc::getpgrp() };
    let mut pids = Vec::new();
    for entry in std::fs::read_dir("/proc").context(|| "listing /proc".to_string())? {
        let entry = entry.context(|| "listing /proc".to_string())?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        else {
            continue;
        };
        let Some(stat) = process_file(pid, "stat")? else {
            continue;
        };
        // The name, in parentheses, may hold spaces; the state, the parent
        // and the group follow it.
        let of = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(2));
        let Some(of) = of.and_then(|of| of.parse::<i32>().ok()) else {
            fail!("/proc/{pid}/stat names no process group: {stat:?}");
        };
        if of == group {
            pids.push(pid);
        }
    }
    Ok(pids)
}

/// What /proc/<pid>/<file> holds; None when the process has ended.
#[cfg(target_os = "linux")]
fn process_file(pid: i32, file: &str) -> Result<Option<String>> {
    let path = format!("/proc/{pid}/{file}");
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            Ok(None)
        }
        Err(error) => fail!("reading {path}: {error}"),
    }
}

/// The sum, in bytes, of the memory in use of the processes of this process's
/// group but itself: each one's resident anonymous memory (`RssAnon`), which
/// leaves out what it has swapped out. A process with no memory of its own, as
/// one that has exited, names none.
#[cfg(target_os = "linux")]
pub(super) fn group_memory() -> Result<u64> {
    let me = std::process::id() as i32;
    let mut sum = 0;
    for pid in group_processes()? {
        if pid == me {
            continue;
        }
        let Some(status) = process_file(pid, "status")? else {
            continue;
        };
        for line in status.lines() {
            let Some(size) = line.strip_prefix("RssAnon:") else {
                continue;
            };
            let Some(kib) = size
                .split_whitespace()
                .next()
                .and_then(|kib| kib.parse::<u64>().ok())
            else {
                fail!("/proc/{pid}/status gives no size in {line:?}");
            };
            sum += kib * 1024;
        }
    }
    Ok(sum)
}
