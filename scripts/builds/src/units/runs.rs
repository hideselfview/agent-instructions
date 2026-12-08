//! Build copies that no recent `builds cargo` run of a worktree used.
//!
//! A worktree that is no app checkout has no builds to count (room.rs), so
//! its window is its runs of cargo, one record for each kind of run (`check`,
//! `clippy`, `test`, `nextest run`): each kind keeps the starts of its last
//! `GROWTHS_KEPT` runs in the build root's `RECORD`. A `check` run reads none
//! of the copies a `clippy` run does, so one window over every run would
//! delete the copies of a kind that has not run lately. A copy is deleted
//! only when no kind's window used it: one that was last used before the
//! oldest start in any kind's record. A kind with fewer runs recorded keeps
//! every copy since its first run, and nothing is deleted until one kind has
//! filled its window, as an app checkout deletes nothing before its 10th
//! build.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::room::{GROWTHS_KEPT, delete_copies, deleted_copies, keep_start, window_start};
use crate::fail::Result;

/// The file in a worktree's build root that holds the starts of each kind of
/// run's last runs.
pub const RECORD: &str = ".builds-runs.json";

/// The file whose exclusive lock serializes writes of the record.
const RECORD_LOCK: &str = ".builds-runs.lock";

/// The starts of each kind's last runs, oldest first.
pub type Record = BTreeMap<String, Vec<i64>>;

/// The time before which no copy was used by a run in any kind's record: the
/// oldest start in it, once one kind has filled its window; None before that.
pub fn unused_before(record: &Record) -> Option<i64> {
    record.values().find_map(|starts| window_start(starts))?;
    record
        .values()
        .filter_map(|starts| starts.first())
        .min()
        .copied()
}

/// Records, in <root>'s `RECORD`, a run of <kind> that started at <start>,
/// and returns `unused_before` of the record with it.
pub fn count_run(root: &Path, kind: &str, start: i64) -> Result<Option<i64>> {
    let _lock = crate::flock::lock_creating(&root.join(RECORD_LOCK), libc::LOCK_EX)?;
    let file = root.join(RECORD);
    let mut record: Record = crate::readings_file::read_value(&file)?;
    keep_start(record.entry(kind.to_string()).or_default(), start);
    crate::readings_file::write_value(&file, &record)?;
    Ok(unused_before(&record))
}

/// Deletes the build copies in <folders> that were last used before
/// <before>, and says what it deleted; nothing when it deleted none.
pub fn delete_unused(folders: &[PathBuf], before: i64) -> Result<Option<String>> {
    let (mut count, mut kib) = (0, 0);
    for folder in folders {
        let (deleted, freed) = delete_copies(folder, |copy, _| copy.used < before)?;
        count += deleted;
        kib += freed;
    }
    Ok((count > 0).then(|| {
        format!(
            "{}, which none of the last {GROWTHS_KEPT} runs of each kind of cargo run used",
            deleted_copies(count, kib)
        )
    }))
}

/// Counts the run of <kind> that started at <start> in the worktree
/// <checkout> and, when no kind's window used them, deletes the build copies
/// in the folders of its manifest, as long as no other `builds cargo` run
/// holds the checkout's guard, which it says: a copy that run is about to
/// reuse is old until it reports it. A skipped deletion leaves the copies for
/// a later run's.
pub fn after_run(
    places: &crate::places::Places,
    checkout: &crate::checkout::Checkout,
    kind: &str,
    start: i64,
) -> Result<Option<String>> {
    let root = checkout.build_root(places);
    if !root.is_dir() {
        return Ok(None);
    }
    let Some(before) = count_run(&root, kind, start)? else {
        return Ok(None);
    };
    let _guard = match super::lock_guard_creating(&root)? {
        super::Guard::Held(guard) => guard,
        super::Guard::Busy => {
            return Ok(Some(
                "left the build copies no recent run used to a later run, since another builds cargo run holds the guard".to_string(),
            ));
        }
        super::Guard::Absent => crate::fail!(
            "{} has no build guard, though this run held it",
            root.display()
        ),
    };
    let folders: Vec<PathBuf> = crate::manifest::build_dirs(&checkout.top)?
        .into_iter()
        .map(|entry| root.join(entry.path))
        .filter(|path| path.is_dir())
        .collect();
    delete_unused(&folders, before)
}

#[cfg(test)]
#[path = "runs_tests.rs"]
mod tests;
