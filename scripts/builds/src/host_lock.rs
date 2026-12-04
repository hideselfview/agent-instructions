//! A lock on a resource of one host that every repo's builds share: its
//! windows and displays (window_lock.rs) or one of its iOS simulator devices
//! (simulator_lock.rs), or one build of a commit (commit_gate.rs). The lock is
//! a file in the build volume's root. For a resource, the descriptor stays
//! open in every process the step starts, so the lock lasts as long as the
//! step's processes do, and frees when they die. For a build, the descriptor
//! closes in those processes, so the lock frees when the build's own process
//! ends (`Descriptor`). An exclusive
//! holder writes what it runs to `<lock file>.run` beside the lock file, for
//! a waiter to name.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;

/// How a step uses a host's resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// A step that uses the resource beside others: a window capture on the
    /// harness's shared display.
    Shared,
    /// A step that uses the resource alone.
    Exclusive,
}

impl Access {
    /// The flock mode that takes the lock with this access.
    pub fn mode(self) -> libc::c_int {
        match self {
            Access::Shared => libc::LOCK_SH,
            Access::Exclusive => libc::LOCK_EX,
        }
    }
}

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

/// One host's lock on one resource.
pub struct HostLock<'a> {
    /// The lock file: `<root>/<folder>/<host>`.
    pub file: PathBuf,
    pub host: &'a str,
    /// What the lock guards, after the host's name: "display".
    pub resource: &'a str,
    pub descriptor: Descriptor,
}

/// What the run that holds a lock runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Holder {
    pid: i32,
    /// "<repo>'s <checkout>, step <step>".
    what: String,
}

/// What a lock's release records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// The release is the resource's last use, which the lock file's time
    /// records (`free_since`): a step's.
    Used,
    /// The holder only looked at the resource, and the file keeps the time
    /// of its last use: the stop of idle devices and daemons.
    Looked,
}

/// A host's lock, held until this value drops.
pub struct Held {
    /// Dropped after `drop` runs, so the lock outlasts the run file.
    _lock: File,
    run_file: Option<PathBuf>,
    /// The lock file, which `drop` touches (`free_since`) for a release of
    /// `Release::Used`.
    file: PathBuf,
    release: Release,
}

impl Held {
    /// When the resource was last used: the time of the lock file, which
    /// each release of `Release::Used` records.
    pub fn last_used(&self) -> Result<std::time::SystemTime> {
        std::fs::metadata(&self.file)
            .and_then(|data| data.modified())
            .context(|| format!("reading when {} was last held", self.file.display()))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.release == Release::Used
            && let Err(error) = touch(&self.file, std::time::SystemTime::now())
        {
            note(error.text());
        }
        // Removed while the lock is still held, so a waiter never reads the
        // record of a run that has ended.
        if let Some(run_file) = &self.run_file
            && let Err(error) = std::fs::remove_file(run_file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            note(format!(
                "could not remove {}, so a waiting run may name a run that ended: {error}",
                run_file.display()
            ));
        }
    }
}

impl HostLock<'_> {
    /// What the run holding the lock exclusively runs, when there is one that
    /// still lives.
    pub fn holder(&self) -> Result<Option<String>> {
        holder_of(&self.file)
    }

    /// Takes the lock with <access> for the step <what> describes. While
    /// another run holds it, `take` gives <announce> the words that name that
    /// run, then waits for the lock to free. Returns None when <stopped> says
    /// a takeover stopped this build while it waited.
    pub fn take(
        &self,
        what: &str,
        access: Access,
        announce: &dyn Fn(&str),
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<Held>> {
        let file = &self.file;
        create_folder_of(file)?;
        let mode = access.mode();
        let held_by = format!("{}'s {}", self.host, self.resource);
        let lock = match crate::flock::try_lock_creating(file, mode)? {
            Some(lock) => lock,
            None => {
                self.announce_holder(&held_by, announce)?;
                match crate::lock_wake::wait_for_lock_mode(file, &held_by, stopped, mode)? {
                    Some(lock) => lock,
                    None => return Ok(None),
                }
            }
        };
        hold(file, lock, what, (access, self.descriptor, Release::Used)).map(Some)
    }

    /// Tells <announce> which run holds the lock.
    fn announce_holder(&self, held_by: &str, announce: &dyn Fn(&str)) -> Result<()> {
        let other = self.holder()?.unwrap_or_else(|| "another run".to_string());
        announce(&format!("waiting for {other} to release {held_by}"));
        Ok(())
    }
}

/// Takes the lock file <file> with <access> for the step <what> describes,
/// passing it to the step's processes as <descriptor> says and recording
/// its release as <release> says, when no run holds it in a way that
/// excludes <access>: the held lock, or the words that name the run that
/// holds it.
pub fn try_hold(
    file: &Path,
    what: &str,
    (access, descriptor, release): (Access, Descriptor, Release),
) -> Result<std::result::Result<Held, String>> {
    create_folder_of(file)?;
    let mode = access.mode();
    match crate::flock::try_lock_creating(file, mode)? {
        Some(lock) => Ok(Ok(hold(file, lock, what, (access, descriptor, release))?)),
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

/// Records that a run released the lock file <file> at <at>.
pub fn touch(file: &Path, at: std::time::SystemTime) -> Result<()> {
    std::fs::File::options()
        .write(true)
        .open(file)
        .and_then(|open| open.set_modified(at))
        .context(|| format!("recording the release of {}", file.display()))
}

/// How long a host's devices or daemons stay warm with no step to use them:
/// in bae's 1,400 gaps between one simulator step's end and the next one's
/// start in 2026-12, nine tenths are under 11 minutes.
pub const IDLE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Whether a lock released at <since> has stayed unused for <after> as of
/// <now>.
pub fn is_idle(
    since: std::time::SystemTime,
    now: std::time::SystemTime,
    after: std::time::Duration,
) -> bool {
    now.duration_since(since)
        .is_ok_and(|unused| unused >= after)
}

/// The holder record of the lock file <file>: `<file>.run`.
fn holder_file(file: &Path) -> PathBuf {
    let mut name = file.file_name().expect("a lock file has a name").to_owned();
    name.push(".run");
    file.with_file_name(name)
}

/// What the run holding the lock file <file> exclusively runs, when there
/// is one that still lives.
fn holder_of(file: &Path) -> Result<Option<String>> {
    holder_in(&holder_file(file))
}

/// <lock>, the lock file <file> locked with <access>, held for the step
/// <what> describes: passed to the step's processes when <descriptor> says
/// so, for an exclusive holder named in the holder record, and released as
/// <release> says.
fn hold(
    file: &Path,
    lock: File,
    what: &str,
    (access, descriptor, release): (Access, Descriptor, Release),
) -> Result<Held> {
    if descriptor == Descriptor::Inherited
        && let Err(error) = crate::flock::inherit(lock.as_raw_fd())
    {
        // Keep the resource locked while the step's processes still use it.
        fail!(
            "Builds could not pass the lock at {} to the step: {error}",
            file.display()
        );
    }
    let held = Held {
        _lock: lock,
        run_file: (access == Access::Exclusive).then(|| holder_file(file)),
        file: file.to_path_buf(),
        release,
    };
    if let Some(run_file) = &held.run_file {
        let holder = Holder {
            pid: std::process::id() as i32,
            what: what.to_string(),
        };
        crate::whole_file::write(
            run_file,
            serde_json::to_vec(&holder).expect("a holder serializes"),
        )?;
    }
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
