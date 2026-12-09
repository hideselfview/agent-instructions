//! What the app builds that run or wait in the lanes' queues will use on
//! each host. The builds daemon keeps the Gradle and Kotlin daemons up while
//! such a build will use them, and stops them once none will
//! (simulator_lock.rs `stop_unused`). A step that starts leaves the cores
//! that the waiting builds will need when they take a checkout: the cores the
//! first step of each books, which the build records when it starts to wait
//! (`queued`, reservations.rs `start_cores`).
//!
//! A lane's build holds or waits for a ticket in the lane's queue (queue.rs),
//! and its process's command line says it is a lane's build (app_build.rs
//! `lane_requested`). A build of a lane whose steps use the Gradle daemons
//! will use them. A build that holds a checkout will use them on the
//! checkout's host, and a waiting build on each host of the lane's checkouts
//! it may take. Simulator devices have no count: how many are booted follows
//! the jobs that wait for one (device_line.rs).

use std::collections::BTreeMap;

use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use crate::places::Places;

/// What the running and waiting builds will use on one host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Demand {
    /// Whether a build will run a step that uses the host's Gradle daemons.
    pub gradle: bool,
}

/// What a lane's build uses of a host's warm things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Uses {
    pub gradle: bool,
}

/// The demand on each host by name; a host no build will use is absent.
pub fn read(places: &Places) -> Result<BTreeMap<String, Demand>> {
    Ok(demand_of(&all_builds(places)?))
}

/// One build in a lane's queue: what it uses and the app checkouts it holds
/// or may take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneBuild {
    pub uses: Uses,
    pub checkouts: Vec<String>,
    /// For a build that waits for a checkout, holding none, the cores its
    /// first step books (queue.rs `cores_of`); None for one that holds a
    /// checkout.
    pub waits: Option<u32>,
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

/// The cores that the first step of each build that waits for a checkout
/// books, on each host of a checkout it may take, by the host's name; a host
/// no waiting build may take is absent.
pub fn queued(places: &Places) -> Result<BTreeMap<String, Vec<u32>>> {
    Ok(queued_of(&all_builds(places)?))
}

/// `queued` of <builds>: a waiting build counts once on each host of the
/// checkouts it may take.
pub fn queued_of(builds: &[LaneBuild]) -> BTreeMap<String, Vec<u32>> {
    let mut queued: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    for build in builds {
        let Some(cores) = build.waits else {
            continue;
        };
        let hosts: std::collections::BTreeSet<&str> = build
            .checkouts
            .iter()
            .map(|entry| crate::app_remote::host_of(entry))
            .collect();
        for host in hosts {
            queued.entry(host.to_string()).or_default().push(cores);
        }
    }
    queued
}

/// The builds of <repo>'s <lane>: each build that holds one of the lane's
/// checkouts, each that waits in the lane's queue, and each that waits for
/// the checkout its agent owns, which takes no ticket (lock.rs `acquire`).
fn lane_builds(places: &Places, repo: &str, lane: Lane) -> Result<Vec<LaneBuild>> {
    let gradle = crate::reservations::Job::of_lane(lane) == crate::reservations::Job::Gradle;
    let queue = crate::queue::Queue::of(places, repo, lane);
    let entries = places.app_checkouts_of(repo, lane)?;
    // Each build's process, with the checkouts it holds or may take and,
    // for one that waits, the cores its first step books.
    let mut found: BTreeMap<i32, (Vec<String>, Option<u32>)> = BTreeMap::new();
    for entry in &entries {
        if let Some(run) =
            crate::holder_run::HolderRun::read(&places.app_lock_run_file(repo, lane, entry))?
        {
            found.insert(run.pid, (vec![entry.clone()], None));
        }
    }
    for ticket in queue.order()? {
        let Some(pid) = crate::queue::pid_of(&ticket) else {
            fail!(
                "{ticket} in {repo}'s {} queue is no ticket of this builds: its name does not start with a process",
                lane.word()
            );
        };
        if found.contains_key(&pid) {
            continue;
        }
        let allowed = crate::queue::allowed_of(&ticket)?;
        let cores = crate::queue::cores_of(&ticket)?;
        let may_take = entries
            .iter()
            .filter(|entry| allowed.allows(entry))
            .cloned()
            .collect();
        found.insert(pid, (may_take, Some(cores)));
    }
    for waiter in queue.owned_waits()? {
        found
            .entry(waiter.pid)
            .or_insert((vec![waiter.checkout], Some(waiter.cores)));
    }
    let mut builds = Vec::new();
    for (pid, (checkouts, waits)) in found {
        // A process that ended uses nothing, and neither does one that took
        // an ended build's pid and is no lane's build.
        let argv = match crate::procs::live_args(pid) {
            Ok(Some(argv)) => argv,
            Ok(None) => continue,
            Err(error) => fail!("{error}"),
        };
        if crate::app_build::lane_requested(&argv).is_none() {
            continue;
        }
        builds.push(LaneBuild {
            uses: Uses { gradle },
            checkouts,
            waits,
        });
    }
    Ok(builds)
}

/// The demand of <builds> on each host, by name: a build counts once on each
/// host it may use.
pub fn demand_of(builds: &[LaneBuild]) -> BTreeMap<String, Demand> {
    let mut demand: BTreeMap<String, Demand> = BTreeMap::new();
    for build in builds.iter().filter(|build| build.uses.gradle) {
        for host in build
            .checkouts
            .iter()
            .map(|entry| crate::app_remote::host_of(entry))
            .collect::<std::collections::BTreeSet<_>>()
        {
            demand.entry(host.to_string()).or_default().gradle = true;
        }
    }
    demand
}

#[cfg(test)]
#[path = "lane_demand_tests.rs"]
mod tests;
