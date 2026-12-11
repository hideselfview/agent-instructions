//! Steps whose outputs app builds kept by their inputs, so that a step whose
//! inputs another checkout on the same host had already built put that
//! build's outputs in place instead of running. No app build runs now: builds
//! keeps the store's prune and its floor units until the store goes.
//!
//! The store is `caches/steps/<step>/<key>` on the build volume, a store of
//! units (capped_store.rs) with no cap, each key a unit. It keeps every key
//! until the host's volume is under its floor, which deletes the least
//! recently used keys with the rest of the build output (`units`, floor.rs).
//! A key is used when a run keeps it or puts its outputs in place.

use std::path::{Path, PathBuf};

use crate::capped_store::{self, Group, Kept, Use};
use crate::fail::Result;
use crate::places::Places;
use crate::prune::Run;
use crate::tool::Tool;

/// The file of a key whose time says when a step last used it.
const USED: &str = "used";

/// The store's folder on the build volume.
pub fn root(places: &Places) -> PathBuf {
    places.caches().join("steps")
}

/// The folder of the lock files of keys, beside the store: a file in the
/// store would be a step's loose file, which the prune deletes.
fn locks_folder(root: &Path) -> PathBuf {
    root.with_file_name("step-locks")
}

/// Deletes the lock files that no run took for a day, and the staging
/// folders and loose files of writers that ended (prune.rs); the store has
/// no cap, so the prune deletes no key.
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    let root = root(&tool.places);
    crate::prune::prune_lock_files(
        tool,
        run,
        &locks_folder(&root),
        "lock files of stored steps, not taken for a day",
    );
    if !root.is_dir() {
        return Ok(());
    }
    capped_store::prune(tool, run, &root, capped_store::UNCAPPED, || {
        Ok(Some(vec![Group {
            folder: root.clone(),
            kept: kept(&root)?
                .into_iter()
                .filter(|kept| !matches!(kept, Kept::Folder { .. }))
                .collect(),
        }]))
    })
}

/// What the store holds: every step's keys, and what writers left.
fn kept(root: &Path) -> Result<Vec<Kept>> {
    let mut kept = Vec::new();
    for (_, step) in capped_store::tops_in(root)? {
        kept.extend(kept_of_step(&step)?);
    }
    Ok(kept)
}

/// The keys of the store on the host of <places>, which the floor may delete
/// (floor.rs). A staging folder or a loose file is the prune's to delete.
pub fn units(places: &Places) -> Result<Vec<crate::store_room::Unit>> {
    Ok(kept(&root(places))?
        .into_iter()
        .filter_map(|kept| match kept {
            Kept::Folder {
                folder, last_use, ..
            } => Some(crate::store_room::Unit { folder, last_use }),
            _ => None,
        })
        .collect())
}

/// What a step's folder holds.
fn kept_of_step(step: &Path) -> Result<Vec<Kept>> {
    let mut kept = Vec::new();
    for (name, path) in capped_store::entries_in(step)? {
        if !path.is_dir() || path.is_symlink() {
            kept.push(Kept::Loose { file: path });
            continue;
        }
        let used = path.join(USED);
        let (last_use, reader_lock) =
            match std::fs::metadata(&used).and_then(|meta| meta.modified()) {
                // A reader holds the key's USED file shared while it puts
                // the outputs in place (`reuse`).
                Ok(time) => (
                    Use::At(
                        time.duration_since(std::time::UNIX_EPOCH)
                            .map(|since| since.as_secs() as i64)
                            .unwrap_or(0),
                    ),
                    Some(used),
                ),
                Err(_) if name.starts_with('.') => {
                    kept.push(Kept::Staging { folder: path });
                    continue;
                }
                Err(_) => (Use::NewestInside, None),
            };
        kept.push(Kept::Folder {
            folder: capped_store::Folder { path, reader_lock },
            last_use,
            what: "a stored step's outputs",
        });
    }
    Ok(kept)
}
