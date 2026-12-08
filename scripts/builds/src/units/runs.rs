//! Build copies that no recent `builds cargo` run of a worktree used.
//!
//! A worktree that is no app checkout has no builds to count (room.rs), so
//! its window is its runs of cargo, one record for each kind of run (`check`,
//! `clippy`, `test`, `nextest run`): each kind keeps the starts of its last
//! `RUNS_KEPT` runs in the build root's `RECORD`. A `check` run reads none of
//! the copies a `clippy` run does, so one window over every run would delete
//! the copies of a kind that has not run lately. A copy is deleted only when
//! no kind's window used it, and every kind must have filled its window
//! first: a kind with fewer recorded runs may have used any copy older than
//! its record, and a copy records no kind.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::room::delete_copies;
use crate::fail::Result;
use crate::text::human;

/// The file in a worktree's build root that holds the starts of each kind of
/// run's last runs.
pub const RECORD: &str = ".builds-runs.json";

/// The file whose exclusive lock serializes writes of the record.
const RECORD_LOCK: &str = ".builds-runs.lock";

/// How many of a kind's last runs make its window.
pub const RUNS_KEPT: usize = 10;

/// The starts of each kind's last runs, oldest first.
pub type Record = BTreeMap<String, Vec<i64>>;

/// Does cargo's <subcommand> (words) compile units a later run can reuse? A
/// mutants run is read by no recorder, and an install builds in a target
/// folder of its own.
pub fn compiles(subcommand: &[String]) -> bool {
    matches!(
        subcommand.first().map(String::as_str),
        Some(
            "build"
                | "check"
                | "clippy"
                | "doc"
                | "rustc"
                | "rustdoc"
                | "test"
                | "bench"
                | "run"
                | "nextest"
        )
    )
}

/// The time before which no copy was used by a run in any kind's window: the
/// start of the oldest run of the kinds' windows, once every kind has
/// `RUNS_KEPT` runs recorded; None before that.
pub fn unused_before(record: &Record) -> Option<i64> {
    record
        .values()
        .map(|starts| (starts.len() >= RUNS_KEPT).then(|| starts[0]))
        .collect::<Option<Vec<i64>>>()?
        .into_iter()
        .min()
}

/// Records, in <root>'s `RECORD`, a run of <kind> that started at <start>,
/// and returns `unused_before` of the record with it.
pub fn count_run(root: &Path, kind: &str, start: i64) -> Result<Option<i64>> {
    let _lock = crate::flock::lock_creating(&root.join(RECORD_LOCK), libc::LOCK_EX)?;
    let file = root.join(RECORD);
    let mut record: Record = crate::readings_file::read_value(&file)?;
    let starts = record.entry(kind.to_string()).or_default();
    starts.push(start);
    let over = starts.len().saturating_sub(RUNS_KEPT);
    starts.drain(..over);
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
            "deleted {count} build {} ({}) that none of the last {RUNS_KEPT} runs of each kind of cargo run used",
            if count == 1 { "copy" } else { "copies" },
            human(kib)
        )
    }))
}

/// Counts the run of <kind> that started at <start> in the worktree
/// <checkout> and, when no kind's window used them, deletes the build copies
/// in the folders of its manifest, as long as no other `builds cargo` run
/// holds the checkout's guard: a copy that run is about to reuse is old
/// until it reports it. A skipped deletion leaves the copies for a later
/// run's.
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
    let super::Guard::Held(_guard) = super::lock_guard_creating(&root)? else {
        return Ok(None);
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
