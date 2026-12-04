//! What the app builds that run or wait in the lanes' queues will use on
//! each host. The builds daemon keeps a warm thing, a booted simulator device
//! or the Gradle and Kotlin daemons, up while such a build will use it, and
//! stops it once none will (simulator_lock.rs `stop_unused`). A step that
//! starts leaves the cores that the waiting builds will need when they take a
//! checkout (`queued`, reservations.rs `start_cores`).
//!
//! A lane's build holds or waits for a ticket in the lane's queue (queue.rs),
//! and its process's command line says what it runs (app_build.rs
//! `lane_runs_picks`). A build of a lane that uses the simulator will use a
//! device when it runs test classes or shots; a build of a lane whose steps
//! use the Gradle daemons will use them. A build that holds a checkout will
//! use them on the checkout's host, and a waiting build on each host of the
//! lane's checkouts it may take. The devices of a checkout on a host that
//! keeps none are this Mac's (host.rs `keeps_simulators`).

use std::collections::BTreeMap;

use crate::fail::Result;
use crate::lane::Lane;
use crate::places::Places;

/// What the running and waiting builds will use on one host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Demand {
    /// How many builds will run a step in one of the host's devices.
    pub devices: usize,
    /// Whether a build will run a step that uses the host's Gradle daemons.
    pub gradle: bool,
}

/// What a lane's build uses of a host's warm things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uses {
    pub device: bool,
    pub gradle: bool,
}

/// The demand on each host by name; a host no build will use is absent.
pub fn read(places: &Places) -> Result<BTreeMap<String, Demand>> {
    demand_of(&all_builds(places)?, &|host| {
        crate::host::keeps_simulators(places, host)
    })
}

/// One build in a lane's queue: what it uses and the app checkouts it holds
/// or may take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneBuild {
    pub uses: Uses,
    pub checkouts: Vec<String>,
    /// Whether it waits for a checkout, holding none.
    pub waits: bool,
}

/// The builds of every repo's lanes.
fn all_builds(places: &Places) -> Result<Vec<LaneBuild>> {
    let mut builds = Vec::new();
    for repo in places.repo_folder_names()? {
        for lane in crate::repo_lanes::with_files(places, &repo)? {
            builds.extend(lane_builds(places, &repo, lane)?);
        }
    }
    Ok(builds)
}

/// How many builds wait for a checkout that they may take on each host, by
/// name; a host no waiting build may take is absent.
pub fn queued(places: &Places) -> Result<BTreeMap<String, usize>> {
    Ok(queued_of(&all_builds(places)?))
}

/// `queued` of <builds>: a waiting build counts once on each host of the
/// checkouts it may take.
pub fn queued_of(builds: &[LaneBuild]) -> BTreeMap<String, usize> {
    let mut queued: BTreeMap<String, usize> = BTreeMap::new();
    for build in builds.iter().filter(|build| build.waits) {
        let hosts: std::collections::BTreeSet<&str> = build
            .checkouts
            .iter()
            .map(|entry| crate::app_remote::host_of(entry))
            .collect();
        for host in hosts {
            *queued.entry(host.to_string()).or_default() += 1;
        }
    }
    queued
}

/// The builds of <repo>'s <lane> that hold or wait for a ticket.
fn lane_builds(places: &Places, repo: &str, lane: Lane) -> Result<Vec<LaneBuild>> {
    let platform = crate::app_platform::of(lane);
    let gradle = crate::reservations::Job::of_lane(lane) == crate::reservations::Job::Gradle;
    let queue = crate::queue::Queue::of(places, repo, lane);
    let entries = places.app_checkouts_of(repo, lane)?;
    let mut holders = BTreeMap::new();
    for entry in &entries {
        if let Some(run) =
            crate::holder_run::HolderRun::read(&places.app_lock_run_file(repo, lane, entry))?
        {
            holders.insert(run.pid, entry.clone());
        }
    }
    let mut builds = Vec::new();
    for ticket in queue.order()? {
        let Some(pid) = crate::queue::pid_of(&ticket) else {
            continue;
        };
        // A process that ended or is no lane's build uses nothing.
        let Ok(Some(argv)) = crate::procs::live_args(pid) else {
            continue;
        };
        let Some(picks) = crate::app_build::lane_runs_picks(&argv) else {
            continue;
        };
        let uses = Uses {
            device: platform.uses_simulator() && picks,
            gradle,
        };
        let held = holders.get(&pid);
        let checkouts = match held {
            Some(entry) => vec![entry.clone()],
            None => {
                let allowed = crate::queue::allowed_of(&ticket)?;
                entries
                    .iter()
                    .filter(|entry| allowed.allows(entry))
                    .cloned()
                    .collect()
            }
        };
        builds.push(LaneBuild {
            uses,
            checkouts,
            waits: held.is_none(),
        });
    }
    Ok(builds)
}

/// The demand of <builds> on each host, by name: a build counts once on each
/// host it may use, where <keeps> says whether a host keeps simulator
/// devices, and this Mac's devices serve the checkouts on one that keeps
/// none.
pub fn demand_of(
    builds: &[LaneBuild],
    keeps: &dyn Fn(&str) -> Result<bool>,
) -> Result<BTreeMap<String, Demand>> {
    let mut demand: BTreeMap<String, Demand> = BTreeMap::new();
    for build in builds {
        let mut device_hosts = std::collections::BTreeSet::new();
        let mut gradle_hosts = std::collections::BTreeSet::new();
        for entry in &build.checkouts {
            let host = crate::app_remote::host_of(entry);
            if build.uses.device {
                device_hosts.insert(if keeps(host)? {
                    host
                } else {
                    crate::host::LOCAL
                });
            }
            if build.uses.gradle {
                gradle_hosts.insert(host);
            }
        }
        for host in device_hosts {
            demand.entry(host.to_string()).or_default().devices += 1;
        }
        for host in gradle_hosts {
            demand.entry(host.to_string()).or_default().gradle = true;
        }
    }
    Ok(demand)
}

#[cfg(test)]
#[path = "lane_demand_tests.rs"]
mod tests;
