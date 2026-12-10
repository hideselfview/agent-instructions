//! One app build of a branch, and one of a commit, at a time for each app. A
//! second `builds app-build` of a branch that another app build builds for
//! the same app, at the same commit or another, or of a commit that another
//! app build builds for it, waits for that build to end, holding nothing, and
//! then builds its own commit. A build of the same commit finds the stored
//! steps kept and the shots cached for what the first build ran, and runs
//! the rest. Each build keeps its own steps, record
//! and reports, so a branch's coverage (which prefixes and classes a passing
//! build ran) stays one record per build.
//!
//! A gate is a host lock (host_lock.rs) on a file in `<root>/.app-commits`,
//! with a descriptor that closes in the build's step processes, so it frees
//! when the build's own process ends and a process the build leaves behind
//! keeps nothing. A waiter names the holder from its record, while the
//! holder's process lives.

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

/// What a gate keeps to one build at a time: a commit, or a branch.
#[derive(Clone, Copy)]
pub enum Of<'a> {
    /// Builds of one commit.
    Commit(&'a str),
    /// Builds of one branch, whatever commit each builds.
    Branch(&'a str),
}

impl Of<'_> {
    /// The lock file of <repo>'s builds of this in <lane>. A branch's name
    /// has no `/` or `%` in the file name, so two names never share a file.
    fn file(self, places: &Places, repo: &str, lane: Lane) -> PathBuf {
        let name = match self {
            Of::Commit(commit) => commit.to_string(),
            Of::Branch(branch) => {
                let encoded: String = branch
                    .chars()
                    .map(|c| match c {
                        'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => c.to_string(),
                        _ => format!("%{:02X}", c as u32),
                    })
                    .collect();
                format!("branch.{encoded}")
            }
        };
        places
            .root
            .join(".app-commits")
            .join(format!("{repo}.{}.{name}", lane.word()))
    }

    /// What the gate's words call the thing: "bae 9f3e15cb3d" or "bae
    /// artwork-set".
    fn named(self, repo: &str) -> String {
        match self {
            Of::Commit(commit) => format!("{repo} {}", &commit[..commit.len().min(12)]),
            Of::Branch(branch) => format!("{repo} {branch}"),
        }
    }

    /// What the waiting build does once it has the gate.
    fn then(self) -> &'static str {
        match self {
            Of::Commit(_) => "then running what it did not",
            Of::Branch(_) => "then building its own commit",
        }
    }
}

/// Takes <repo>'s gate on <of> for <lane> for the build <what> names,
/// waiting while another build holds it: <announce> gets the words that
/// name that build, if it still lives.
pub fn take(
    places: &Places,
    repo: &str,
    lane: Lane,
    of: Of,
    what: &str,
    announce: &dyn Fn(&str),
) -> Result<Gate> {
    let file = of.file(places, repo, lane);
    let host = of.named(repo);
    let resource = format!("{} build", lane.word());
    let lock = HostLock {
        file: file.clone(),
        host: &host,
        resource: &resource,
        descriptor: Descriptor::Closed,
    };
    let gate = lock.take(what, Access::Exclusive, &|words| {
        announce(&format!("{words}, {}", of.then()))
    })?;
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

/// Takes <repo>'s gate on the branch <branch> for <lane> at once, for the
/// work <what> names, when no build holds it: the gate, or the words that
/// name the build that holds it. A holder keeps every build of the branch
/// out, so the worktree of a build that runs is never rebased.
pub fn try_take_branch(
    places: &Places,
    repo: &str,
    lane: Lane,
    branch: &str,
    what: &str,
) -> Result<std::result::Result<Gate, String>> {
    crate::host_lock::try_hold(
        &Of::Branch(branch).file(places, repo, lane),
        what,
        (Access::Exclusive, Descriptor::Closed),
    )
}

/// `try_take_branch` for the commit <commit>: builds of the commit, whatever
/// ref each was asked for.
pub fn try_take_commit(
    places: &Places,
    repo: &str,
    lane: Lane,
    commit: &str,
    what: &str,
) -> Result<std::result::Result<Gate, String>> {
    crate::host_lock::try_hold(
        &Of::Commit(commit).file(places, repo, lane),
        what,
        (Access::Exclusive, Descriptor::Closed),
    )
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
