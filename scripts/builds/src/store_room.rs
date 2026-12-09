//! Keeping a capped store (capped_store.rs) under its cap as it grows: an
//! add makes its own room. Before a writer puts a unit of some size in a
//! group of the store, `make_room` deletes the group's least recently used
//! units until the group and the new unit fit the cap, in the same operation
//! as the add, so no group is ever over its cap and none waits for a
//! cleanup.
//!
//! Each group has a ledger beside the store's units (`<root>/.room-<group>`)
//! that says, in KiB, at most what the group holds. An add whose size and the
//! ledger fit the cap adds its size to the ledger and lists nothing. An add
//! that would pass the cap lists the group's units, measures them, deletes
//! the least recently used until the group and the add fit in seven eighths
//! of the cap, so that the adds that follow list nothing for a while, and
//! writes the ledger again from what it measured. The ledger is never under
//! what the group holds: an add counts its size before the unit is placed,
//! and a deletion by anything else only lowers what the group holds. Adds of
//! one store take turns on the store's room lock (`<root>/.room.lock`).
//!
//! A unit that a reader holds (its `reader_lock`, which a reader holds shared
//! while it reads the unit) and a unit marked in use stay, and the next least
//! recently used goes in its place. A unit larger than the cap is not kept,
//! nor one that the units readers hold leave no room for.
//! A folder moves out of its place into a staging folder at the top of the
//! store, which the add removes once it has made its room, and which the
//! cleanup removes as an ended writer's when the add is killed first; a unit
//! of files is unlinked in order. Folders a
//! deletion leaves empty stay for the cleanup, which removes them while no
//! writer works in the store.

use std::path::{Path, PathBuf};

use crate::capped_store::{Folder, Kept, Unit, files_kib, used_at};
use crate::fail::{Context, Result};
use crate::whole_file::remove_if_present;

/// The lock adds of one store take turns on.
const LOCK: &str = ".room.lock";
/// What a group's ledger's name starts with.
const LEDGER: &str = ".room-";

/// One group of a store, its cap, and the store it is in.
pub struct Room<'a> {
    /// The store's folder (capped_store.rs's root).
    pub root: &'a Path,
    /// The group's folder: <root> itself or a folder in it.
    pub group: &'a Path,
    pub cap_kib: u64,
}

/// What `make_room` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Made {
    /// The add fits: the caller places its unit.
    Room,
    /// The unit alone is larger than the cap, or the units that readers
    /// hold and those in use leave too little room: the caller keeps
    /// nothing.
    NoRoom,
}

/// A unit as an add's eviction sees it.
struct Measured {
    used: i64,
    kib: u64,
    evictable: Option<Unit>,
}

impl Room<'_> {
    fn ledger(&self) -> PathBuf {
        let name = match self.group.strip_prefix(self.root) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('/', "_"),
            _ => "all".to_string(),
        };
        self.root.join(format!("{LEDGER}{name}"))
    }

    fn read_ledger(&self) -> Result<Option<u64>> {
        let path = self.ledger();
        let Some(text) =
            crate::whole_file::read_if_present(&path, |path| std::fs::read_to_string(path))?
        else {
            return Ok(None);
        };
        match text.trim().parse() {
            Ok(kib) => Ok(Some(kib)),
            Err(_) => crate::fail!(
                "{} holds {text:?}, not the KiB a group of the store holds at most",
                path.display()
            ),
        }
    }

    fn write_ledger(&self, kib: u64) -> Result<()> {
        crate::whole_file::write(&self.ledger(), format!("{kib}\n"))
    }

    /// Makes room for a unit of <kib> KiB in the group, whose units <kept>
    /// lists, deleting the least recently used ones (module doc).
    pub fn make_room(&self, kib: u64, kept: impl FnOnce() -> Result<Vec<Kept>>) -> Result<Made> {
        if kib > self.cap_kib {
            return Ok(Made::NoRoom);
        }
        std::fs::create_dir_all(self.root)
            .context(|| format!("creating {}", self.root.display()))?;
        let turn = crate::flock::lock_creating(&self.root.join(LOCK), libc::LOCK_EX)?;
        if let Some(held) = self.read_ledger()?
            && held + kib <= self.cap_kib
        {
            self.write_ledger(held + kib)?;
            return Ok(Made::Room);
        }
        let mut units = measure(kept()?)?;
        let mut held: u64 = units.iter().map(|unit| unit.kib).sum();
        let target = self.cap_kib - self.cap_kib / 8;
        units.sort_by_key(|unit| unit.used);
        let mut folders = Vec::new();
        for unit in units {
            if held + kib <= target {
                break;
            }
            let Some(evict) = unit.evictable else {
                continue;
            };
            let gone = match evict {
                Unit::Files(files) => {
                    for file in &files {
                        remove_if_present(file)?;
                    }
                    true
                }
                Unit::Folder(Folder { path, reader_lock }) => {
                    // A reader that holds the unit keeps it; the lock is held
                    // until the folder is out of the store.
                    let _alone = match &reader_lock {
                        Some(lock) => match lock_alone(lock)? {
                            Some(alone) => alone,
                            None => continue,
                        },
                        None => None,
                    };
                    let away = self.root.join(crate::capped_store::staging_name("evicted"));
                    let moved = match std::fs::rename(&path, &away) {
                        Ok(()) => true,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                        Err(error) => crate::fail!(
                            "moving {} out of the store to {}: {error}",
                            path.display(),
                            away.display()
                        ),
                    };
                    if moved {
                        folders.push(away);
                    }
                    moved
                }
            };
            if gone {
                held = held.saturating_sub(unit.kib);
            }
        }
        // Over the target only by units that readers hold or that are in use:
        // the add goes in while the group and it fit the cap.
        let fits = held + kib <= self.cap_kib;
        self.write_ledger(held + if fits { kib } else { 0 })?;
        drop(turn);
        for folder in folders {
            crate::capped_store::remove_all(&folder)?;
        }
        Ok(if fits { Made::Room } else { Made::NoRoom })
    }
}

/// The lock file <lock> of a unit, held alone, or None while a reader holds
/// it; Some(None) when the lock is gone, which no reader then holds. A unit's
/// lock may be a folder, so it is opened for reading.
fn lock_alone(lock: &Path) -> Result<Option<Option<std::fs::File>>> {
    let file = match std::fs::File::open(lock) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Some(None)),
        Err(error) => crate::fail!("opening {}: {error}", lock.display()),
    };
    Ok(crate::flock::try_lock(&file, libc::LOCK_EX, lock)?.then_some(Some(file)))
}

/// Puts <staging>'s unit in place in <room>'s group once `make_room` made
/// room for it, or deletes it when there is none; returns whether it is in
/// place.
pub fn place(
    staging: crate::capped_store::Staging,
    room: &Room,
    kept: impl FnOnce() -> Result<Vec<Kept>>,
) -> Result<bool> {
    let kib = crate::usage::measure_many(&[staging.dir().to_path_buf()])?[0].kib;
    match room.make_room(kib, kept)? {
        Made::Room => staging.place().map(|()| true),
        Made::NoRoom => staging.discard().map(|()| false),
    }
}

/// Each of <kept> with its size and last use; a staging folder or a loose
/// file, which a writer fills now or left, counts for nothing and stays.
fn measure(kept: Vec<Kept>) -> Result<Vec<Measured>> {
    let mut folders = Vec::new();
    for kept in &kept {
        match kept {
            Kept::Folder { folder, .. } => folders.push(folder.path.clone()),
            Kept::InUse { folder, .. } => folders.push(folder.clone()),
            _ => {}
        }
    }
    let mut measures = crate::usage::measure_many(&folders)?.into_iter();
    let mut units = Vec::new();
    for kept in kept {
        match kept {
            Kept::Folder {
                folder, last_use, ..
            } => {
                let measured = measures.next().expect("each folder was measured");
                // A folder gone since it was listed holds nothing.
                let Some(used) = used_at(last_use, measured.newest) else {
                    continue;
                };
                units.push(Measured {
                    used,
                    kib: measured.kib,
                    evictable: Some(Unit::Folder(folder)),
                });
            }
            Kept::InUse { .. } => {
                let measured = measures.next().expect("each folder was measured");
                units.push(Measured {
                    used: i64::MAX,
                    kib: measured.kib,
                    evictable: None,
                });
            }
            Kept::Files {
                files, last_use, ..
            } => units.push(Measured {
                used: last_use,
                kib: files_kib(&files)?,
                evictable: Some(Unit::Files(files)),
            }),
            Kept::Staging { .. } | Kept::Loose { .. } => {}
        }
    }
    Ok(units)
}

#[cfg(test)]
#[path = "store_room_tests.rs"]
mod tests;
