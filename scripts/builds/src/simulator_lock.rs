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
use crate::host_lock::Held;
use crate::places::Places;
use crate::simulator::device_name;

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
    (devices, booted): (usize, &[String]),
    what: &str,
    announce: &dyn Fn(&str),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Lease>> {
    let order = booted_first(devices, booted);
    let files: Vec<std::path::PathBuf> = order
        .iter()
        .map(|number| device_file(places, host, *number))
        .collect();
    let resources = format!("{host}'s simulator devices");
    Ok(
        crate::host_lock::take_one_of(&files, &resources, what, announce, stopped)?.map(
            |(index, held)| Lease {
                _held: held,
                device: device_name(order[index]),
            },
        ),
    )
}

/// The numbers of <host>'s <devices> devices in the order a run leases them:
/// the devices named in <booted> first, then the others, each in number order.
fn booted_first(devices: usize, booted: &[String]) -> Vec<usize> {
    let (warm, cold): (Vec<usize>, Vec<usize>) =
        (1..=devices).partition(|number| booted.contains(&device_name(*number)));
    [warm, cold].concat()
}

/// Leases up to <wanted> of <host>'s <devices> simulator devices for the run
/// <what> describes, for a run that splits its work across them: the first
/// free one as `take` does, a booted one before any other, waiting while
/// every one is leased, then each other that no run leases, in the same order,
/// without waiting. The leases are in
/// device order and number at least one. None when <stopped> says a
/// takeover stopped this build while it waited.
pub fn take_up_to(
    places: &Places,
    host: &str,
    (devices, booted): (usize, &[String]),
    wanted: usize,
    what: &str,
    announce: &dyn Fn(&str),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Vec<Lease>>> {
    let Some(first) = take(places, host, (devices, booted), what, announce, stopped)? else {
        return Ok(None);
    };
    let mut leases = vec![first];
    for number in booted_first(devices, booted) {
        if leases.len() >= wanted {
            break;
        }
        let name = device_name(number);
        if leases.iter().any(|lease| lease.device == name) {
            continue;
        }
        if let Ok(lease) = try_take(places, host, &name, what)? {
            leases.push(lease);
        }
    }
    leases.sort_by_key(|lease| (lease.device.len(), lease.device.clone()));
    Ok(Some(leases))
}

/// Leases <host>'s device <device> for the step <what> describes when no
/// run leases it: the lease, or the words that name the run that leases it.
pub fn try_take(
    places: &Places,
    host: &str,
    device: &str,
    what: &str,
) -> Result<std::result::Result<Lease, String>> {
    Ok(
        crate::host_lock::try_take(&places.app_simulator_lock_file(host, device), what)?.map(
            |held| Lease {
                _held: held,
                device: device.to_string(),
            },
        ),
    )
}

/// When <host>'s device <device> was last leased, or None while a run leases
/// it, without holding it.
pub fn free_since(
    places: &Places,
    host: &str,
    device: &str,
) -> Result<Option<std::time::SystemTime>> {
    Ok(
        crate::host_lock::free_since(&places.app_simulator_lock_file(host, device))?
            .map(|(since, _lock)| since),
    )
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
