//! The leases on a host's iOS simulator devices. builds keeps devices on a
//! host named `builds-1`, `builds-2` and on, and each test and shots run of
//! a lane whose platform uses the simulator (app_platform.rs) leases one
//! while it runs, on this Mac as on a host, across repos, so two runs never
//! install their apps over each other's. The run asks the host's record for
//! its device with the rest of what it needs (reservations.rs), which takes
//! the lease, among the first `Rule::devices_max` devices. The lane's build
//! steps lease none.
//!
//! A lease is the host lock (host_lock.rs) in the file
//! `<root>/.app-simulators/<host>.<device>`, so it frees when the run's last
//! process exits, a run that dies among them.

use crate::fail;
use crate::fail::Result;
use crate::host_lock::{Access, Descriptor, Held};
use crate::places::Places;

/// What a lease is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseFor {
    /// A run that uses the device: its processes keep the lease.
    Run,
    /// A look at a device that no run uses, such as the stop that shuts it
    /// down: only its own process keeps the lease.
    Look,
}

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

/// Leases <host>'s device <device> for the run or look <what> describes
/// when no other run leases it: the lease, or the words that name the run
/// that leases it. A run's processes keep its lease.
pub fn try_take(
    places: &Places,
    host: &str,
    device: &str,
    what: &str,
    lease_for: LeaseFor,
) -> Result<std::result::Result<Lease, String>> {
    let file = places.app_simulator_lock_file(host, device);
    let descriptor = match lease_for {
        LeaseFor::Run => Descriptor::Inherited,
        LeaseFor::Look => Descriptor::Closed,
    };
    let held = match crate::host_lock::try_hold(&file, what, (Access::Exclusive, descriptor))? {
        Ok(held) => held,
        Err(holder) => return Ok(Err(holder)),
    };
    Ok(Ok(Lease {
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

/// Compares <host>'s simulator devices with the states builds last saw of
/// them, which writes each change that another process made to the host's
/// simulator log (simulator_log.rs), and then keeps what <host> keeps warm to
/// what <rule> says, reaching it with <ssh>: the number of devices booted
/// that the rule's `devices-N` gives (simulator_devices.rs), and the Gradle
/// and Kotlin daemons of builds only when a build will use them
/// (app_demand.rs). The stop holds the devices and the daemons in the host's
/// record while it acts (reservations.rs `hold_free`), which leaves the
/// daemons while a step uses or waits for them. The stop of the devices and
/// the stop of the daemons each run whether the other fails, and the errors
/// of both return.
pub fn stop_unused(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    (demand, rule): (crate::app_demand::Demand, &crate::reservations::Rule),
) -> Result<()> {
    let mut run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    let devices = keep_devices(
        places,
        host,
        crate::simulator_devices::kept_on(places, &host.name, rule)?,
        &mut run,
    );
    let daemons = if demand.gradle {
        Ok(())
    } else {
        stop_unused_daemons(places, &host.name, &mut run)
    };
    fail::both(devices, daemons)
}

/// The Gradle and Kotlin daemons' part of `stop_unused`, when no build will
/// use them. With no daemon of builds running it holds nothing: each hold
/// changes the ledger, which wakes every job that waits.
fn stop_unused_daemons(
    places: &Places,
    host: &str,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    if !crate::group_run::gradle_daemons_run(run)? {
        return Ok(());
    }
    let what = "the builds daemon's stop of unused Gradle daemons";
    let upkeep = crate::reservations::hold_free(places, host, what, &[], true)?;
    match upkeep.hold.gradle() {
        Some(_) => crate::group_run::stop_gradle_daemons(run),
        None => Ok(()),
    }
}

/// Keeps <host>'s simulator devices to <count>, the number that stay booted
/// (the first <count> of builds' devices, `builds-1` on), with <run> as for
/// `simulator::ready`: it boots each of them that is shut down, and shuts
/// down each booted device of a higher number that no run leases. A host
/// that keeps no devices has a count of 0. It reads the host's devices and
/// logs each change. It boots a device that does not exist only when the host
/// has another of builds' devices, whose type it takes. It holds nothing
/// while there is nothing to do, since each hold changes the ledger, which
/// wakes every job that waits. A run that leases a device boots it itself,
/// so the round leaves leased devices to it, and the round shuts down a
/// device above the count that a run leases when the run ends.
pub fn keep_devices(
    places: &Places,
    host: &crate::host::Host,
    count: usize,
    mut run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    let log = crate::simulator_log::Log::new(places, &host.name, "the builds daemon");
    let builds_devices: Vec<crate::simulator::Device> =
        match crate::simulator::read_devices_if_any(&mut run, &log)? {
            Some(devices) => devices
                .into_iter()
                .filter(|device| crate::simulator::device_number(&device.name).is_some())
                .collect(),
            None => Vec::new(),
        };
    let booted: Vec<usize> = builds_devices
        .iter()
        .filter(|device| device.booted)
        .filter_map(|device| crate::simulator::device_number(&device.name))
        .collect();
    let to_boot = crate::simulator_devices::to_boot(count, &booted);
    // With none of builds' devices on the host, there is no type to make one
    // of: the first run in the simulator makes it.
    if !to_boot.is_empty() && !builds_devices.is_empty() {
        boot_devices(
            places,
            host,
            &builds_devices,
            (&to_boot, count),
            &mut run,
            &log,
        )?;
    }
    shut_down_above(places, &host.name, &builds_devices, count, &mut run, &log)
}

/// Boots the devices of <wanted>, numbers of builds' devices that are shut
/// down or do not exist yet on <host>, which has <devices>, when no run
/// leases them, so the host keeps <count> booted.
fn boot_devices(
    places: &Places,
    host: &crate::host::Host,
    devices: &[crate::simulator::Device],
    (wanted, count): (&[usize], usize),
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &crate::simulator_log::Log,
) -> Result<()> {
    let names: Vec<String> = wanted
        .iter()
        .map(|number| crate::simulator::device_name(*number))
        .collect();
    let what = "the builds daemon's boot of a shut down simulator device";
    let upkeep = crate::reservations::hold_free(places, &host.name, what, &names, false)?;
    let free: Vec<String> = upkeep
        .hold
        .devices()
        .iter()
        .map(|lease| lease.device())
        .collect();
    let why =
        format!("the host keeps {count} devices booted, and the builds daemon found it shut down");
    let root = crate::simulator::BuildsRoot::of(places, host);
    for name in names.iter().filter(|name| free.contains(name)) {
        match devices.iter().find(|device| device.name == *name) {
            Some(device) => crate::simulator::boot(run, log, name, &device.udid, &why)?,
            None => {
                if let Err(unusable) = crate::simulator::ready_as_it_is(run, log, &root, name)? {
                    fail!(
                        "the host cannot run the simulator device {name}, since {}",
                        unusable.words()
                    );
                }
            }
        }
    }
    Ok(())
}

/// Shuts down the booted devices of <devices> numbered above <count> that no
/// run leases, on <host>. It holds nothing while there is none.
fn shut_down_above(
    places: &Places,
    host: &str,
    devices: &[crate::simulator::Device],
    count: usize,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &crate::simulator_log::Log,
) -> Result<()> {
    let mut unleased = Vec::new();
    for device in devices.iter().filter(|device| device.booted) {
        if holder(places, host, &device.name)?.is_none() {
            unleased.push(device);
        }
    }
    let numbers = crate::simulator_devices::to_shut_down(
        count,
        &unleased
            .iter()
            .filter_map(|device| crate::simulator::device_number(&device.name))
            .collect::<Vec<_>>(),
    );
    if numbers.is_empty() {
        return Ok(());
    }
    let chosen: Vec<&&crate::simulator::Device> = unleased
        .iter()
        .filter(|device| {
            crate::simulator::device_number(&device.name)
                .is_some_and(|number| numbers.contains(&number))
        })
        .collect();
    let names: Vec<String> = chosen.iter().map(|device| device.name.clone()).collect();
    let what = "the builds daemon's shutdown of simulator devices above the count";
    let upkeep = crate::reservations::hold_free(places, host, what, &names, false)?;
    let free: Vec<String> = upkeep
        .hold
        .devices()
        .iter()
        .map(|lease| lease.device())
        .collect();
    for device in chosen.iter().filter(|device| free.contains(&device.name)) {
        crate::simulator::shut_down(
            run,
            log,
            (&device.name, &device.udid),
            &format!("the host keeps {count} devices booted, and no run leases it"),
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
