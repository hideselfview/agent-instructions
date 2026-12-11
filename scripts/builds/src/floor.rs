//! The free-space floor, the step of the cleanup that deletes build output to
//! make room.
//!
//! builds keeps every build's output, so that each folder on each Mac starts
//! warm and stays warm, until the volume has less than the floor free: a
//! checkout with every platform built is 45-52 GB, and the build volume
//! shares its APFS pool with the main disk. Then the floor deletes build
//! output, the least recently used first, until the volume has the floor plus
//! its margin free, so the next build's writes don't take the volume under
//! the floor again at once. If it can't reach the floor it warns, naming the
//! biggest folders, and the build goes on. Only under the hard floor does
//! `builds bazel` fail, rather than let the build run out of space halfway.
//!
//! The floor empties the trash before its first reading of the free space
//! and after each batch of deletions, so the floor deletes no more than it
//! must.
//!
//! What it deletes, in this order, each step only while the volume has less
//! than the target free:
//!   1. the least recently used first, each on its own: a DerivedData entry;
//!      a shared cache's entry (cache_entries.rs); an entry of Bazel's repo
//!      contents cache (repo_contents.rs);
//!   2. each free side worktree (free_worktrees.rs), retired whole, the least
//!      recently built first.
//!
//! It never deletes what was written or used in the last FLOOR_IDLE_MINUTES
//! (a build between two of its steps holds no file open), what a process uses,
//! a shared cache's or the repo contents cache's entry while a Bazel invocation
//! of builds runs on the host,
//! or a main checkout's builds, which the person runs and tests: each
//! DerivedData entry whose `info.plist` names a workspace in it.
//!
//! The target is 30 GiB of floor plus 20 GiB of margin on this Mac's 460 GiB
//! APFS container, which the build volume shares with the system and the
//! person's data. When everything left is in use the floor warns, so the
//! person frees disk.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::cache_entries::Trimmed;
use crate::checkout::Checkout;
use crate::evict::{HeldPaths, Removal};
use crate::fail::Result;
use crate::free_worktrees::{FreeWorktree, Retiring};
use crate::output::note;
use crate::places::{FLOOR_IDLE_MINUTES, Places};
use crate::prune::{Run, delete_folder, derived_data};
use crate::shared_caches::SHARED_CACHES;
use crate::text::{counted, human, local_minute};
use crate::tool::Tool;

/// Something the floor may delete, with what it takes and when a build last
/// used it, in seconds since 1970.
struct Candidate {
    what: What,
    kib: u64,
    used: i64,
}

/// What a candidate is, and so how the floor deletes it.
enum What {
    /// A free side worktree, which the floor retires whole.
    Free(Checkout),
    /// A DerivedData entry, which the floor deletes whole.
    Folder { path: PathBuf },
    /// An entry of the shared cache whose folder is <cache>.
    Entry { cache: PathBuf, path: PathBuf },
    /// An entry of Bazel's repo contents cache (repo_contents.rs).
    RepoContents { path: PathBuf },
}

/// The volume's free space as the floor's deletions go.
struct Free<'a> {
    tool: &'a Tool,
    run: Run,
    kib: u64,
}

impl Free<'_> {
    /// Reads the free space after deletions that took, or on a dry run would
    /// take, <kib>: empties the trash and reads the volume, or on a dry run adds <kib> to the last reading.
    fn settle(&mut self, kib: u64) -> Result<()> {
        if self.run.dry() {
            self.kib += kib;
            return Ok(());
        }
        crate::trash::empty_now(&self.tool.places, &self.tool.deleted)?;
        self.kib = self.tool.free_kib()?;
        Ok(())
    }
}

/// What one batch of deletions holds while it deletes: the processes' open
/// files, read once, and whether a build runs on the host.
struct Batch<'a> {
    /// What retiring a free side worktree checks.
    retiring: &'a Retiring,
    held: HeldPaths,
    /// Whether no Bazel invocation of builds runs, read once, before the
    /// batch deletes its first shared cache's entry, since any build may read
    /// any cache.
    idle: Option<bool>,
    /// The entries deleted in each cache, with what they took.
    entries: BTreeMap<PathBuf, (usize, u64)>,
    /// The repo contents cache's entries deleted, with what they took.
    repo_contents: (usize, u64),
    in_use: usize,
}

impl Batch<'_> {
    /// Does no Bazel invocation of builds run on this host? One that builds
    /// cannot read counts as running.
    fn no_build_runs(&mut self, places: &Places) -> Result<bool> {
        if let Some(idle) = self.idle {
            return Ok(idle);
        }
        let (running, unread) = crate::bazel::running(places)?;
        let idle = running.is_empty() && unread.is_empty();
        self.idle = Some(idle);
        Ok(idle)
    }
}

/// Deletes <candidate>, or on a dry <run> says it would, as part of <batch>;
/// returns whether it did.
fn delete(tool: &Tool, run: Run, batch: &mut Batch, candidate: &Candidate) -> Result<bool> {
    let last = local_minute(candidate.used);
    match &candidate.what {
        What::Free(checkout) => batch.retiring.retire(tool, checkout, run),
        What::Folder { path } => delete_folder(
            tool,
            path,
            run,
            &format!("{}, last write {last}", human(candidate.kib)),
            Removal::Now,
            "",
        ),
        What::RepoContents { path } => {
            // A build reads any entry, and no lock file says which, so none
            // goes while one runs; a process with a file open in one keeps it.
            if !batch.no_build_runs(&tool.places)? {
                batch.in_use += 1;
                return Ok(false);
            }
            if batch.held.holds(path) {
                batch.in_use += 1;
                return Ok(false);
            }
            crate::repo_contents::delete(path, run)?;
            batch.repo_contents.0 += 1;
            batch.repo_contents.1 += candidate.kib;
            Ok(true)
        }
        What::Entry { cache, path } => {
            if !batch.no_build_runs(&tool.places)? {
                batch.in_use += 1;
                return Ok(false);
            }
            match crate::cache_entries::delete(path, &batch.held, run)? {
                Trimmed::Deleted => {
                    let counts = batch.entries.entry(cache.clone()).or_default();
                    counts.0 += 1;
                    counts.1 += candidate.kib;
                    Ok(true)
                }
                Trimmed::InUse => {
                    batch.in_use += 1;
                    Ok(false)
                }
            }
        }
    }
}

/// Says what <batch> deleted that it named no path of.
fn say(run: Run, batch: &Batch) {
    for (cache, (count, kib)) in &batch.entries {
        note(format!(
            "{} {} ({}) of the shared cache {}, the least recently written first",
            run.deleted(),
            counted(*count, "entry", "entries"),
            human(*kib),
            cache.display()
        ));
    }
    if batch.repo_contents.0 > 0 {
        note(format!(
            "{} {} ({}) of Bazel's repo contents cache, the longest unused first",
            run.deleted(),
            counted(batch.repo_contents.0, "entry", "entries"),
            human(batch.repo_contents.1)
        ));
    }
    if batch.in_use > 0 {
        note(format!(
            "kept {} that a build, a process or a writer's lock uses",
            counted(
                batch.in_use,
                "cache entry or file",
                "cache entries and files"
            )
        ));
    }
}

/// Deletes <candidates>, the least recently used first, skipping each used
/// in the last FLOOR_IDLE_MINUTES, until the volume has <target> free. It
/// deletes in batches, each of candidates that take what the volume lacks,
/// and reads the free space again after each (`Free::settle`).
fn delete_lru(
    tool: &Tool,
    retiring: &Retiring,
    free: &mut Free,
    target: u64,
    mut candidates: Vec<Candidate>,
) -> Result<()> {
    let since = tool.now - (FLOOR_IDLE_MINUTES * 60) as i64;
    candidates.retain(|candidate| candidate.used <= since);
    candidates.sort_by_key(|candidate| candidate.used);
    let mut left = candidates.into_iter().peekable();
    while free.kib < target && left.peek().is_some() {
        let lacks = target - free.kib;
        let mut batch = Batch {
            retiring,
            held: HeldPaths::read(&tool.system)?,
            idle: None,
            entries: BTreeMap::new(),
            repo_contents: (0, 0),
            in_use: 0,
        };
        let mut chosen = Vec::new();
        let mut takes = 0;
        while takes < lacks {
            let Some(candidate) = left.next() else { break };
            takes += candidate.kib;
            chosen.push(candidate);
        }
        let mut deleted = 0;
        for candidate in &chosen {
            if delete(tool, free.run, &mut batch, candidate)? {
                deleted += candidate.kib;
            }
        }
        say(free.run, &batch);
        drop(batch);
        free.settle(deleted)?;
    }
    Ok(())
}

/// The candidates of the floor's second step (module doc): DerivedData's
/// entries but those of a workspace in one of the main checkouts <mains>,
/// and the shared caches' entries.
fn used_parts(tool: &Tool, mains: &[PathBuf]) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    let (_, entries) = derived_data(tool)?;
    for entry in entries {
        if let Some(workspace) = &entry.workspace
            && mains.iter().any(|top| workspace.starts_with(top))
        {
            continue;
        }
        candidates.push(Candidate {
            what: What::Folder { path: entry.path },
            kib: entry.kib,
            used: entry.newest,
        });
    }
    for entry in crate::cache_entries::all_entries(tool)? {
        candidates.push(Candidate {
            what: What::Entry {
                cache: entry.cache,
                path: entry.path,
            },
            kib: entry.measured.kib,
            used: entry.measured.newest.unwrap_or(0),
        });
    }
    for entry in crate::repo_contents::entries(tool, &tool.places.repo_contents_cache())? {
        candidates.push(Candidate {
            what: What::RepoContents { path: entry.path },
            kib: entry.kib,
            used: entry.used,
        });
    }
    Ok(candidates)
}

/// The <free> side worktrees as candidates to retire whole (module doc, step
/// 2), each with what its checkout takes, last used by its last build.
fn to_retire(tool: &Tool, free: Vec<FreeWorktree>) -> Result<Vec<Candidate>> {
    let tops: Vec<PathBuf> = free
        .iter()
        .map(|worktree| worktree.checkout.top.clone())
        .collect();
    Ok(free
        .into_iter()
        .zip(tool.measure_all(&tops)?)
        .map(|(worktree, measured)| Candidate {
            kib: measured.kib,
            used: worktree.built.unwrap_or(0),
            what: What::Free(worktree.checkout),
        })
        .collect())
}

/// Brings the volume's free space up to the target, the floor plus its
/// margin, once it is under the floor, as the module doc says. Says what it
/// deleted and the free space after. When everything left is in use, freshly
/// written or main's and the volume is still under the floor, it warns,
/// naming the biggest folders. Only the cleanup service calls this
/// (cleanup.rs). A dry <run> deletes nothing and says what it would delete.
pub fn keep_floor(tool: &Tool, checkouts: &[Checkout], run: Run) -> Result<()> {
    let floor = tool.rules.floor_kib;
    let target = tool.rules.floor_target_kib();
    let mut free = Free { tool, run, kib: 0 };
    if !run.dry() {
        crate::trash::empty_now(&tool.places, &tool.deleted)?;
    }
    free.kib = tool.free_kib()?;
    let start = free.kib;
    if start >= floor {
        return Ok(());
    }
    note(format!(
        "the build volume has {} free, under the {} floor; {} build output, the least recently used first, until it has {} free",
        human(start),
        human(floor),
        if run.dry() {
            "a real run would delete"
        } else {
            "deleting"
        },
        human(target)
    ));
    let retiring = Retiring::read(tool, checkouts)?;
    let free_worktrees = retiring.free_worktrees(tool, checkouts)?;
    let mains = crate::health::mains_of(checkouts);
    if free.kib < target {
        let parts = used_parts(tool, &mains)?;
        delete_lru(tool, &retiring, &mut free, target, parts)?;
    }
    if free.kib < target {
        let retired = to_retire(tool, free_worktrees)?;
        delete_lru(tool, &retiring, &mut free, target, retired)?;
    }
    let free = free.kib;
    note(format!(
        "{} {}; the build volume {} {} free, against a target of {}",
        if run.dry() {
            "would free about"
        } else {
            "freed"
        },
        human(free.saturating_sub(start)),
        if run.dry() { "would have" } else { "has" },
        human(free),
        human(target)
    ));
    if free >= floor {
        return Ok(());
    }
    warn_left(tool, &mains, free)
}

/// Warns that the volume has only <free>, under the floor, after the floor's
/// deletions, naming the output bases of the main checkouts <mains> and the
/// shared caches.
fn warn_left(tool: &Tool, mains: &[PathBuf], free: u64) -> Result<()> {
    let mut lines = vec![format!(
        "builds: warning: the build volume has {} free after this cleanup, under the {} floor; under {} builds stop.",
        human(free),
        human(tool.rules.floor_kib),
        human(tool.rules.hard_floor_kib)
    )];
    lines.push(format!(
        "Every DerivedData entry and cache entry left is in use, was written in the last {FLOOR_IDLE_MINUTES}m, or is a main checkout's, which stays warm."
    ));
    let bases = crate::bazel_outputs::by_checkout(&tool.places)?;
    let warm: Vec<PathBuf> = mains
        .iter()
        .filter_map(|top| bases.get(top).cloned())
        .collect();
    let caches: Vec<PathBuf> = SHARED_CACHES
        .iter()
        .map(|cache| tool.places.caches().join(cache.name))
        .filter(|dir| dir.is_dir())
        .collect();
    let derived = tool.places.derived_data();
    let mut asked = vec![derived.clone()];
    asked.extend(warm.iter().cloned());
    asked.extend(caches.iter().cloned());
    let mut kib = tool
        .measure_all(&asked)?
        .into_iter()
        .map(|measured| measured.kib);
    let derived_kib = kib.next().expect("measured");
    if derived.is_dir() {
        lines.push(format!(
            "    {}  {} (the main checkouts' entries, and entries in use or written lately)",
            human(derived_kib),
            derived.display()
        ));
    }
    lines.push("Kept warm:".to_string());
    for path in &warm {
        lines.push(format!(
            "    {}  {}",
            human(kib.next().expect("measured")),
            path.display()
        ));
    }
    lines.push("Shared caches, with the entries in use or written lately:".to_string());
    for dir in &caches {
        lines.push(format!(
            "    {}  {}",
            human(kib.next().expect("measured")),
            dir.display()
        ));
    }
    lines.push("Retire finished side worktrees (builds retire).".to_string());
    crate::output::warn(lines.join("\n"));
    Ok(())
}

#[cfg(test)]
#[path = "floor_tests.rs"]
mod tests;
