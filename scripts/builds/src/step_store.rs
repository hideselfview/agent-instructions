//! Steps whose outputs app builds kept by their inputs, so that a step whose
//! inputs another checkout on the same host already built put that build's
//! outputs in place instead of running. No app build runs now: builds keeps
//! the store's prune and its floor units until the store goes, and still
//! parses the `stored <step> inputs|outputs|env|deps` lines of `.app-build`
//! (app_config.rs). A stored step worked this way:
//!
//! - The key is a hash of the step's name and command, the blobs of every file
//!   the input pathspecs match at HEAD (`git ls-tree -r`), the declared
//!   variables' values and the bytes of the step's program.
//! - When an input differs from HEAD, the key would not describe the files
//!   the step reads, so the step runs and builds keeps nothing.
//! - When the store holds the key, builds puts each output in place from it,
//!   replacing only the files whose bytes differ and deleting the files an
//!   output folder holds that the kept one lacks, and runs nothing.
//! - Otherwise the step runs. When it succeeds, builds reads each dependency
//!   file it declares (make's format, as cargo writes them): a file the step
//!   read in the checkout that git tracks or would track and that no input
//!   pathspec covers fails the step, since its key leaves that file out.
//!   Then builds keeps the outputs under the key.
//!
//! A step that ran on another Mac sent its outputs back as a
//! tar archive, which builds unpacks into a staging folder of the store, puts
//! in place from there as it puts kept outputs in place, then keeps under the
//! key that the step's inputs have in the receiving checkout (`receive`). On
//! this Mac that is the key whose lock the build holds; on the other Mac,
//! where the outputs reach the build's tree, `builds __stored-step` with
//! `--receive` reads the archive on its stdin and takes the key's lock. So a
//! step that ran on either Mac is a hit on both.
//!
//! An output with a `*` in a path segment names every path that matches it;
//! putting such an output in place deletes the matches that the kept outputs
//! lack. builds copies each file into and out of the store as a clone where
//! the file system makes one (APFS), so a kept output shares its blocks with
//! the checkouts that use it.
//!
//! Two runs of one key at once run the step once: the run that finds no kept
//! entry takes an exclusive `flock` on `caches/step-locks/<step>/<key>`, looks
//! again once it holds the lock, and a run that waited then finds the entry
//! the other run kept. `builds app-build` takes the lock before the step
//! reserves anything and keeps it while the step runs, which it tells the
//! wrapped command with `--locked`, so a step that waits for the lock holds
//! no place.
//! The OS frees the lock when its process ends, so a killed run leaves none,
//! and the prune deletes lock files that no run took for a day.
//!
//! The store is `caches/steps/<step>/<key>` on the build volume, a store of
//! units (capped_store.rs) with no cap, each key a unit. It keeps every key
//! until the host's volume is under its floor, which deletes the least
//! recently used keys with the rest of the build output (`units`, floor.rs).
//! A key is used when a run keeps it or puts its outputs in place.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::capped_store::{self, Group, Kept, Use};
use crate::fail::Result;
use crate::places::Places;
use crate::prune::Run;
use crate::tool::Tool;

/// The hidden command that runs a stored step (main.rs).
pub const COMMAND: &str = "__stored-step";

/// The file of a key whose time says when a step last used it.
const USED: &str = "used";

/// What a `stored` line declares of a step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Stored {
    /// Git pathspecs of every file the step reads in the checkout.
    pub inputs: Vec<String>,
    /// The files and folders the step writes, relative to the checkout.
    pub outputs: Vec<String>,
    /// The environment variables whose values the step reads.
    pub env: Vec<String>,
    /// Dependency files the step writes, relative to the checkout, that name
    /// every file it read.
    pub deps: Vec<String>,
}

impl Stored {
    /// The command that runs <command> of step <step> through the store.
    pub fn wrap(&self, step: &str, command: &[String]) -> Vec<String> {
        let mut words = vec![
            "builds".to_string(),
            COMMAND.to_string(),
            step.to_string(),
            serde_json::to_string(self).expect("a Stored serializes"),
            "--".to_string(),
        ];
        words.extend(command.iter().cloned());
        words
    }

    /// The declaration of a `stored` line's <kind> with <words>, added to
    /// this one.
    pub fn add(&mut self, kind: &str, words: Vec<String>) -> std::result::Result<(), String> {
        if words.is_empty() {
            return Err(format!("names no {kind}"));
        }
        let list = match kind {
            "inputs" => &mut self.inputs,
            "outputs" => &mut self.outputs,
            "env" => &mut self.env,
            "deps" => &mut self.deps,
            _ => return Err(format!("says {kind:?}, not inputs, outputs, env or deps")),
        };
        list.extend(words);
        Ok(())
    }

    /// Why the declaration is incomplete, if it is.
    pub fn lacks(&self) -> Option<&'static str> {
        if self.inputs.is_empty() {
            Some("inputs")
        } else if self.outputs.is_empty() {
            Some("outputs")
        } else {
            None
        }
    }
}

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

#[cfg(test)]
#[path = "step_store_tests.rs"]
mod tests;
