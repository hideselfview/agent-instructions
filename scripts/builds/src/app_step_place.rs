//! What running a stored step of an app build on the Mac other than its
//! build's adds to the step's time there (token_place.rs `Extra`), by which
//! the step goes to the Mac where it would finish first (app_job.rs
//! `AppJob::place_step`): the copy of its outputs back to the build's tree,
//! at the rate the link between the Macs copies (`COPY_BYTES_PER_SECOND`).
//!
//! A step's own work counts the same on either Mac, and a cold tree there
//! adds nothing: a Mac's trees warm by the steps it takes, and a penalty
//! would keep work from a Mac that is free.

use std::path::Path;
use std::time::Duration;

use crate::fail::{Context, Result};

/// How fast builds copies a step's outputs between the Macs: 1.7 GB of the
/// iOS bridge's outputs went from this Mac to the M1 in 2.1 s by tar over
/// ssh on their Thunderbolt link.
const COPY_BYTES_PER_SECOND: u64 = 800_000_000;

/// What running a step on another Mac adds to its time there: the time to
/// copy <bytes> of its outputs back, the size they have in the build's tree
/// from its last run; nothing when the build's tree has none yet, whose size
/// nothing else gives.
pub fn away_extra(bytes: Option<u64>) -> crate::token_place::Extra {
    crate::token_place::Extra(Duration::from_millis(
        bytes.unwrap_or(0).saturating_mul(1000) / COPY_BYTES_PER_SECOND,
    ))
}

/// The bytes of the files that the patterns <outputs> match in the checkout
/// <top> (step_store.rs `matches`), as they are there now; None when they
/// match nothing.
pub fn outputs_bytes(top: &Path, outputs: &[String]) -> Result<Option<u64>> {
    let mut bytes = 0;
    let mut any = false;
    for output in outputs {
        for path in crate::step_store::matches(top, output)? {
            any = true;
            bytes += tree_bytes(&top.join(path))?;
        }
    }
    Ok(any.then_some(bytes))
}

/// The bytes of the file <path>, or of every file under the folder <path>.
fn tree_bytes(path: &Path) -> Result<u64> {
    let meta = std::fs::symlink_metadata(path).context(|| format!("reading {}", path.display()))?;
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    let mut bytes = 0;
    for entry in std::fs::read_dir(path).context(|| format!("listing {}", path.display()))? {
        let entry = entry.context(|| format!("listing {}", path.display()))?;
        bytes += tree_bytes(&entry.path())?;
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "app_step_place_tests.rs"]
mod tests;
