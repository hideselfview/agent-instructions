//! The lock on a host's iOS simulator. builds keeps one simulator device on a
//! host (simulator.rs), so two runs on one host would install their apps over
//! each other's: each test and shots run of a lane whose platform uses the
//! simulator (app_platform.rs) holds the host's lock exclusively while it
//! runs, on this Mac as on a host, across repos. The lane's build steps take
//! none.
//!
//! The lock is the host lock (host_lock.rs) in the file
//! `<root>/.app-simulators/<host>`.

use crate::fail::Result;
use crate::host_lock::{Access, HostLock};
use crate::places::Places;

/// A host's simulator lock, held until this value drops.
pub type Simulator = crate::host_lock::Held;

fn lock_of<'a>(places: &Places, host: &'a str) -> HostLock<'a> {
    HostLock {
        file: places.app_simulator_lock_file(host),
        host,
        resource: "simulator",
    }
}

/// Takes <host>'s simulator lock for the run <what> describes. While another
/// run holds it, `take` gives <announce> the words that name that run, then
/// waits for the lock to free. Returns None when <stopped> says a takeover
/// stopped this build while it waited.
pub fn take(
    places: &Places,
    host: &str,
    what: &str,
    announce: &dyn Fn(&str),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Simulator>> {
    lock_of(places, host).take(what, Access::Exclusive, announce, stopped)
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
