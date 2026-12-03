//! The other hosts' load: each host builds can run a job on besides this Mac,
//! with its cores and the load averages it said when asked (the dashboard
//! draws them as it draws this Mac's). The daemon asks on a clock of its own:
//! asking a host takes an ssh round trip, and a host that does not answer
//! takes ten seconds to give up.

use serde::Serialize;

use crate::fail::Result;
use crate::host::{self, Ssh};
use crate::places::Places;

/// One host's load card.
#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct HostPage {
    pub name: String,
    pub cores: u32,
    /// The 1, 5 and 15-minute load averages; None when the host did not
    /// answer.
    pub load: Option<[f64; 3]>,
    /// (seconds since 1970, 1-minute load) for the last ten minutes. The
    /// daemon fills it as it asks; `read` leaves it empty.
    pub history: Vec<(i64, f64)>,
    /// What went wrong asking, when the host did not answer.
    pub unreachable: Option<String>,
    /// What git printed when it failed on a host that answered: the host
    /// refuses every job.
    pub refuses: Option<String>,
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
/// file as they end (host_lock.rs `Held`), so a lock's time is its last use,
/// and a stop touches it again: the next look at the same idle lock is `IDLE`
/// later. A device stays leased while it shuts down, so a step that wants it
/// waits, and the Gradle lock stays held while the daemons stop.
pub fn stop_idle(
    places: &Places,
    ssh: &Ssh,
    host: &host::Host,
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
    let run = |script: &str, what: &str| {
        host::output_at(ssh, host, script, what).map_err(crate::fail::Fail::Message)
    };
    let mut unused = Vec::new();
    for number in 1..=crate::simulator::device_count(host.cores) {
        let name = crate::simulator::device_name(number);
        if let Some(since) = crate::simulator_lock::free_since(places, &host.name, &name)?
            && is_idle(since, now)
        {
            unused.push(name);
        }
    }
    if !unused.is_empty() {
        let listed = crate::simulator::devices(&run(
            crate::simulator::DEVICES,
            "reading the host's simulator devices",
        )?)?;
        let mut booted: Vec<_> = listed
            .iter()
            .filter(|device| device.booted && unused.contains(&device.name))
            .collect();
        booted.sort_by_key(|device| crate::simulator::device_number(&device.name));
        // The devices that queued steps will use stay warm.
        let stay = waiting(Job::Simulator)?;
        for name in &unused {
            let lease = match crate::simulator_lock::try_take(
                places,
                &host.name,
                name,
                "the stop of an idle warm device",
            )? {
                Ok(lease) => lease,
                Err(holder) => {
                    crate::output::note(format!(
                        "{name} stays booted on {}: {holder} leases it",
                        host.name
                    ));
                    continue;
                }
            };
            if let Some(at) = booted.iter().position(|device| device.name == *name)
                && at >= stay
            {
                crate::simulator::shut_down(
                    &mut |script, what| run(script, what),
                    &booted[at].udid,
                )?;
            }
            drop(lease);
        }
    }
    let file = places.app_gradle_lock_file(&host.name);
    if let Some((since, _no_step)) = crate::host_lock::free_since(&file)?
        && is_idle(since, now)
        && waiting(Job::Gradle)? == 0
    {
        run(&stop_daemons_script(), "stopping the idle Gradle daemons")?;
        crate::host_lock::touch(&file)?;
    }
    Ok(())
}

/// Asks every host besides this Mac about itself.
pub fn read(places: &Places, ssh: &Ssh) -> Result<Vec<HostPage>> {
    let others = host::all(places)?
        .into_iter()
        .filter(|host| host.target.is_some())
        .collect();
    Ok(host::probe_all(places, ssh, others)
        .into_iter()
        .map(|(host, probe)| HostPage {
            load: probe.as_ref().ok().map(|probe| probe.load),
            history: Vec::new(),
            unreachable: probe.as_ref().err().cloned(),
            refuses: probe
                .as_ref()
                .ok()
                .and_then(|probe| probe.git_fails.clone()),
            name: host.name,
            cores: host.cores,
        })
        .collect())
}

#[cfg(test)]
#[path = "hosts_tests.rs"]
mod tests;
