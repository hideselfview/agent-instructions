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
    /// Whether runs that wait for the lock take it in the order they began to
    /// wait (lock_line.rs).
    pub in_order: bool,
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
    run_file: Option<PathBuf>,
    /// The lock file, which `drop` touches (`free_since`).
    file: PathBuf,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Err(error) = touch(&self.file, std::time::SystemTime::now()) {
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
        let mode = match access {
            Access::Shared => libc::LOCK_SH,
            Access::Exclusive => libc::LOCK_EX,
        };
        let held_by = format!("{}'s {}", self.host, self.resource);
        let lock = if self.in_order {
            match self.take_in_order(mode, &held_by, announce, stopped)? {
                Some(lock) => lock,
                None => return Ok(None),
            }
        } else {
            match crate::flock::try_lock_creating(file, mode)? {
                Some(lock) => lock,
                None => {
                    self.announce_holder(&held_by, announce)?;
                    match crate::lock_wake::wait_for_lock_mode(file, &held_by, stopped, mode)? {
                        Some(lock) => lock,
                        None => return Ok(None),
                    }
                }
            }
        };
        hold(file, lock, what, access, self.descriptor).map(Some)
    }

    /// Tells <announce> which run holds the lock.
    fn announce_holder(&self, held_by: &str, announce: &dyn Fn(&str)) -> Result<()> {
        let other = self.holder()?.unwrap_or_else(|| "another run".to_string());
        announce(&format!("waiting for {other} to release {held_by}"));
        Ok(())
    }

    /// Takes the lock in <mode> once every run that began to wait before this
    /// one has taken it or gone (lock_line.rs).
    fn take_in_order(
        &self,
        mode: libc::c_int,
        held_by: &str,
        announce: &dyn Fn(&str),
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<File>> {
        let file = &self.file;
        let ticket = crate::lock_line::join(file)?;
        let mut announced = false;
        if ticket.is_waiting()? {
            self.announce_holder(held_by, announce)?;
            announced = true;
            if !ticket.wait_for_turn(held_by, stopped)? {
                return Ok(None);
            }
        }
        // The ticket stays until the lock is taken, so runs behind it wait.
        if let Some(lock) = crate::flock::try_lock_creating(file, mode)? {
            return Ok(Some(lock));
        }
        if !announced {
            self.announce_holder(held_by, announce)?;
        }
        crate::lock_wake::wait_for_lock_mode(file, held_by, stopped, mode)
    }
}

/// Takes the first of <files>, one host's lock files on its resources of
/// one kind, that is free, exclusively, for the step <what> describes, and
/// returns its index with it. While every one is held, `take_one_of` gives
/// <announce> the words that name the runs that hold them and <resources>,
/// what the locks guard together ("m1's simulator devices"), then waits for
/// the first to free. Returns None when <stopped> says a takeover stopped
/// this build while it waited.
pub fn take_one_of(
    files: &[PathBuf],
    resources: &str,
    what: &str,
    announce: &dyn Fn(&str),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<(usize, Held)>> {
    for file in files {
        create_folder_of(file)?;
    }
    for (index, file) in files.iter().enumerate() {
        if let Some(lock) = crate::flock::try_lock_creating(file, libc::LOCK_EX)? {
            return Ok(Some((
                index,
                hold(file, lock, what, Access::Exclusive, Descriptor::Inherited)?,
            )));
        }
    }
    let mut others = Vec::new();
    for file in files {
        others.push(holder_of(file)?.unwrap_or_else(|| "another run".to_string()));
    }
    announce(&format!(
        "waiting for {} to release {resources}",
        crate::text::and_list(&others)
    ));
    match crate::lock_wake::wait_for_any_lock(files, resources, stopped, libc::LOCK_EX)? {
        Some((index, lock)) => Ok(Some((
            index,
            hold(
                &files[index],
                lock,
                what,
                Access::Exclusive,
                Descriptor::Inherited,
            )?,
        ))),
        None => Ok(None),
    }
}

/// Takes the lock file <file>, one host's lock on one resource,
/// exclusively for the step <what> describes, when it is free: the held
/// lock, or the words that name the run that holds it.
pub fn try_take(file: &Path, what: &str) -> Result<std::result::Result<Held, String>> {
    create_folder_of(file)?;
    match crate::flock::try_lock_creating(file, libc::LOCK_EX)? {
        Some(lock) => Ok(Ok(hold(
            file,
            lock,
            what,
            Access::Exclusive,
            Descriptor::Inherited,
        )?)),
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

/// When the lock file <file> was last released, with the lock taken
/// exclusively until the file returned drops, or None while a run holds it:
/// `touch` records each release, and a file nobody ever held reads as made.
pub fn free_since(file: &Path) -> Result<Option<(std::time::SystemTime, File)>> {
    create_folder_of(file)?;
    let Some(lock) = crate::flock::try_lock_creating(file, libc::LOCK_EX)? else {
        return Ok(None);
    };
    let modified = lock
        .metadata()
        .and_then(|data| data.modified())
        .context(|| format!("reading when {} was last held", file.display()))?;
    Ok(Some((modified, lock)))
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
/// so, and for an exclusive holder, named in the holder record.
fn hold(
    file: &Path,
    lock: File,
    what: &str,
    access: Access,
    descriptor: Descriptor,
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
