//! What the apps' builds that run now will use on each host. The builds
//! daemon keeps the Gradle and Kotlin daemons up while such a build will use
//! them, and stops them once none will (simulator_lock.rs `stop_unused`).
//!
//! An app's build runs on the host it picked (app_place.rs) and records it
//! while it runs (app_jobs.rs). A build of an app whose steps use the Gradle
//! daemons will use them on that host. Simulator devices have no demand: how
//! many are booted is the person's count (simulator_devices.rs).

use std::collections::BTreeMap;

use crate::app_jobs::Running;
use crate::fail::Result;
use crate::places::Places;

/// What the running builds will use on one host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Demand {
    /// Whether a build will run a step that uses the host's Gradle daemons.
    pub gradle: bool,
}

/// The demand on each host by name; a host no build will use is absent.
pub fn read(places: &Places) -> Result<BTreeMap<String, Demand>> {
    Ok(demand_of(&crate::app_jobs::running(places)?))
}

/// The demand of <running> on each host, by name.
pub fn demand_of(running: &[Running]) -> BTreeMap<String, Demand> {
    let mut demand: BTreeMap<String, Demand> = BTreeMap::new();
    for build in running {
        if crate::reservations::Job::of_lane(build.lane) == crate::reservations::Job::Gradle {
            demand.entry(build.host.clone()).or_default().gradle = true;
        }
    }
    demand
}

#[cfg(test)]
#[path = "app_demand_tests.rs"]
mod tests;
