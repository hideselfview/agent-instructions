//! Choosing the checkout that a new app checkout starts from.
//!
//! A new app checkout of a lane starts from a copy-on-write clone of the
//! lane's warmest checkout on the same host (warm.rs `clone_lane`), so it
//! takes almost no new disk and its first build compiles little. The warmest
//! checkout is the one whose lock a build let go of most recently, since a
//! checkout that no build used holds nothing built. The clone is taken while
//! the caller holds the source's lock, so no app build runs there, as `builds
//! new` holds the guard of the checkout it clones.
//!
//! When every other checkout of the lane on the host is building, the new
//! checkout starts cold: it waits for no build.

use crate::app_remote::host_of;
use crate::fail::Result;
use crate::lane_size::{CheckoutLock, RepoLane, last_use, lock_checkout};
use crate::queue::Queue;

/// The entries of <used>, `(entry, when a build last let go of its lock)`,
/// that a new checkout may start from, warmest first: the ones some build
/// used, the most recently used first, and by name among equals. An entry no
/// build used holds nothing built.
pub fn rank_sources(used: &[(String, Option<i64>)]) -> Vec<String> {
    let mut warm: Vec<(i64, &str)> = used
        .iter()
        .filter_map(|(entry, last)| last.map(|last| (last, entry.as_str())))
        .collect();
    warm.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    warm.into_iter()
        .map(|(_, entry)| entry.to_string())
        .collect()
}

/// A source checkout, which this value keeps locked until it is dropped.
pub struct Source {
    pub entry: String,
    pub lock: CheckoutLock,
}

/// The lane's checkouts on <host>, other than <new_entry> when there is one,
/// warmest first.
fn ranked(at: RepoLane, host: &str, new_entry: Option<&str>) -> Result<Vec<String>> {
    let mut used = Vec::new();
    for entry in at.places.app_checkouts_of(at.repo, at.lane)? {
        if Some(entry.as_str()) != new_entry && host_of(&entry) == host {
            let last = last_use(at, &entry)?;
            used.push((entry, last));
        }
    }
    Ok(rank_sources(&used))
}

/// Does <host> have a checkout of <at>'s lane that a new checkout there starts
/// from? The caller holds the lane's queue guard or does not need the answer
/// to stay true.
pub fn has_source(at: RepoLane, host: &str) -> Result<bool> {
    Ok(!ranked(at, host, None)?.is_empty())
}

/// Locks the warmest checkout of <at>'s lane on <host>, other than
/// <new_entry>, that no build holds. None when the host has no such checkout
/// or every one is held. The lane's set is read and the locks tried under the
/// lane's queue guard, as every take of a lock is (lane_size.rs).
pub fn take_source(at: RepoLane, host: &str, new_entry: &str) -> Result<Option<Source>> {
    let _guard = Queue::of(at.places, at.repo, at.lane).guard()?;
    for entry in ranked(at, host, Some(new_entry))? {
        if let Some(lock) = lock_checkout(at.places, at.repo, at.lane, &entry)? {
            return Ok(Some(Source { entry, lock }));
        }
    }
    Ok(None)
}

#[cfg(test)]
#[path = "app_clone_tests.rs"]
mod tests;
