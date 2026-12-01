//! One app build of a commit at a time in a lane. A second `builds app-build`
//! of a commit that another app build builds in the same lane waits for that
//! build to end, holding no checkout and no place in the lane's queue, and
//! then runs what it lacks: its own steps, where a shots run for a prefix the
//! first build ran finds the shots cached. Each build keeps its own steps,
//! record and reports, so a branch's coverage (which prefixes and classes a
//! passing build ran) stays one record per build.
//!
//! The gate is a host lock (host_lock.rs) on the file
//! `<root>/.app-commits/<repo>.<lane>.<commit>`, with a descriptor that
//! closes in the build's step processes, so it frees when the build's own
//! process ends and a process the build leaves behind keeps nothing. A waiter
//! names the holder from its record, while the holder's process lives.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::fail::{Context, Result};
use crate::host_lock::{Access, Descriptor, HostLock};
use crate::lane::Lane;
use crate::places::Places;

/// How long a commit's file stays after a build last took its gate.
const KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

/// A build's hold on its commit in its lane, until it drops.
pub type Gate = crate::host_lock::Held;

/// The lock file of <repo>'s build of <commit> in <lane>.
fn gate_file(places: &Places, repo: &str, lane: Lane, commit: &str) -> PathBuf {
    places
        .root
        .join(".app-commits")
        .join(format!("{repo}.{}.{commit}", lane.word()))
}

/// Takes <repo>'s gate on <commit> in <lane> for the build <what> names,
/// waiting while another build holds it: <announce> gets the words that
/// name that build, if it still lives. A build waits before it joins the
/// lane's queue, where a takeover cannot reach it (lock.rs `stop`), so
/// nothing stops the wait.
pub fn take(
    places: &Places,
    repo: &str,
    lane: Lane,
    commit: &str,
    what: &str,
    announce: &dyn Fn(&str),
) -> Result<Gate> {
    let file = gate_file(places, repo, lane, commit);
    let host = format!("{repo} {}", &commit[..commit.len().min(12)]);
    let resource = format!("{} build", lane.word());
    let lock = HostLock {
        file: file.clone(),
        host: &host,
        resource: &resource,
        descriptor: Descriptor::Closed,
    };
    let gate = lock
        .take(
            what,
            Access::Exclusive,
            &|words| {
                announce(&format!("{words}, then running what it did not"));
            },
            &|| false,
        )?
        .expect("a wait that nothing stops ends with the lock");
    let now = SystemTime::now();
    File::options()
        .write(true)
        .open(&file)
        .and_then(|lock_file| lock_file.set_modified(now))
        .context(|| format!("touching {}", file.display()))?;
    let folder = file.parent().expect("a gate file has a folder");
    sweep(folder, &file, now);
    Ok(gate)
}

/// Deletes the files in <folder> other than <kept> that no build took the
/// gate of for a week before <now>, with their records: no build waits on one.
fn sweep(folder: &Path, kept: &Path, now: SystemTime) {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => {
            crate::output::note(format!("could not list {}: {error}", folder.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                crate::output::note(format!("could not list {}: {error}", folder.display()));
                continue;
            }
        };
        let path = entry.path();
        let modified = match entry.metadata().and_then(|meta| meta.modified()) {
            Ok(modified) => modified,
            Err(error) => {
                crate::output::note(format!("could not read {}: {error}", path.display()));
                continue;
            }
        };
        let old = now.duration_since(modified).is_ok_and(|age| age > KEPT);
        if path != kept
            && old
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            crate::output::note(format!("could not remove {}: {error}", path.display()));
        }
    }
}

#[cfg(test)]
#[path = "commit_gate_tests.rs"]
mod tests;
