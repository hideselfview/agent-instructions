//! The line for a host lock (host_lock.rs): runs that wait for it take it in
//! the order they began to wait, whether they ask for it shared or
//! exclusively. flock(2) grants no turn order, so a run that waits for the
//! lock joins this line first and tries for the lock only once no ticket is
//! ahead of its own.
//!
//! The line is the folder `<lock file>.line`. A ticket is a file named
//! `<number>-<pid>` (the number zero-padded, so names sort in the order of
//! joining), locked by its owner until the owner has the host lock or gives
//! up. A ticket whose owner has gone is unlocked, and the next run that joins
//! the line removes it. Joining happens under a short guard lock, `.next`, so
//! the number is one more than the last waiter's and no waiter sees a ticket
//! that is made but not yet locked.

use std::fs::File;
use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};

/// A place in a host lock's line, held until this value drops.
pub struct Ticket {
    path: PathBuf,
    /// Dropped after the file is removed, so the file is locked until it is
    /// gone.
    _lock: File,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Err(error) = crate::whole_file::remove_if_present(&self.path) {
            crate::output::note(format!(
                "could not remove {}: {}",
                self.path.display(),
                error.text()
            ));
        }
    }
}

/// The folder of the line for the lock file <file>.
fn folder_of(file: &Path) -> PathBuf {
    let mut name = file.file_name().expect("a lock file has a name").to_owned();
    name.push(".line");
    file.with_file_name(name)
}

/// The tickets in <folder>, first in line first.
fn tickets(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let entries = std::fs::read_dir(folder).context(|| format!("reading {}", folder.display()))?;
    for entry in entries {
        let entry = entry.context(|| format!("reading {}", folder.display()))?;
        if !entry.file_name().to_string_lossy().starts_with('.') {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// Puts the run last in the line for the lock file <file>.
pub fn join(file: &Path) -> Result<Ticket> {
    let folder = folder_of(file);
    let _guard = crate::queue::guard_at(&folder.join(".next"))?;
    let mut last = 0u64;
    for ticket in tickets(&folder)? {
        if crate::flock::try_lock_creating(&ticket, libc::LOCK_EX)?.is_some() {
            // Its owner has gone.
            crate::whole_file::remove_if_present(&ticket)?;
        } else if let Some(number) = number_of(&ticket) {
            last = last.max(number);
        }
    }
    let path = folder.join(format!("{:020}-{}", last + 1, std::process::id()));
    let lock = crate::flock::lock_creating(&path, libc::LOCK_EX)?;
    Ok(Ticket { path, _lock: lock })
}

fn number_of(ticket: &Path) -> Option<u64> {
    ticket
        .file_name()?
        .to_str()?
        .split_once('-')?
        .0
        .parse()
        .ok()
}

impl Ticket {
    /// Whether another run is in line ahead of this one: the tickets of runs
    /// that have gone do not count.
    pub fn is_waiting(&self) -> Result<bool> {
        Ok(self.ahead()?.is_some())
    }

    /// The ticket right ahead of this one that is still in the folder.
    fn ahead(&self) -> Result<Option<PathBuf>> {
        let folder = self.path.parent().expect("a ticket has a folder");
        Ok(tickets(folder)?
            .into_iter()
            .take_while(|ticket| *ticket != self.path)
            .last())
    }

    /// Waits until no ticket is ahead of this one. Each ticket ahead ends
    /// when its run has the host lock or has gone. Returns false when
    /// <stopped> says a takeover stopped this build while it waited;
    /// <waiting_for> names what the run waits for.
    pub fn wait_for_turn(&self, waiting_for: &str, stopped: &dyn Fn() -> bool) -> Result<bool> {
        while let Some(ahead) = self.ahead()? {
            match crate::lock_wake::wait_for_lock(&ahead, waiting_for, stopped) {
                // Its owner has gone or no longer waits: remove its file when
                // nobody has yet.
                Ok(Some(_ended)) => {
                    crate::whole_file::remove_if_present(&ahead)?;
                }
                Ok(None) => return Ok(false),
                Err(error) => {
                    // A stop signal ends the wait, whether or not the file
                    // is gone.
                    crate::lock::refuse_when_stopped(&format!("waited for {waiting_for}"))?;
                    if ahead.exists() {
                        return Err(error);
                    }
                    // The run ahead removed its file between the listing and
                    // the wait: it no longer waits.
                    crate::output::note(format!(
                        "{} went before this run waited on it",
                        ahead.display()
                    ));
                }
            }
        }
        Ok(true)
    }
}
