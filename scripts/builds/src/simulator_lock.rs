//! The leases on a host's iOS simulator devices. builds keeps devices on a
//! host named `builds-1`, `builds-2` and on, and each test and shots run of
//! a lane whose platform uses the simulator (app_platform.rs) leases one
//! while it runs, on this Mac as on a host, across repos, so two runs never
//! install their apps over each other's. The run asks the host's record for
//! its device with the rest of what it needs (reservations.rs), which takes
//! the lease; the memory that devices book limits how many run at once. The
//! lane's build steps lease none.
//!
//! A lease is the host lock (host_lock.rs) in the file
//! `<root>/.app-simulators/<host>.<device>`, so it frees when the run's last
//! process exits, a run that dies among them.

use crate::fail;
use crate::fail::Result;
use crate::host_lock::{Access, Descriptor, Held};
use crate::places::Places;

/// A lease on one of a host's simulator devices, held until it drops.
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

/// Leases <host>'s device <device> for the run <what> describes when no
/// other run leases it, passing the lease to the run's processes as
/// <descriptor> says: the lease, or the words that name the run that leases
/// it.
pub fn try_take(
    places: &Places,
    host: &str,
    device: &str,
    what: &str,
    descriptor: Descriptor,
) -> Result<std::result::Result<Lease, String>> {
    Ok(crate::host_lock::try_hold(
        &places.app_simulator_lock_file(host, device),
        what,
        (Access::Exclusive, descriptor),
    )?
    .map(|held| Lease {
        _held: held,
        device: device.to_string(),
    }))
}

/// What the run that leases <host>'s device <device> runs, when one that
/// still lives leases it.
pub fn holder(places: &Places, host: &str, device: &str) -> Result<Option<String>> {
    crate::host_lock::HostLock {
        file: places.app_simulator_lock_file(host, device),
        host,
        resource: "simulator device",
        descriptor: crate::host_lock::Descriptor::Inherited,
    }
    .holder()
}

/// The devices of <warm>, the booted devices no run leases in the order the
/// stop keeps them, that the stop shuts down: those past the ones the
/// <wanted> builds and steps will use, which the <leased> booted devices
/// runs lease now serve first.
fn to_stop(warm: &[String], leased: usize, wanted: usize) -> Vec<&str> {
    warm.iter()
        .skip(wanted.saturating_sub(leased))
        .map(String::as_str)
        .collect()
}

/// Compares <host>'s simulator devices with the states builds last saw of
/// them, which writes each change that another process made to the host's
/// simulator log (simulator_log.rs), and then stops what <host> keeps warm
/// that no build will use, reaching it with <ssh>: the booted devices of
/// builds on a host other than this Mac past as many as <demand> counts builds that will use one there,
/// or as simulator steps wait for the host when more do, and the Gradle and
/// Kotlin daemons of builds when no build will use them (lane_demand.rs).
/// The stop holds the devices and the daemons in the host's record while it
/// acts (reservations.rs `hold_free`), which leaves the daemons while a step
/// uses or waits for them. The stop of the devices and the stop of the
/// daemons each run whether the other fails, and the errors of both return.
pub fn stop_unused(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    demand: crate::lane_demand::Demand,
) -> Result<()> {
    let mut run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    // The person's rule (decision 1149): this is a warm local build box, not
    // CI; keep warm what later jobs reuse, and swap before shutting anything
    // down. A cold boot of a device drove this Mac's load to about 99, so
    // builds never shuts down a simulator device on this Mac, whatever builds
    // run or wait. Do not put a count or an idle rule in its place.
    let devices = if stops_idle_devices(&host.name) {
        stop_unused_devices(places, &host.name, demand.devices, &mut run)
    } else {
        Ok(())
    };
    let daemons = if demand.gradle {
        Ok(())
    } else {
        stop_unused_daemons(places, &host.name, &mut run)
    };
    fail::both(devices, daemons)
}

/// Whether the stop shuts down the idle devices of <host>: every host's but
/// this Mac's.
fn stops_idle_devices(host: &str) -> bool {
    host != crate::host::LOCAL
}

/// The Gradle and Kotlin daemons' part of `stop_unused`, when no build will
/// use them.
fn stop_unused_daemons(
    places: &Places,
    host: &str,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    let what = "the builds daemon's stop of unused Gradle daemons";
    let upkeep = crate::reservations::hold_free(places, host, what, &[], true)?;
    match upkeep.hold.gradle() {
        Some(_) => crate::lock::stop_gradle_daemons(run),
        None => Ok(()),
    }
}

/// The simulator devices' part of `stop_unused`, where <wanted> builds will
/// use a device on <host>.
fn stop_unused_devices(
    places: &Places,
    host: &str,
    wanted: usize,
    mut run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    let what = "the builds daemon's stop of unused simulator devices";
    let log = crate::simulator_log::Log::new(places, host, "the builds daemon");
    let names: Vec<String> = match crate::simulator::read_devices_if_any(&mut run, &log)? {
        Some(devices) => devices
            .into_iter()
            .map(|device| device.name)
            .filter(|name| crate::simulator::device_number(name).is_some())
            .collect(),
        None => Vec::new(),
    };
    let upkeep = crate::reservations::hold_free(places, host, what, &names, false)?;
    let free: Vec<String> = upkeep
        .hold
        .devices()
        .iter()
        .map(|lease| lease.device())
        .collect();
    if free.is_empty() {
        return Ok(());
    }
    let booted = crate::simulator::booted(&mut run, &log)?;
    let leased = booted
        .iter()
        .filter(|device| {
            crate::simulator::device_number(&device.name).is_some() && !free.contains(&device.name)
        })
        .count();
    let mut warm: Vec<_> = booted
        .iter()
        .filter(|device| free.contains(&device.name))
        .collect();
    warm.sort_by_key(|device| crate::simulator::device_number(&device.name));
    let names: Vec<String> = warm.iter().map(|device| device.name.clone()).collect();
    let wanted = wanted.max(upkeep.device_waiters);
    let stopping = to_stop(&names, leased, wanted);
    for device in warm
        .iter()
        .filter(|device| stopping.contains(&device.name.as_str()))
    {
        crate::simulator::shut_down(
            &mut run,
            &log,
            (&device.name, &device.udid),
            &format!(
                "no build that runs or waits will use it: {wanted} will use a device on host {host}, and runs lease {leased}"
            ),
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
