//! The exclusive lock on one of a host's iOS simulator devices
//! (simulator_lock.rs), which every repo's runs share: a file on the build
//! volume. For a run, the descriptor stays open in every process the run
//! starts, so the lock lasts as long as those processes do, and frees when
//! they die. For a look at a device, it closes in those processes, so the lock
//! frees when the looking process ends (`Descriptor`). The holder writes what
//! it runs to `<lock file>.run` beside the lock file, for a waiter to name.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;

/// Whether a lock's descriptor stays open in the processes a step starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descriptor {
    /// The descriptor stays open in every process the step starts, so the
    /// lock lasts as long as those processes do: for a resource they use.
    Inherited,
    /// The descriptor closes in the processes a step starts, so the lock
    /// frees when the holder's own process ends: for a lock on the build
    /// itself, which a process the build leaves behind must not keep.
    Closed,
}

/// What the run that holds a lock runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Holder {
    pid: i32,
    /// "<repo>'s <checkout>, step <step>".
    what: String,
}

/// A host's lock, held until this value drops.
pub struct Held {
    /// Dropped after `drop` runs, so the lock outlasts the run file.
    _lock: File,
    run_file: PathBuf,
}

impl Drop for Held {
    fn drop(&mut self) {
        // Removed while the lock is still held, so a waiter never reads the
        // record of a run that has ended.
        if let Err(error) = std::fs::remove_file(&self.run_file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            note(format!(
                "could not remove {}, so a waiting run may name a run that ended: {error}",
                self.run_file.display()
            ));
        }
    }
}

/// Takes the lock file <file> for the run <what> describes, passing it to the
/// run's processes as <descriptor> says, when no run holds it: the held lock,
/// or the words that name the run that holds it.
pub fn try_hold(
    file: &Path,
    what: &str,
    descriptor: Descriptor,
) -> Result<std::result::Result<Held, String>> {
    create_folder_of(file)?;
    match crate::flock::try_lock_creating(file, libc::LOCK_EX)? {
        Some(lock) => Ok(Ok(hold(file, lock, what, descriptor)?)),
        None => Ok(Err(
            holder_of(file)?.unwrap_or_else(|| "another run".to_string())
        )),
    }
}

/// Creates the folder of the lock file <file>.
pub fn create_folder_of(file: &Path) -> Result<()> {
    let dir = file.parent().expect("a lock file has a folder");
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))
}

/// The holder record of the lock file <file>: `<file>.run`.
fn holder_file(file: &Path) -> PathBuf {
    let mut name = file.file_name().expect("a lock file has a name").to_owned();
    name.push(".run");
    file.with_file_name(name)
}

/// What the run holding the lock file <file> runs, when there
/// is one that still lives.
pub fn holder_of(file: &Path) -> Result<Option<String>> {
    holder_in(&holder_file(file))
}

/// <lock>, the lock file <file> locked, held for the run <what> describes:
/// passed to the run's processes when <descriptor> says so, and named in the
/// holder record.
fn hold(file: &Path, lock: File, what: &str, descriptor: Descriptor) -> Result<Held> {
    if descriptor == Descriptor::Inherited
        && let Err(error) = crate::flock::inherit(lock.as_raw_fd())
    {
        // Keep the resource locked while the run's processes still use it.
        fail!(
            "Builds could not pass the lock at {} to the run: {error}",
            file.display()
        );
    }
    let held = Held {
        _lock: lock,
        run_file: holder_file(file),
    };
    let holder = Holder {
        pid: std::process::id() as i32,
        what: what.to_string(),
    };
    crate::whole_file::write(
        &held.run_file,
        serde_json::to_vec(&holder).expect("a holder serializes"),
    )?;
    Ok(held)
}

/// What the run whose holder record is <file> runs, when there is one that
/// still lives.
fn holder_in(file: &Path) -> Result<Option<String>> {
    let text = match std::fs::read(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let holder: Holder = match serde_json::from_slice(&text) {
        Ok(holder) => holder,
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    Ok(crate::procs::runs(holder.pid).then_some(holder.what))
}
