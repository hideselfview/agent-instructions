//! Build copies that no recent `builds cargo` run of a worktree used.
//!
//! A worktree that is no app checkout has no builds to count (room.rs), so
//! its window is its runs of cargo, one record for each kind of run (`check`,
//! `clippy`, `test`, `nextest-run`): each kind keeps the starts of its last
//! `GROWTHS_KEPT` runs in the build root's `RECORD`. A `check` run reads none
//! of the copies a `clippy` run does, so one window over every run would
//! delete the copies of a kind that has not run lately.
//!
//! Each run leaves in the fingerprint folder of every unit it used a file of
//! its kind, whose modification time is the time of the run's use
//! (`record::MARKER`), so a copy's files say which kinds used it and when. A
//! copy is deleted when each kind that used it last used it before that
//! kind's oldest recorded start: a kind with fewer than 10 runs recorded has
//! its first run as its oldest start, so it keeps every copy it used. A copy
//! with no file of any kind, made before builds left them, is deleted only
//! when it was last used before the oldest start of every kind that has
//! filled its window, and kept while none has.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::room::{Copy, GROWTHS_KEPT, delete_matching, deleted_copies, keep_start, window_start};
use crate::fail::Result;

/// The file in a worktree's build root that holds the starts of each kind of
/// run's last runs.
pub const RECORD: &str = ".builds-runs.json";

/// The file whose exclusive lock serializes writes of the record.
const RECORD_LOCK: &str = ".builds-runs.lock";

/// The starts of each kind's last runs, oldest first.
pub type Record = BTreeMap<String, Vec<i64>>;

/// The key of the kind of cargo run of <subcommand> (`nextest-run`): the
/// words of the subcommand joined by `-`, so it is one file name.
pub fn kind_key(subcommand: &[String]) -> String {
    subcommand.join("-")
}

/// Records, in <root>'s `RECORD`, a run of <kind> that started at <start>,
/// and returns the record with it.
pub fn count_run(root: &Path, kind: &str, start: i64) -> Result<Record> {
    let _lock = crate::flock::lock_creating(&root.join(RECORD_LOCK), libc::LOCK_EX)?;
    let file = root.join(RECORD);
    let mut record: Record = crate::readings_file::read_value(&file)?;
    keep_start(record.entry(kind.to_string()).or_default(), start);
    crate::readings_file::write_value(&file, &record)?;
    Ok(record)
}

/// Is the copy <copy> one no run in <record> used? A kind the record lacks
/// keeps the copies it used.
fn unused(copy: &Copy, record: &Record) -> bool {
    if copy.kinds.is_empty() {
        let line = record
            .values()
            .filter(|starts| window_start(starts).is_some())
            .filter_map(|starts| starts.first())
            .min();
        return line.is_some_and(|line| copy.used < *line);
    }
    copy.kinds.iter().all(|(kind, used)| {
        record
            .get(kind)
            .and_then(|starts| starts.first())
            .is_some_and(|oldest| used < oldest)
    })
}

/// Deletes the build copies in <folders> that no run in <record> used, and
/// says what it deleted; nothing when it deleted none.
pub fn delete_unused(folders: &[PathBuf], record: &Record) -> Result<Option<String>> {
    let (mut count, mut kib) = (0, 0);
    for folder in folders {
        let (deleted, freed) = delete_matching(folder, |copy| unused(copy, record))?;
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
    let record = count_run(&root, kind, start)?;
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
    delete_unused(&folders, &record)
}

#[cfg(test)]
#[path = "runs_tests.rs"]
mod tests;
