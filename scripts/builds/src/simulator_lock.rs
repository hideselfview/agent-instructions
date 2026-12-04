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
/// describes: the first free one, one named in <booted> before any other.
/// While every one is leased, `take` gives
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

/// What the run that leases <host>'s device <device> runs, when one that
/// still lives leases it.
pub fn holder(places: &Places, host: &str, device: &str) -> Result<Option<String>> {
    crate::host_lock::HostLock {
        file: places.app_simulator_lock_file(host, device),
        host,
        resource: "simulator device",
        descriptor: crate::host_lock::Descriptor::Inherited,
        in_order: false,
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

/// Compares <host>'s simulator devices with the states builds last saw of
/// them, which writes each change that another process made to the host's
/// simulator log (simulator_log.rs), and then stops what <host> kept warm as
/// of <now>, reaching it with <ssh>: the
/// booted devices of builds that no run has leased for `host_lock::IDLE`,
/// past as many as simulator steps wait for and past the host's last booted
/// device, which stays for `KEPT_IDLE`, and the Gradle and Kotlin daemons of
/// builds when no Gradle step runs or waits. A lease and a Gradle step touch their lock
/// file as they end (host_lock.rs `Held`), so a lock's time is its last use.
/// The stop holds each free lock while it acts, so a step that wants a device
/// or the daemons waits, and touches the lock of a device it stopped, of a
/// device that is not booted and of the daemons at <now>, so the next look at
/// each is the idle time later.
pub fn stop_idle(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    now: std::time::SystemTime,
) -> Result<()> {
    use crate::reservations::Job;
    let waiting = |job: Job| -> Result<usize> {
        Ok(crate::reservations::read(places)?
            .waiting
            .iter()
            .filter(|waiter| waiter.job == job && waiter.hosts.contains(&host.name))
            .count())
    };
    let mut run = |script: &str, what: &str| {
        crate::host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    let log = crate::simulator_log::Log::new(places, &host.name, "the builds daemon");
    if crate::simulator::read_devices_if_any(&mut run, &log)?.is_none() {
        return crate::lock::stop_idle_gradle(
            places,
            &host.name,
            now,
            waiting(Job::Gradle)?,
            &mut run,
        );
    }
    // Every device no run leases, with its last release and its lock, held
    // until the loop ends so no run leases it meanwhile.
    let mut free = Vec::new();
    let mut leased = Vec::new();
    for number in 1..=crate::simulator::most_devices(host.cores) {
        let name = device_name(number);
        let file = places.app_simulator_lock_file(&host.name, &name);
        match crate::host_lock::free_since(&file)? {
            Some((since, lock)) => free.push((name, since, file, lock)),
            None => leased.push(name),
        }
    }
    let idle = |since| crate::host_lock::is_idle(since, now, crate::host_lock::IDLE);
    if free.iter().any(|(_, since, ..)| idle(*since)) {
        let booted = crate::simulator::booted(&mut run, &log)?;
        let leased_booted = booted.iter().any(|device| leased.contains(&device.name));
        let mut warm: Vec<_> = booted
            .iter()
            .filter_map(|device| {
                let (_, since, ..) = free.iter().find(|(name, ..)| *name == device.name)?;
                Some((device, *since))
            })
            .collect();
        warm.sort_by_key(|(device, _)| crate::simulator::device_number(&device.name));
        let times: Vec<_> = warm
            .iter()
            .map(|(device, since)| (device.name.clone(), *since))
            .collect();
        let kept = kept_for_the_hour(&times, leased_booted, now);
        // The devices that queued steps will use stay warm.
        let stopping = warm
            .iter()
            .filter(|(device, since)| idle(*since) && Some(device.name.as_str()) != kept);
        let mut stopped = Vec::new();
        for (device, since) in stopping.skip(waiting(Job::Simulator)?) {
            crate::simulator::shut_down(
                &mut run,
                &log,
                (&device.name, &device.udid),
                &format!(
                    "no run has leased it since {}",
                    crate::text::local_second(
                        since
                            .duration_since(std::time::UNIX_EPOCH)
                            .expect("a lock's last release is after 1970")
                            .as_secs() as i64
                    )
                ),
            )?;
            stopped.push(device.name.as_str());
        }
        // A device that is not booted, or that this stopped, is not looked at
        // again until the idle time passes. A booted one keeps its last
        // release, which the hour for the kept device counts from.
        for (name, since, file, _lock) in &free {
            let booted_now = booted.iter().any(|device| device.name == *name);
            if idle(*since) && (!booted_now || stopped.contains(&name.as_str())) {
                crate::host_lock::touch(file, now)?;
            }
        }
    }
    crate::lock::stop_idle_gradle(places, &host.name, now, waiting(Job::Gradle)?, &mut run)
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
