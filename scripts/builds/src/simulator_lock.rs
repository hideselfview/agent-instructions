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
use crate::host_lock::{Access, Descriptor, Held, Release};
use crate::places::Places;

/// A lease on one of a host's simulator devices, held until it drops.
pub struct Lease {
    held: Held,
    device: String,
}

impl Lease {
    /// The name of the leased device: `builds-2`.
    pub fn device(&self) -> String {
        self.device.clone()
    }

    /// When a run last used the device (host_lock.rs `Held::last_used`).
    pub fn last_used(&self) -> Result<std::time::SystemTime> {
        self.held.last_used()
    }
}

/// Leases <host>'s device <device> for the run <what> describes when no
/// other run leases it, passing the lease to the run's processes as
/// <descriptor> says and recording its release as <release> says: the
/// lease, or the words that name the run that leases it.
pub fn try_take(
    places: &Places,
    host: &str,
    device: &str,
    what: &str,
    (descriptor, release): (Descriptor, Release),
) -> Result<std::result::Result<Lease, String>> {
    Ok(crate::host_lock::try_hold(
        &places.app_simulator_lock_file(host, device),
        what,
        (Access::Exclusive, descriptor, release),
    )?
    .map(|held| Lease {
        held,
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

/// How long a host's last booted device stays warm with no run to lease it,
/// where the others stay for `host_lock::IDLE`: the next run of the person's
/// day usually comes within the hour.
const KEPT_IDLE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The device of <warm>, the booted devices no run leases (name, last
/// release), that stays booted for `KEPT_IDLE` as of <now>: the one released
/// last, when no booted device is leased (<leased_booted>) and it has not
/// stayed unleased that long yet.
fn kept_for_the_hour(
    warm: &[(String, std::time::SystemTime)],
    leased_booted: bool,
    now: std::time::SystemTime,
) -> Option<&str> {
    if leased_booted {
        return None;
    }
    let (name, since) = warm.iter().max_by_key(|(_, since)| *since)?;
    (!crate::host_lock::is_idle(*since, now, KEPT_IDLE)).then_some(name.as_str())
}

/// The devices of <warm>, the booted devices no run leases (name, last
/// release), that the stop shuts down as of <now>: each one unleased for
/// `host_lock::IDLE`, past the one `kept_for_the_hour` keeps and past as
/// many as <waiters> simulator steps wait for, the ones released last. Each
/// waiting step takes a booted device, so the devices that stay anyway count
/// toward them.
fn to_stop(
    warm: &[(String, std::time::SystemTime)],
    leased_booted: bool,
    waiters: usize,
    now: std::time::SystemTime,
) -> Vec<&str> {
    let idle = |since| crate::host_lock::is_idle(since, now, crate::host_lock::IDLE);
    let kept = kept_for_the_hour(warm, leased_booted, now);
    let (mut idle_warm, staying): (Vec<_>, Vec<_>) = warm
        .iter()
        .partition(|(name, since)| idle(*since) && Some(name.as_str()) != kept);
    idle_warm.sort_by_key(|(_, since)| std::cmp::Reverse(*since));
    idle_warm
        .into_iter()
        .skip(waiters.saturating_sub(staying.len()))
        .map(|(name, _)| name.as_str())
        .collect()
}

/// Compares <host>'s simulator devices with the states builds last saw of
/// them, which writes each change that another process made to the host's
/// simulator log (simulator_log.rs), and then stops what <host> kept warm as
/// of <now>, reaching it with <ssh>: the booted devices of builds that no
/// run has leased for `host_lock::IDLE`, past the host's last booted device,
/// which stays for `KEPT_IDLE`, and past as many booted devices as
/// simulator steps wait for the host, the ones leased last, and the Gradle
/// and Kotlin daemons of builds when no step has used them for that long.
/// A lease and a Gradle step touch their lock file as they end (host_lock.rs
/// `Held`), so a lock's time is its last use. On a host that keeps no
/// simulator devices (host.rs `keeps_simulators`) the stop shuts down every
/// booted device no run leases. The stop holds the devices and
/// the daemons in the host's record while it acts (reservations.rs
/// `hold_free`), which leaves the daemons while a step uses or waits for
/// them, and touches the lock of a device it stopped, of a device that is
/// not booted and of the daemons at <now>, so the next look at each is the
/// idle time later. The stop of the devices and the stop of the daemons
/// each run whether the other fails, and the errors of both return.
pub fn stop_idle(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    now: std::time::SystemTime,
) -> Result<()> {
    let mut run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    let devices = stop_idle_devices(places, &host.name, now, &mut run);
    let daemons = stop_idle_daemons(places, &host.name, now, &mut run);
    fail::both(devices, daemons)
}

/// The Gradle and Kotlin daemons' part of `stop_idle`.
fn stop_idle_daemons(
    places: &Places,
    host: &str,
    now: std::time::SystemTime,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    let what = "the builds daemon's stop of idle Gradle daemons";
    let upkeep = crate::reservations::hold_free(places, host, what, &[], true)?;
    match upkeep.hold.gradle() {
        Some(gradle) => crate::lock::stop_idle_gradle(places, host, now, gradle, run),
        None => Ok(()),
    }
}

/// The simulator devices' part of `stop_idle`.
fn stop_idle_devices(
    places: &Places,
    host: &str,
    now: std::time::SystemTime,
    mut run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    let what = "the builds daemon's stop of idle simulator devices";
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
    let hold = &upkeep.hold;
    let mut free = Vec::new();
    for lease in hold.devices() {
        free.push((lease.device(), lease.last_used()?));
    }
    let leased: Vec<&String> = names
        .iter()
        .filter(|name| !free.iter().any(|(held, _)| held == *name))
        .collect();
    let idle = |since| crate::host_lock::is_idle(since, now, crate::host_lock::IDLE);
    // A host that keeps no devices runs no step in one, so each booted
    // device no run leases stops whatever its idle time.
    let keeps = crate::host::keeps_simulators(places, host)?;
    if !keeps || free.iter().any(|(_, since)| idle(*since)) {
        let booted = crate::simulator::booted(&mut run, &log)?;
        let leased_booted = booted.iter().any(|device| leased.contains(&&device.name));
        let mut warm: Vec<_> = booted
            .iter()
            .filter_map(|device| {
                let (_, since) = free.iter().find(|(name, _)| *name == device.name)?;
                Some((device, *since))
            })
            .collect();
        warm.sort_by_key(|(device, _)| crate::simulator::device_number(&device.name));
        let times: Vec<_> = warm
            .iter()
            .map(|(device, since)| (device.name.clone(), *since))
            .collect();
        let stopping = if keeps {
            to_stop(&times, leased_booted, upkeep.device_waiters, now)
        } else {
            times.iter().map(|(name, _)| name.as_str()).collect()
        };
        let mut stopped = Vec::new();
        for (device, since) in warm
            .iter()
            .filter(|(device, _)| stopping.contains(&device.name.as_str()))
        {
            crate::simulator::shut_down(
                &mut run,
                &log,
                (&device.name, &device.udid),
                &if keeps {
                    format!(
                        "no run has leased it since {}",
                        crate::text::local_second(
                            since
                                .duration_since(std::time::UNIX_EPOCH)
                                .expect("a lock's last release is after 1970")
                                .as_secs() as i64
                        )
                    )
                } else {
                    "its host keeps no simulator devices".to_string()
                },
            )?;
            stopped.push(device.name.as_str());
        }
        // A device that is not booted, or that this stopped, is not looked at
        // again until the idle time passes. A booted one keeps its last
        // release, which the hour for the kept device counts from.
        for (name, since) in &free {
            let booted_now = booted.iter().any(|device| device.name == *name);
            if idle(*since) && (!booted_now || stopped.contains(&name.as_str())) {
                crate::host_lock::touch(&places.app_simulator_lock_file(host, name), now)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
