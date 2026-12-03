//! The record of each host's sccache server for the dashboard's compile
//! cache figures: every health run adds a reading of each server in the
//! hosts' scans (host_scan.rs) to the history (sccache_history.rs).

use std::path::Path;

use crate::fail::Result;
use crate::host::Host;
use crate::host_scan::Scan;
use crate::sccache_readings::Reading;

/// The Rust compiles a server's cache answered (hits) and those it ran
/// (misses), since <since> (seconds since 1970), or since the server started
/// when <since> is None.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rate {
    pub since: Option<i64>,
    pub hits: u64,
    pub misses: u64,
}

impl Rate {
    /// `50% of 824`, or None when no Rust compile ran.
    pub fn share(&self) -> Option<String> {
        match self.hits + self.misses {
            0 => None,
            all => Some(format!(
                "{:.0}% of {all}",
                self.hits as f64 * 100.0 / all as f64
            )),
        }
    }
}

/// Adds a reading of each server in <scans> to the history kept under <home>.
pub fn record(
    home: &Path,
    scans: &[(Host, std::result::Result<Scan, String>)],
    now: i64,
) -> Result<()> {
    let mut history = crate::sccache_history::read(home)?;
    let mut changed = false;
    for (host, scan) in scans {
        // stuck.rs lists a host whose scan failed.
        let Ok(scan) = scan else { continue };
        if let Ok(Some(server)) = &scan.sccache {
            changed |= crate::sccache_history::record(
                &mut history,
                Reading::of(&host.name, server.pid, now, &server.stats),
            );
        }
    }
    if changed {
        crate::sccache_history::write(home, &history)?;
    }
    Ok(())
}
