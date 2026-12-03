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

/// How long a host's devices or daemons stay warm with no step to use them:
/// in bae's 1,400 gaps between one simulator step's end and the next one's
/// start in 2026-12, nine tenths are under 11 minutes.
const IDLE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The script that stops the Gradle and Kotlin daemons that a job of builds
/// started, which carry the job's reservation id in their environment: the
/// person's own daemons carry none. The brackets keep the script's own command
/// line out of its match.
fn stop_daemons_script() -> String {
    format!(
        "list=$(ps axeww -o pid=,command=) || exit 1\npids=$(printf '%s\\n' \"$list\" | awk '/[G]radleDaemon|[K]otlinCompileDaemon/ && /{}=/ {{print $1}}')\n[ -z \"$pids\" ] || kill $pids",
        crate::job_signal::VARIABLE
    )
}

/// Whether a lock released at <since> has stayed unused for `IDLE` as of
/// <now>.
fn is_idle(since: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    now.duration_since(since).is_ok_and(|unused| unused >= IDLE)
}

/// Stops what <host> kept warm for `IDLE` as of <now>, reaching it with <ssh>:
/// the booted devices of builds that no run has leased, past as many as
/// simulator steps wait for, and the Gradle and Kotlin daemons of builds when
/// no Gradle step runs or waits. A lease and a Gradle step touch their lock
/// file as they end (host_lock.rs `Held`), so a lock's time is its last use.
/// The stop holds each idle lock while it acts, so a step that wants the
/// device or the daemons waits, and touches the lock at <now>, so the next
/// look at it is `IDLE` later.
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
    let mut unused = Vec::new();
    for number in 1..=crate::simulator::device_count(host.cores) {
        let name = device_name(number);
        let file = places.app_simulator_lock_file(&host.name, &name);
        if let Some((since, lock)) = crate::host_lock::free_since(&file)?
            && is_idle(since, now)
        {
            unused.push((name, file, lock));
        }
    }
    if !unused.is_empty() {
        let mut warm = crate::simulator::booted(&mut run)?;
        warm.retain(|device| unused.iter().any(|(name, ..)| *name == device.name));
        warm.sort_by_key(|device| crate::simulator::device_number(&device.name));
        // The devices that queued steps will use stay warm.
        for device in warm.iter().skip(waiting(Job::Simulator)?) {
            crate::simulator::shut_down(&mut run, &device.udid)?;
        }
        for (_, file, _lock) in &unused {
            crate::host_lock::touch(file, now)?;
        }
    }
    let file = places.app_gradle_lock_file(&host.name);
    if let Some((since, _no_step)) = crate::host_lock::free_since(&file)?
        && is_idle(since, now)
        && waiting(Job::Gradle)? == 0
    {
        run(&stop_daemons_script(), "stopping the idle Gradle daemons")?;
        crate::host_lock::touch(&file, now)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "simulator_lock_tests.rs"]
mod tests;
