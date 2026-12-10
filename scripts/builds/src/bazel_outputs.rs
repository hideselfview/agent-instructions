//! Bazel's output bases on the build volume. Every checkout's Bazel server
//! keeps its outputs in one output base, `<volume>/bazel/root/<hash of the
//! checkout's path>`, whose `DO_NOT_BUILD_HERE` file names the checkout.
//! The cleanup deletes an output base whose checkout is gone, which nothing
//! references (prune.rs `clean`), and the floor deletes those of free side
//! worktrees before it retires a worktree (floor.rs). A running Bazel server
//! holds files of its output base open, so the deletion's check of open
//! files (evict.rs) keeps the output base of a server that runs.

use std::path::{Path, PathBuf};

use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;

/// The volume's folder of Bazel's files: the output root, the disk and
/// repository caches. It is none of the volume's repos (places.rs
/// `is_reserved_name`).
pub const FOLDER: &str = "bazel";

/// The file in an output base that names its checkout.
const MARKER: &str = "DO_NOT_BUILD_HERE";

/// The output root, which holds every checkout's output base.
pub fn output_root(places: &Places) -> PathBuf {
    places.root.join(FOLDER).join("root")
}

/// One checkout's output base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputBase {
    pub path: PathBuf,
    /// The checkout its `DO_NOT_BUILD_HERE` names.
    pub checkout: PathBuf,
}

/// The output bases under <root>, an output root: each folder that holds a
/// `DO_NOT_BUILD_HERE` file, which leaves out Bazel's install folder.
pub fn list_in(root: &Path) -> Result<Vec<OutputBase>> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if crate::fail::gone(&error) => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", root.display()),
    };
    let mut bases = Vec::new();
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", root.display()))?
            .path();
        let marker = path.join(MARKER);
        match std::fs::read_to_string(&marker) {
            Ok(text) => bases.push(OutputBase {
                checkout: PathBuf::from(text.trim_end_matches('\n')),
                path,
            }),
            Err(error) if crate::fail::gone(&error) => {}
            Err(error) => fail!("reading {}: {error}", marker.display()),
        }
    }
    bases.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(bases)
}

/// The output bases on this host's volume.
pub fn list(places: &Places) -> Result<Vec<OutputBase>> {
    list_in(&output_root(places))
}

/// The output bases whose checkout no longer exists.
pub fn gone(bases: Vec<OutputBase>) -> Vec<OutputBase> {
    bases
        .into_iter()
        .filter(|base| !base.checkout.exists())
        .collect()
}

/// The output bases of the checkouts at <tops>.
pub fn of_checkouts(bases: Vec<OutputBase>, tops: &[&Path]) -> Vec<OutputBase> {
    bases
        .into_iter()
        .filter(|base| tops.contains(&base.checkout.as_path()))
        .collect()
}

#[cfg(test)]
#[path = "bazel_outputs_tests.rs"]
mod tests;
