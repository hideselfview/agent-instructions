//! The leases on a host's iOS simulator devices. builds keeps devices on a
//! host named `builds-1`, `builds-2` and on, and each Bazel test action that
//! names a simulator device type (worker_action.rs) and each `builds
//! simulator run` leases one while it runs, across repos, so two runs never
//! install their apps over each other's.
//!
//! A lease is the host lock (host_lock.rs) in the file
//! `<root>/.app-simulators/<host>.<device>`, so it frees when the run's last
//! process exits, a run that dies among them.

use crate::fail;
use crate::fail::Result;
use crate::host_lock::{Descriptor, Held};
use crate::output::note;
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

/// Leases one of this Mac's devices `builds-1` to `builds-<count>` for a run
/// <what> describes, waiting while others lease them all.
pub fn lease(places: &Places, count: usize, what: &str) -> Result<Lease> {
    if count == 0 {
        fail!("this Mac keeps no simulator devices (`builds host simulators`)");
    }
    let devices: Vec<String> = (1..=count).map(crate::simulator::device_name).collect();
    let mut change = None;
    let mut said = false;
    loop {
        let mut holder = String::new();
        for device in &devices {
            match try_take(places, crate::host::LOCAL, device, what, LeaseFor::Run)? {
                Ok(lease) => return Ok(lease),
                Err(by) => holder = by,
            }
        }
        if !said {
            note(format!(
                "waiting for a simulator device, which {holder} leases"
            ));
            said = true;
        }
        let change = match &change {
            Some(change) => change,
            None => {
                let file = places.app_simulator_lock_file(crate::host::LOCAL, &devices[0]);
                let folder = file.parent().expect("a lock file has a folder");
                change.insert(crate::lock_wake::Change::start(folder)?)
            }
        };
        for device in &devices {
            let file = places.app_simulator_lock_file(crate::host::LOCAL, device);
            change.watch_lock(&file, libc::LOCK_EX)?;
        }
        change.wait(&[], what, None)?;
    }
}

/// Leases each of <host>'s devices <devices> that no run leases, for a look
/// <what> describes, which keeps them while this process holds the leases.
pub fn take_free(
    places: &Places,
    host: &str,
    what: &str,
    devices: &[String],
) -> Result<Vec<Lease>> {
    let mut leases = Vec::new();
    for device in devices {
        if let Ok(lease) = try_take(places, host, device, what, LeaseFor::Look)? {
            leases.push(lease);
        }
    }
    Ok(leases)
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
    let held = match crate::host_lock::try_hold(&file, what, descriptor)? {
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
    crate::host_lock::holder_of(&places.app_simulator_lock_file(host, device))
}

/// Compares <host>'s simulator devices with the states builds last saw of
/// them, which writes each change that another process made to the host's
/// simulator log (simulator_log.rs), and then keeps the number of devices
/// booted that <count>, the person's, gives (simulator_devices.rs), reaching
/// <host> with <ssh>. The builds daemon runs it for each host each round.
pub fn keep_kept_devices(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    count: usize,
) -> Result<()> {
    let mut run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    keep_devices(
        places,
        host,
        if crate::host::keeps_simulators(places, &host.name)? {
            count
        } else {
            0
        },
        &mut run,
    )
}

/// Keeps <host>'s simulator devices to <count>, the number that stay booted
/// (the first <count> of builds' devices, `builds-1` on), with <run> as for
/// `simulator::ready`: it boots each of them that is shut down, and shuts
/// down each booted device of a higher number that no run leases. A host
/// that keeps no devices has a count of 0. It reads the host's devices and
/// logs each change. It boots a device that does not exist only when the host
/// has another of builds' devices, whose type it takes. It leases only the
/// devices it boots or shuts down. A run that leases a device boots it itself,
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
        crate::simulator::read_devices(&mut run, &log)?
            .into_iter()
            .filter(|device| crate::simulator::device_number(&device.name).is_some())
            .collect();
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
    let leases = take_free(places, &host.name, what, &names)?;
    let free: Vec<String> = leases.iter().map(|lease| lease.device()).collect();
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
    let leases = take_free(places, host, what, &names)?;
    let free: Vec<String> = leases.iter().map(|lease| lease.device()).collect();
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
