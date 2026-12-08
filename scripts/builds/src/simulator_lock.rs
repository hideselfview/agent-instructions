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
//! process exits, a run that dies among them. A run's lease sets the file's
//! modification time when the run takes it and when it lets it go, so the
//! time says when a run last used the device (`idle_since`).

use std::path::PathBuf;
use std::time::SystemTime;

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_lock::{Access, Descriptor, Held};
use crate::output::note;
use crate::places::Places;

/// What a lease is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseFor {
    /// A run that uses the device: its processes keep the lease, and its
    /// start and end mark the device's last use.
    Run,
    /// A look at a device that no run uses, such as the stop that shuts it
    /// down: only its own process keeps the lease, and the device's last use
    /// stays as it was.
    Look,
}

/// A lease on one of a host's simulator devices, held until it drops.
pub struct Lease {
    _held: Held,
    device: String,
    /// The lease's file, whose time a run's lease sets as it ends; None for
    /// a look.
    marks: Option<PathBuf>,
}

impl Lease {
    /// The name of the leased device: `builds-2`.
    pub fn device(&self) -> String {
        self.device.clone()
    }
}

impl Drop for Lease {
    /// A run's lease marks the end of the device's use, while it still
    /// holds the lock.
    fn drop(&mut self) {
        if let Some(file) = &self.marks
            && let Err(error) = mark_use(file)
        {
            note(format!(
                "builds could not mark the end of a run's use of the simulator device {}, so it may count as idle since the run began: {}",
                self.device,
                error.text()
            ));
        }
    }
}

/// Sets the time of the lease file <file> to now.
fn mark_use(file: &std::path::Path) -> Result<()> {
    std::fs::File::options()
        .write(true)
        .open(file)
        .and_then(|opened| opened.set_modified(SystemTime::now()))
        .context(|| format!("setting the time of {}", file.display()))
}

/// Leases <host>'s device <device> for the run or look <what> describes
/// when no other run leases it: the lease, or the words that name the run
/// that leases it. A run's processes keep its lease, and a run's lease
/// marks the device's use as it starts and as it ends.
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
    let marks = (lease_for == LeaseFor::Run).then_some(file);
    if let Some(file) = &marks {
        mark_use(file)?;
    }
    Ok(Ok(Lease {
        _held: held,
        device: device.to_string(),
        marks,
    }))
}

/// When a run last used <host>'s device <device>: when the last run that
/// leased it began or ended, whichever came later. None when builds has no
/// lease file for the device.
pub fn idle_since(places: &Places, host: &str, device: &str) -> Result<Option<SystemTime>> {
    let file = places.app_simulator_lock_file(host, device);
    match std::fs::metadata(&file).and_then(|metadata| metadata.modified()) {
        Ok(at) => Ok(Some(at)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => fail!("reading the time of {}: {error}", file.display()),
    }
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
/// builds past as many as <demand> counts builds that will use one there,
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
    (demand, rule): (crate::lane_demand::Demand, &crate::reservations::Rule),
) -> Result<()> {
    let mut run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    let kept = if stops_idle_devices(&host.name) {
        0
    } else {
        rule.devices_booted
    };
    let devices = stop_unused_devices(
        places,
        &host.name,
        (demand.devices, kept),
        stops_idle_devices(&host.name),
        &mut run,
    );
    let daemons = if demand.gradle {
        Ok(())
    } else {
        stop_unused_daemons(places, &host.name, &mut run)
    };
    fail::both(devices, daemons)
}

/// Whether the stop shuts down the idle devices of <host>: every host's but
/// this Mac's. This Mac keeps its devices booted, and shuts one down only for
/// a waiting job's memory when the rule says so (reservations.rs
/// `HostNow::devices_to_shut_down`), so no count or idle rule decides there;
/// the round still reads its devices, logs each change, and boots the first
/// `Rule::devices_booted` of them it finds shut down (`boot_shut_down`).
pub fn stops_idle_devices(host: &str) -> bool {
    host != crate::host::LOCAL
}

/// Shuts down the idle device that a waiting job has builds shut down to
/// make room for itself (reservations.rs `ShutDown`), on <host>, reached
/// with <ssh>, writing the change and why to the host's simulator log for
/// the job. A device that another process shut down meanwhile stays as it
/// is.
pub fn shut_down_idle(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    shut: &crate::reservations::ShutDown,
) -> Result<()> {
    let mut run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    let log = crate::simulator_log::Log::new(places, &host.name, &shut.by);
    let booted = crate::simulator::booted(&mut run, &log)?;
    match booted.iter().find(|device| device.name == shut.device) {
        Some(device) => {
            crate::simulator::shut_down(&mut run, &log, (&device.name, &device.udid), &shut.why)
        }
        None => Ok(()),
    }
}

/// The Gradle and Kotlin daemons' part of `stop_unused`, when no build will
/// use them. With no daemon of builds running it holds nothing: each hold
/// changes the ledger, which wakes every job that waits.
fn stop_unused_daemons(
    places: &Places,
    host: &str,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    if !crate::lock::gradle_daemons_run(run)? {
        return Ok(());
    }
    let what = "the builds daemon's stop of unused Gradle daemons";
    let upkeep = crate::reservations::hold_free(places, host, what, &[], true)?;
    match upkeep.hold.gradle() {
        Some(_) => crate::lock::stop_gradle_daemons(run),
        None => Ok(()),
    }
}

/// Boots the first <kept> devices of <host> among <devices> (`builds-1` on)
/// that are shut down, as the round finds them (at the daemon's start, and
/// whenever another process shuts one down), so this Mac keeps them booted. A
/// device a run leases is left to that run, which boots it when it finds it
/// shut down. With none shut down it holds nothing: each hold changes the
/// ledger, which wakes every job that waits.
fn boot_shut_down(
    places: &Places,
    host: &str,
    (devices, kept): (&[crate::simulator::Device], usize),
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &crate::simulator_log::Log,
) -> Result<()> {
    let shut: Vec<&crate::simulator::Device> = devices
        .iter()
        .filter(|device| {
            !device.booted
                && crate::simulator::device_number(&device.name)
                    .is_some_and(|number| number <= kept)
        })
        .collect();
    if shut.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = shut.iter().map(|device| device.name.clone()).collect();
    let what = "the builds daemon's boot of shut down simulator devices";
    let upkeep = crate::reservations::hold_free(places, host, what, &names, false)?;
    let free: Vec<String> = upkeep
        .hold
        .devices()
        .iter()
        .map(|lease| lease.device())
        .collect();
    let mut failures = Vec::new();
    for device in shut.iter().filter(|device| free.contains(&device.name)) {
        if let Err(error) = crate::simulator::boot(
            run,
            log,
            &device.name,
            &device.udid,
            "the rule keeps it booted, and the builds daemon found it shut down",
        ) {
            failures.push(error.text());
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        fail!("{}", failures.join("; "))
    }
}

/// The simulator devices' part of `stop_unused`, where <wanted> builds will
/// use a device on <host>. It reads the host's devices and logs each change
/// whether or not <stopping> is set, and shuts devices down only when it is.
/// With no more of builds' devices booted than <wanted>, it shuts none down
/// (`to_stop`), so it holds nothing: each hold changes the ledger, which
/// wakes every job that waits.
fn stop_unused_devices(
    places: &Places,
    host: &str,
    (wanted, kept): (usize, usize),
    stopping: bool,
    mut run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<()> {
    let what = "the builds daemon's stop of unused simulator devices";
    let log = crate::simulator_log::Log::new(places, host, "the builds daemon");
    let builds_devices: Vec<crate::simulator::Device> =
        match crate::simulator::read_devices_if_any(&mut run, &log)? {
            Some(devices) => devices
                .into_iter()
                .filter(|device| crate::simulator::device_number(&device.name).is_some())
                .collect(),
            None => Vec::new(),
        };
    if !stopping {
        return boot_shut_down(places, host, (&builds_devices, kept), &mut run, &log);
    }
    if builds_devices.iter().filter(|device| device.booted).count() <= wanted {
        return Ok(());
    }
    let names: Vec<String> = builds_devices
        .into_iter()
        .map(|device| device.name)
        .collect();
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
