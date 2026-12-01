//! One app build of a commit at a time in a lane. A second `builds app-build`
//! of a commit that another app build builds in the same lane waits for that
//! build to end, holding no checkout and no place in the lane's queue, and
//! then runs what it lacks: its steps run as they would after any other
//! build of the commit, so a step and a shots run the first build did find
//! the checkout built and the shots cached, and the others run. Each build
//! keeps its own steps, record and reports, so a branch's coverage (which
//! prefixes and classes a passing build ran) stays one record per build.
//!
//! The gate is a lock on the file `<root>/.app-commits/<repo>.<lane>.<commit>`,
//! held by the build's process until the lane's build ends, so it frees when
//! the process dies. Beside it the holder writes `<file>.run`, the words that
//! name the build, for a waiter to say.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::places::Places;

/// How long a commit's file stays after a build last took its gate.
const KEPT: Duration = Duration::from_secs(7 * 24 * 3600);

/// A build's hold on its commit in its lane, until it drops.
pub struct Gate {
    /// Dropped after `drop` runs, so the lock outlasts the record.
    _lock: File,
    record: PathBuf,
}

impl Drop for Gate {
    fn drop(&mut self) {
        // Removed while the lock is still held, so a waiter never reads the
        // record of a build that has ended.
        if let Err(error) = std::fs::remove_file(&self.record)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            crate::output::note(format!(
                "could not remove {}: {error}",
                self.record.display()
            ));
        }
    }
}

/// The lock file of <repo>'s build of <commit> in <lane>.
fn gate_file(places: &Places, repo: &str, lane: Lane, commit: &str) -> PathBuf {
    places
        .root
        .join(".app-commits")
        .join(format!("{repo}.{}.{commit}", lane.word()))
}

/// Takes <repo>'s gate on <commit> in <lane> for the build <what> names,
/// waiting while another build holds it: <announce> gets the words that
/// name that build. A build waits before it joins the lane's queue, where a
/// takeover cannot reach it (lock.rs `stop`); a stop signal ends the wait
/// with an error.
pub fn take(
    places: &Places,
    repo: &str,
    lane: Lane,
    commit: &str,
    what: &str,
    announce: &dyn Fn(&str),
) -> Result<Gate> {
    let file = gate_file(places, repo, lane, commit);
    let folder = file.parent().expect("a gate file has a folder");
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    let lock = match crate::flock::try_lock_creating(&file, libc::LOCK_EX)? {
        Some(lock) => lock,
        None => {
            // The holder writes its record just after it takes the lock.
            let record = crate::host_lock::holder_file(&file);
            let other = match std::fs::read_to_string(&record) {
                Ok(text) if !text.is_empty() => text,
                Ok(_) => "another build".to_string(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    "another build".to_string()
                }
                Err(error) => fail!("reading {}: {error}", record.display()),
            };
            announce(&format!(
                "{} is being built in the {} lane by {other}: waiting for it, then running what it did not",
                &commit[..commit.len().min(12)],
                lane.word()
            ));
            crate::lock_wake::wait_for_lock(&file, &format!("another build of {commit}"), &|| {
                false
            })?
            .expect("a wait that nothing stops ends with the lock")
        }
    };
    let record = crate::host_lock::holder_file(&file);
    crate::whole_file::write(&record, what)?;
    let now = SystemTime::now();
    lock.set_modified(now)
        .context(|| format!("touching {}", file.display()))?;
    sweep(folder, &file, now);
    Ok(Gate {
        _lock: lock,
        record,
    })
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
