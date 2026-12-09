//! Keeping a capped store (capped_store.rs) under its cap as it grows: an
//! add makes its own room. Before a writer puts a unit of some size in the
//! store, `Room::add` deletes the store's least recently used units until the
//! store and the new unit fit the cap, and puts the unit in place, in one
//! operation, so no store is ever over its cap and none waits for a cleanup.
//!
//! The store has a ledger beside its units (`<root>/.room`) that says, in
//! KiB, at most what the store holds. An add whose size and the ledger fit
//! the cap adds its size to the ledger and lists nothing. An add that would
//! pass the cap lists the store's units, measures them, deletes the least
//! recently used until the store and the add fit in seven eighths of the
//! cap, so that the adds that follow list nothing for a while, and writes
//! the ledger again from what it measured. Adds of one store take turns on
//! the store's room lock (`<root>/.room.lock`), which each holds until its
//! unit is in place, so no add measures the store while another's unit is
//! still out of it. The ledger is therefore never under what the store
//! holds: an add counts its size before the unit is placed, and a deletion by
//! anything else only lowers what the store holds.
//!
//! A unit that a reader holds (its `reader_lock`, which a reader holds shared
//! while it reads the unit) stays, and the next least recently used goes in
//! its place. A unit larger than the cap is not kept, nor one that the units
//! readers hold leave no room for. A unit moves out of its place into a
//! staging folder at the top of the store, which the add removes once it has
//! released the room lock, and which the cleanup removes as an ended writer's
//! when the add is killed first. Folders a deletion leaves empty stay for the
//! cleanup, which removes them while no writer works in the store.

use std::path::{Path, PathBuf};

use crate::capped_store::{Folder, Staging, Use, used_at};
use crate::fail::{Context, Result};

/// The lock adds of one store take turns on.
const LOCK: &str = ".room.lock";
/// The store's ledger.
const LEDGER: &str = ".room";

/// A store and its cap.
pub struct Room<'a> {
    /// The store's folder (capped_store.rs's root).
    pub root: &'a Path,
    pub cap_kib: u64,
}

/// A unit of the store that an add may delete: its folder and its last use.
pub struct Unit {
    pub folder: Folder,
    pub last_use: Use,
}

/// The units <folders>, each last used when its file <file> was written and
/// made a unit's folder by <folder_of> (such as
/// `capped_store::held_through`), as an add makes room among them. An add
/// lists them while it holds the room lock and the store's writing lock, so
/// neither another add nor the prune removes a unit meanwhile, and a unit
/// that lacks its file is damaged: the listing fails on it.
pub fn units_used_through(
    folders: Vec<PathBuf>,
    file: &str,
    folder_of: impl Fn(PathBuf) -> Folder,
) -> Result<Vec<Unit>> {
    let mut units = Vec::new();
    for folder in folders {
        let used = folder.join(file);
        let Some(at) = crate::capped_store::written_at(&used)? else {
            crate::fail!("{} lacks its {}", folder.display(), file);
        };
        units.push(Unit {
            folder: folder_of(folder),
            last_use: Use::At(at),
        });
    }
    Ok(units)
}

/// What `Room::add` did with a unit.
#[derive(Debug, PartialEq, Eq)]
pub enum Added {
    /// The unit is in place.
    Put,
    /// The unit, of <kib> KiB, is larger than the cap, or the units that
    /// readers hold leave too little room: the add deleted it.
    NoRoom { kib: u64 },
}

/// A unit as an add's eviction sees it.
struct Measured {
    used: i64,
    kib: u64,
    folder: Folder,
}

/// An add's turn: the room lock, and the folders the add moved out of the
/// store, which `finish` removes once the lock is released.
struct Turn {
    lock: Option<std::fs::File>,
    moved: Vec<PathBuf>,
}

impl Turn {
    fn finish(mut self) -> Result<()> {
        drop(self.lock.take());
        for folder in std::mem::take(&mut self.moved) {
            crate::capped_store::remove_all(&folder)?;
        }
        Ok(())
    }
}

impl Room<'_> {
    fn ledger(&self) -> PathBuf {
        self.root.join(LEDGER)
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
                "{} holds {text:?}, not the KiB the store holds at most",
                path.display()
            ),
        }
    }

    fn write_ledger(&self, kib: u64) -> Result<()> {
        crate::whole_file::write(&self.ledger(), format!("{kib}\n"))
    }

    /// Puts the unit that <staging> holds in place with <put>, once it has
    /// made room for it among the units <units> lists (module doc), all while
    /// it holds the room lock; deletes the unit when there is no room.
    pub fn add(
        &self,
        staging: Staging,
        units: impl FnOnce() -> Result<Vec<Unit>>,
        put: impl FnOnce(Staging) -> Result<()>,
    ) -> Result<Added> {
        // Held until the folders this add moved out are gone, as the staging
        // folder's own lock goes with <put>: the cleanup deletes a staging
        // folder only while no writer holds the store (capped_store.rs).
        let _writing = crate::capped_store::writing(self.root)?;
        let kib = crate::usage::measure_many(&[staging.dir().to_path_buf()])?[0].kib;
        let (turn, fits) = self.make_room(kib, units)?;
        let done = if fits {
            put(staging)
        } else {
            staging.discard()
        };
        let finished = turn.finish();
        done?;
        finished?;
        Ok(if fits {
            Added::Put
        } else {
            Added::NoRoom { kib }
        })
    }

    /// Makes room for a unit of <kib> KiB among the units <units> lists,
    /// deleting the least recently used ones; says whether the unit fits.
    fn make_room(
        &self,
        kib: u64,
        units: impl FnOnce() -> Result<Vec<Unit>>,
    ) -> Result<(Turn, bool)> {
        let mut turn = Turn {
            lock: None,
            moved: Vec::new(),
        };
        if kib > self.cap_kib {
            return Ok((turn, false));
        }
        std::fs::create_dir_all(self.root)
            .context(|| format!("creating {}", self.root.display()))?;
        turn.lock = Some(crate::flock::lock_creating(
            &self.root.join(LOCK),
            libc::LOCK_EX,
        )?);
        if let Some(held) = self.read_ledger()?
            && held + kib <= self.cap_kib
        {
            self.write_ledger(held + kib)?;
            return Ok((turn, true));
        }
        let mut units = measure(units()?)?;
        let mut held: u64 = units.iter().map(|unit| unit.kib).sum();
        let target = self.cap_kib - self.cap_kib / 8;
        units.sort_by_key(|unit| unit.used);
        for unit in units {
            if held + kib <= target {
                break;
            }
            let Folder { path, reader_lock } = unit.folder;
            // A reader that holds the unit keeps it; the lock is held until
            // the folder is out of the store.
            let _alone = match &reader_lock {
                Some(lock) => match lock_alone(lock)? {
                    Some(alone) => alone,
                    None => continue,
                },
                None => None,
            };
            let away = self.root.join(crate::capped_store::staging_name("evicted"));
            match std::fs::rename(&path, &away) {
                Ok(()) => turn.moved.push(away),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => crate::fail!(
                    "moving {} out of the store to {}: {error}",
                    path.display(),
                    away.display()
                ),
            }
            held = held.saturating_sub(unit.kib);
        }
        // Over the target only by units that readers hold: the add goes in
        // while the store and it fit the cap.
        let fits = held + kib <= self.cap_kib;
        self.write_ledger(held + if fits { kib } else { 0 })?;
        Ok((turn, fits))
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

/// Each of <units> with its size and last use; a folder gone since it was
/// listed holds nothing and is left out.
fn measure(units: Vec<Unit>) -> Result<Vec<Measured>> {
    let paths: Vec<PathBuf> = units.iter().map(|unit| unit.folder.path.clone()).collect();
    let measures = crate::usage::measure_many(&paths)?;
    Ok(units
        .into_iter()
        .zip(measures)
        .filter_map(|(unit, measured)| {
            Some(Measured {
                used: used_at(unit.last_use, measured.newest)?,
                kib: measured.kib,
                folder: unit.folder,
            })
        })
        .collect())
}

#[cfg(test)]
#[path = "store_room_tests.rs"]
mod tests;
