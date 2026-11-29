//! The leases on a host's iOS simulator devices. builds keeps several
//! devices on a host, `builds-1` to `builds-<n>` (simulator.rs `device_count`),
//! and each test and shots run of a lane whose platform uses the simulator
//! (app_platform.rs) leases one while it runs, on this Mac as on a host,
//! across repos, so two runs never install their apps over each other's. A
//! run takes the first free device, and while every device is leased it
//! waits for the first to free. The lane's build steps lease none.
//!
//! A lease is the host lock (host_lock.rs) in the file
//! `<root>/.app-simulators/<host>.<device>`, so it frees when the run's last
//! process exits, a run that dies among them.

use crate::fail::Result;
use crate::host_lock::{Held, HostLock};
use crate::places::Places;

/// A run's lease on one of a host's simulator devices, held until it drops.
pub struct Lease {
    _held: Held,
    device: String,
}

impl Lease {
    /// The name of the leased device: `builds-2`.
    pub fn device(&self) -> String {
        self.device.clone()
    }
}

/// The name of <host>'s simulator device <number>, counted from 1.
pub fn device_name(number: usize) -> String {
    format!("{}-{number}", crate::simulator::DEVICE)
}

/// The lease file of <host>'s device <number>.
fn device_file(places: &Places, host: &str, number: usize) -> std::path::PathBuf {
    places.app_simulator_lock_file(host, &device_name(number))
}

/// Leases one of <host>'s <devices> simulator devices for the run <what>
/// describes: the first free one. While every one is leased, `take` gives
/// <announce> the words that name the runs that lease them, then waits for
/// the first to free. Returns None when <stopped> says a takeover stopped
/// this build while it waited.
pub fn take(
    places: &Places,
    host: &str,
    devices: usize,
    what: &str,
    announce: &dyn Fn(&str),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Lease>> {
    let locks: Vec<HostLock> = (1..=devices)
        .map(|number| HostLock {
            file: device_file(places, host, number),
            host,
            resource: "simulator device",
        })
        .collect();
    let resources = format!("{host}'s simulator devices");
    Ok(
        HostLock::take_one_of(&locks, &resources, what, announce, stopped)?.map(|(index, held)| {
            Lease {
                _held: held,
                device: device_name(index + 1),
            }
        }),
    )
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
