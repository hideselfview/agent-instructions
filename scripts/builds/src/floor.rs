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
//! setup fail, rather than let the build run out of space halfway.
//!
//! The floor empties the trash before its first reading of the free space
//! and after each batch of deletions, so the floor deletes no more than it
//! must.
//!
//! What it deletes, in this order, each step only while the volume has less
//! than the target free:
//!   1. the build roots of checkouts that are gone, which nothing builds in;
//!   2. the least recently used first, each on its own: a DerivedData entry;
//!      a key of the step store; a shared cache's entry (cache_entries.rs);
//!   3. each free side worktree (free_worktrees.rs), retired whole with what
//!      is left of its build root, the least recently built first.
//!
//! It never deletes what was written or used in the last FLOOR_IDLE_MINUTES
//! (a build between two of its steps holds no file open), what a build or a
//! process uses, a shared cache's entry while any build on the host holds its
//! checkout's guard, an entry of Gradle's cache while a Gradle daemon of
//! builds runs on the host, or a main checkout's
//! builds, which the person runs and tests: each DerivedData entry whose
//! `info.plist` names a workspace in it.
//!
//! The target is 30 GiB of floor plus 20 GiB of margin on this Mac's 460 GiB
//! APFS container, which the build volume shares with the system and the
//! person's data. When everything left is in use the floor warns, so the
//! person frees disk.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::cache_entries::Trimmed;
use crate::checkout::{Checkout, Root};
use crate::evict::{HeldPaths, Recreate, Removal};
use crate::fail::Result;
use crate::free_worktrees::{FreeWorktree, Retiring};
use crate::manifest::SHARED_CACHES;
use crate::output::note;
use crate::places::FLOOR_IDLE_MINUTES;
use crate::prune::{Run, delete_folder, derived_data};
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
    /// A free side worktree, which the floor retires whole with what is left
    /// of its build root.
    Free(Checkout),
    /// A DerivedData entry, which the floor deletes whole.
    Folder { path: PathBuf },
    /// An entry of the shared cache whose folder is <cache>.
    Entry { cache: PathBuf, path: PathBuf },
    /// A unit of the step store <store>, which has no cap: a key of the step
    /// store (step_store.rs), deleted whole unless a reader holds it.
    Unit {
        store: PathBuf,
        folder: crate::capped_store::Folder,
    },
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

/// What tells the floor whether something it may delete is in use, besides
/// the processes' open files and the locks it takes.
struct Users<'a> {
    /// What retiring a free side worktree checks.
    retiring: &'a Retiring,
    /// The host's build roots, whose guards the builds there hold.
    roots: &'a [PathBuf],
}

/// What one batch of deletions holds while it deletes: the processes' open
/// files, and, before it deletes a shared cache's entry, the guard of every
/// build root of the host, since any build may read any cache.
struct Batch<'a> {
    users: &'a Users<'a>,
    held: HeldPaths,
    /// Each build root's guard, taken once for the batch.
    guards: HashMap<PathBuf, Option<crate::units::Guard>>,
    /// The entries deleted in each cache, with what they took.
    entries: BTreeMap<PathBuf, (usize, u64)>,
    /// The units deleted in each store, with what they took.
    units: BTreeMap<PathBuf, (usize, u64)>,
    in_use: usize,
}

impl Batch<'_> {
    /// Does no build hold the guard of the build root <root>? Holds the
    /// guard until the batch ends.
    fn holds_guard(&mut self, root: &Path) -> Result<bool> {
        if !self.guards.contains_key(root) {
            let guard = match crate::units::lock_guard_creating(root)? {
                crate::units::Guard::Busy => None,
                guard => Some(guard),
            };
            self.guards.insert(root.to_path_buf(), guard);
        }
        Ok(self.guards[root].is_some())
    }

    /// Does no build run on this host? Holds the guard of each build root
    /// until the batch ends, so no build starts meanwhile.
    fn holds_every_root(&mut self) -> Result<bool> {
        for root in self.users.roots {
            if !self.holds_guard(root)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Deletes <candidate>, or on a dry <run> says it would, as part of <batch>;
/// returns whether it did.
fn delete(tool: &Tool, run: Run, batch: &mut Batch, candidate: &Candidate) -> Result<bool> {
    let last = local_minute(candidate.used);
    match &candidate.what {
        What::Free(checkout) => batch.users.retiring.retire(tool, checkout, run),
        What::Folder { path } => delete_folder(
            tool,
            path,
            run,
            &format!("{}, last write {last}", human(candidate.kib)),
            Recreate::No,
            Removal::Now,
            "",
        ),
        What::Entry { cache, path } => {
            if !batch.holds_every_root()? {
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
        What::Unit { store, folder } => {
            if batch.held.holds(&folder.path)
                || !crate::capped_store::delete_unit(store, folder, run)?
            {
                batch.in_use += 1;
                return Ok(false);
            }
            let counts = batch.units.entry(store.clone()).or_default();
            counts.0 += 1;
            counts.1 += candidate.kib;
            Ok(true)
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
    for (store, (count, kib)) in &batch.units {
        note(format!(
            "{} {} ({}) of the store {}, the least recently used first",
            run.deleted(),
            counted(*count, "unit", "units"),
            human(*kib),
            store.display()
        ));
    }
    if batch.in_use > 0 {
        note(format!(
            "kept {} that a build, a process, a reader or a writer's lock uses",
            counted(
                batch.in_use,
                "cache entry, file or stored unit",
                "cache entries, files and stored units"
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
    users: &Users,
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
            users,
            held: HeldPaths::read(&tool.system)?,
            guards: HashMap::new(),
            entries: BTreeMap::new(),
            units: BTreeMap::new(),
            in_use: 0,
        };
        let mut chosen = Vec::new();
        let mut takes = 0;
        while takes < lacks {
            let Some(candidate) = left.next() else { break };
            takes += candidate.kib;
            chosen.push(candidate);
        }
        // The cache entries last: a worktree's deletion takes the guard of
        // its checkout, which the batch holds once it deletes a cache entry.
        chosen.sort_by_key(|candidate| matches!(candidate.what, What::Entry { .. }));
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
/// the units of the step store and the shared caches' entries.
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
    candidates.extend(store_units(tool)?);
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
    Ok(candidates)
}

/// The units of the step store, which has no cap, each measured and last
/// used when the store says.
fn store_units(tool: &Tool) -> Result<Vec<Candidate>> {
    let places = &tool.places;
    let store = crate::step_store::root(places);
    let units = crate::step_store::units(places)?;
    let mut candidates = Vec::new();
    {
        let paths: Vec<PathBuf> = units.iter().map(|unit| unit.folder.path.clone()).collect();
        for (unit, measured) in units.into_iter().zip(tool.measure_all(&paths)?) {
            // A unit gone since the listing holds nothing.
            let Some(used) = crate::capped_store::used_at(unit.last_use, measured.newest) else {
                continue;
            };
            candidates.push(Candidate {
                kib: measured.kib,
                used,
                what: What::Unit {
                    store: store.clone(),
                    folder: unit.folder,
                },
            });
        }
    }
    Ok(candidates)
}

/// The <free> side worktrees as candidates to retire whole (module doc, step
/// 3), each with what is left of its build root, last used by its last build.
fn to_retire(tool: &Tool, free: Vec<FreeWorktree>) -> Result<Vec<Candidate>> {
    let roots: Vec<PathBuf> = free
        .iter()
        .map(|worktree| worktree.checkout.build_root(&tool.places))
        .collect();
    Ok(free
        .into_iter()
        .zip(tool.measure_all(&roots)?)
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
pub fn keep_floor(tool: &Tool, roots: &[Root], run: Run) -> Result<()> {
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
    let gone: Vec<&Root> = roots.iter().filter(|root| root.live.is_none()).collect();
    let gone_paths: Vec<PathBuf> = gone.iter().map(|root| root.path.clone()).collect();
    for (root, measured) in gone.into_iter().zip(tool.measure_all(&gone_paths)?) {
        if free.kib >= target {
            break;
        }
        let why = format!("{}; its checkout is gone", human(measured.kib));
        if delete_folder(tool, &root.path, run, &why, Recreate::No, Removal::Now, "")? {
            free.settle(measured.kib)?;
        }
    }
    let retiring = Retiring::read(tool, roots)?;
    let build_roots: Vec<PathBuf> = roots.iter().map(|root| root.path.clone()).collect();
    let users = Users {
        retiring: &retiring,
        roots: &build_roots,
    };
    let free_worktrees = retiring.free_worktrees(tool, roots)?;
    let mains: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| root.live.as_ref())
        .filter(|checkout| checkout.is_main())
        .map(|checkout| checkout.top.clone())
        .collect();
    if free.kib < target {
        let parts = used_parts(tool, &mains)?;
        delete_lru(tool, &users, &mut free, target, parts)?;
    }
    if free.kib < target {
        let retired = to_retire(tool, free_worktrees)?;
        delete_lru(tool, &users, &mut free, target, retired)?;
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
    warn_left(tool, roots, free)
}

/// Warns that the volume has only <free>, under the floor, after the floor's
/// deletions, naming main's build folders and the shared caches.
fn warn_left(tool: &Tool, roots: &[Root], free: u64) -> Result<()> {
    let mut lines = vec![format!(
        "builds: warning: the build volume has {} free after this cleanup, under the {} floor; under {} builds stop.",
        human(free),
        human(tool.rules.floor_kib),
        human(tool.rules.hard_floor_kib)
    )];
    lines.push(format!(
        "Every DerivedData entry, cache entry and stored unit left is in use, was written in the last {FLOOR_IDLE_MINUTES}m, or is a main checkout's, which stays warm."
    ));
    let warm: Vec<PathBuf> = roots
        .iter()
        .filter(|root| root.live.as_ref().is_some_and(Checkout::is_main))
        .map(|root| root.path.clone())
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
