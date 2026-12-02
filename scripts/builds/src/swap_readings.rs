//! Each host's swap in use over the last minutes, in the file
//! `host-swap-readings.json` in builds' caches folder. A host that swaps more
//! each minute is running more than its memory takes, and builds starts no
//! new work on it (host_memory.rs `Memory::short`). Every probe of a host
//! (host.rs `probe`) adds a reading and learns from the older ones how much
//! the swap grew over the last `WINDOW_SECONDS` seconds.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail::Result;

/// How far back the growth of the swap reaches.
pub const WINDOW_SECONDS: i64 = 300;

/// A reading is added when the newest of its host is this old or older.
const EVERY_SECONDS: i64 = 10;

/// One host's swap at one time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// The host's name; `local` for this Mac.
    pub host: String,
    /// Seconds since 1970.
    pub at: i64,
    pub swap_mib: f64,
}

fn file(home: &Path) -> PathBuf {
    home.join("Library/Caches/builds/host-swap-readings.json")
}

/// How many MiB <host>'s swap grew over the last `WINDOW_SECONDS` seconds
/// before <now>: <swap_mib> less the least swap any reading of the host in
/// that window shows, and none when it shrank or no reading is that recent.
pub fn growth(readings: &[Reading], host: &str, now: i64, swap_mib: f64) -> f64 {
    let least = readings
        .iter()
        .filter(|reading| reading.host == host && now - reading.at <= WINDOW_SECONDS)
        .map(|reading| reading.swap_mib)
        .fold(f64::INFINITY, f64::min);
    if least.is_finite() {
        (swap_mib - least).max(0.0)
    } else {
        0.0
    }
}

/// Adds <reading> to <readings> and drops those older than twice the window.
fn record(readings: &mut Vec<Reading>, reading: Reading) {
    let (now, host) = (reading.at, reading.host.clone());
    crate::readings_file::record(
        readings,
        reading,
        now,
        |r| r.at,
        |r| r.host == host,
        EVERY_SECONDS,
        2 * WINDOW_SECONDS,
    );
}

/// Records that <host> has <swap_mib> of swap in use at <now>, and returns
/// how much its swap grew over the window, as the readings said before this
/// one.
pub fn note(home: &Path, host: &str, now: i64, swap_mib: f64) -> Result<f64> {
    let mut readings: Vec<Reading> = crate::readings_file::read(&file(home))?;
    let grew = growth(&readings, host, now, swap_mib);
    record(
        &mut readings,
        Reading {
            host: host.to_string(),
            at: now,
            swap_mib,
        },
    );
    crate::readings_file::write(&file(home), &readings)?;
    Ok(grew)
}

#[cfg(test)]
#[path = "swap_readings_tests.rs"]
mod tests;
