//! The free-space floor, the one step of the cleanup that deletes build
//! output.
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
//! The floor reads free space with the clone store's unreferenced files
//! swept (clone_store.rs): a build file of 64 KiB or more is a clone of a
//! stored file, so deleting it frees nothing until the stored file that no
//! other file is a clone of goes too. It sweeps before its first reading and
//! after each batch of deletions, so a deletion that frees nothing reads as
//! freeing nothing, and the floor deletes no more than it must.
//!
//! What it deletes, in this order, each step only while the volume has less
//! than the target free:
//!   1. the build roots of checkouts that are gone, which nothing builds in;
//!   2. among what no claim, agent or job holds, the least recently used
//!      first, each on its own: a DerivedData entry; a file of the shared
//!      compile cache or of a compile mirror (`StoreFile`); a key of the step
//!      store or a record of the hit store; a shared cache's entry
//!      (cache_entries.rs); and, in each side or job worktree, the free ones
//!      among them, each of cargo's build copies, each Xcode tree or SwiftPM
//!      build inside a folder (trees.rs), and each build folder that holds
//!      neither;
//!   3. what is left of those worktrees' build folders, each folder whole,
//!      the least recently written first;
//!   4. the Bazel output bases of the free side worktrees (bazel_outputs.rs),
//!      each whole, the least recently written first;
//!   5. each free side worktree (free_worktrees.rs), retired whole with what
//!      is left of its build root, the least recently built first, so a
//!      shortfall smaller than a worktree takes its oldest builds before the
//!      worktree;
//!   6. the same as steps 2 and 3, in the side and job worktrees that a
//!      claim, an agent or a job holds: the copies, builds and plain folders,
//!      then the folders whole.
//!
//! It never deletes what was written or used in the last FLOOR_IDLE_MINUTES
//! (a build between two of its steps holds no file open), what a build or a
//! process uses, a shared cache's entry while any build on the host holds its
//! checkout's guard, an entry of Gradle's cache while a Gradle daemon of
//! builds runs on the host, sccache's cache (which bounds itself), or a main checkout's
//! builds, which the person runs and tests: its build folders, and each
//! DerivedData entry whose `info.plist` names a workspace in it.
//!
//! The target and the checkouts' sizes, measured on 2026-12-08 on this Mac's
//! 460 GiB APFS container (the build volume shares it with the system and the
//! person's data): the target is 30 GiB of floor plus 20 GiB of margin,
//! beside the caches (sccache 31, xcode-cas 8, gradle 3 GiB). A side
//! worktree's folders take 5-17 GiB, and one that has built every app about
//! 30 GiB; when everything left is in use the floor warns, so the person
//! frees disk.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::cache_entries::Trimmed;
use crate::checkout::{Checkout, Root};
use crate::evict::{HeldPaths, Recreate, Removal};
use crate::fail::Result;
use crate::free_worktrees::{FreeWorktree, Retiring};
use crate::manifest::{SHARED_CACHES, build_dirs};
use crate::output::note;
use crate::places::FLOOR_IDLE_MINUTES;
use crate::prune::{Run, delete_folder, derived_data};
use crate::text::{counted, human, local_minute};
use crate::tool::Tool;

/// A file of a store that the floor may delete on its own, since its loss
/// costs a later build only a compile: a file of the shared compile cache
/// (shared_cache.rs) or of a compile mirror (compile_mirror.rs).
pub struct StoreFile {
    pub path: PathBuf,
    pub bytes: u64,
    /// When a compile last used it.
    pub used: std::time::SystemTime,
}

/// Something the floor may delete, with what it takes and when a build last
/// used it, in seconds since 1970.
struct Candidate {
    what: What,
    kib: u64,
    used: i64,
}

impl Candidate {
    /// The path that holds everything deleting the candidate deletes: a
    /// free worktree's build root, or the copy's, folder's, entry's, file's
    /// or unit's own path.
    fn path(&self, places: &crate::places::Places) -> PathBuf {
        match &self.what {
            What::Free(checkout) => checkout.build_root(places),
            What::Copy { folder, paths } => paths.first().unwrap_or(folder).clone(),
            What::Folder { path, .. } | What::Entry { path, .. } | What::File { path, .. } => {
                path.clone()
            }
            What::Unit { folder, .. } => folder.path.clone(),
        }
    }
}

/// What a candidate is, and so how the floor deletes it.
enum What {
    /// A free side worktree, which the floor retires whole with what is left
    /// of its build root.
    Free(Checkout),
    /// One of cargo's build copies in the build folder <folder>.
    Copy {
        folder: PathBuf,
        paths: Vec<PathBuf>,
    },
    /// A folder the floor deletes whole: a build inside a build folder, a
    /// build folder, or a DerivedData entry.
    Folder { path: PathBuf, recreate: Recreate },
    /// An entry of the shared cache whose folder is <cache>.
    Entry { cache: PathBuf, path: PathBuf },
    /// A file of the store <store> (`StoreFile`).
    File { store: PathBuf, path: PathBuf },
    /// A unit of the store <store>, which has no cap: a key of the step store
    /// (step_store.rs) or a record of the hit store (compile_hits.rs),
    /// deleted whole unless a reader holds it.
    Unit {
        store: PathBuf,
        folder: crate::capped_store::Folder,
    },
}

/// The build folders of the side and job worktrees among <roots>, which the
/// floor may delete, split by whether a claim, an agent or a job holds their
/// worktree; a free side worktree's are unclaimed. A main checkout's and any
/// other worktree's are neither.
struct Worktrees {
    unclaimed: Vec<PathBuf>,
    claimed: Vec<PathBuf>,
}

impl Worktrees {
    fn read(roots: &[Root], retiring: &Retiring) -> Result<Worktrees> {
        let mut worktrees = Worktrees {
            unclaimed: Vec::new(),
            claimed: Vec::new(),
        };
        for root in roots {
            let Some(checkout) = &root.live else { continue };
            if !(checkout.is_side() || checkout.is_job()) {
                continue;
            }
            let folders = build_dirs(&checkout.top)?
                .into_iter()
                .map(|entry| root.path.join(entry.path))
                .filter(|folder| folder.is_dir());
            if retiring.in_use(checkout)? {
                worktrees.claimed.extend(folders);
            } else {
                worktrees.unclaimed.extend(folders);
            }
        }
        Ok(worktrees)
    }
}

/// The candidates inside <folders>, build folders: each build copy, each
/// build inside a folder, and each folder that holds neither, whole.
fn parts_of(tool: &Tool, folders: &[PathBuf]) -> Result<Vec<Candidate>> {
    // Each copy: its folder, its paths and when a build last used it.
    let mut copies: Vec<(PathBuf, Vec<PathBuf>, i64)> = Vec::new();
    let mut whole = Vec::new();
    let mut trees = Vec::new();
    for folder in folders {
        let mut parted = false;
        for profile in crate::units::profile_dirs(folder)? {
            for unit in crate::units::unit::units_in(&profile)?.list {
                if let Some(used) = unit.last_use()? {
                    parted = true;
                    copies.push((folder.clone(), unit.paths(), used));
                }
            }
        }
        for tree in crate::trees::trees_in(folder)? {
            parted = true;
            trees.push(tree.path);
        }
        if !parted {
            whole.push(folder.clone());
        }
    }
    // Every copy's paths measured in one call, then summed for each copy.
    let paths: Vec<PathBuf> = copies
        .iter()
        .flat_map(|(_, paths, _)| paths.iter().cloned())
        .collect();
    let mut sizes = crate::usage::measure_many(&paths)?.into_iter();
    let mut candidates: Vec<Candidate> = copies
        .into_iter()
        .map(|(folder, paths, used)| Candidate {
            kib: sizes
                .by_ref()
                .take(paths.len())
                .map(|measured| measured.kib)
                .sum(),
            what: What::Copy { folder, paths },
            used,
        })
        .collect();
    candidates.extend(folders_whole(tool, &trees, Recreate::No)?);
    candidates.extend(folders_whole(tool, &whole, Recreate::Yes)?);
    Ok(candidates)
}

/// <folders>, each a candidate to delete whole, used when last written; none
/// of a folder that takes 1 MiB or less, such as one the floor emptied.
fn folders_whole(tool: &Tool, folders: &[PathBuf], recreate: Recreate) -> Result<Vec<Candidate>> {
    Ok(folders
        .iter()
        .zip(tool.measure_all(folders)?)
        .filter(|(_, measured)| measured.kib > 1024)
        .map(|(path, measured)| Candidate {
            what: What::Folder {
                path: path.clone(),
                recreate,
            },
            kib: measured.kib,
            used: measured.newest.unwrap_or(0),
        })
        .collect())
}

/// The volume's free space as the floor's deletions go.
struct Free<'a> {
    tool: &'a Tool,
    run: Run,
    kib: u64,
    /// On a dry run, what each path the run would delete takes, so that a
    /// folder or worktree that holds paths it already counted counts only
    /// the rest.
    counted: BTreeMap<PathBuf, u64>,
}

impl Free<'_> {
    /// Reads the free space after deletions that took, or on a dry run would
    /// take, <kib>: empties the trash, sweeps the clone store and reads the
    /// volume, or on a dry run adds <kib> to the last reading.
    fn settle(&mut self, kib: u64) -> Result<()> {
        if self.run.dry() {
            self.kib += kib;
            return Ok(());
        }
        crate::trash::empty_now(&self.tool.places, &self.tool.deleted)?;
        crate::rustc_wrapper::clone_store::prune(self.tool, self.run)?;
        self.kib = self.tool.free_kib()?;
        Ok(())
    }

    /// What deleting <candidate> takes: its measure, less on a dry run what
    /// the run already counted inside it, which a real run deleted before
    /// it measures the candidate's folder.
    fn takes(&mut self, candidate: &Candidate) -> u64 {
        if !self.run.dry() {
            return candidate.kib;
        }
        let path = candidate.path(&self.tool.places);
        let inside: u64 = self
            .counted
            .iter()
            .filter(|(counted, _)| counted.starts_with(&path))
            .map(|(_, kib)| kib)
            .sum();
        let kib = candidate.kib.saturating_sub(inside);
        self.counted
            .retain(|counted, _| !counted.starts_with(&path));
        self.counted.insert(path, candidate.kib);
        kib
    }
}

/// What tells the floor whether something it may delete is in use, besides
/// the processes' open files and the locks it takes.
struct Users<'a> {
    /// What retiring a free side worktree checks.
    retiring: &'a Retiring,
    /// The host's build roots, whose guards the builds there hold.
    roots: &'a [PathBuf],
    /// Whether a Gradle or Kotlin daemon that a job of builds started runs
    /// on the host (gradle_daemons.rs `run_here`).
    gradle_daemons: &'a dyn Fn() -> Result<bool>,
}

/// What one batch of deletions holds while it deletes: the processes' open
/// files, and for each build folder it deletes copies in, its checkout's
/// guard and cargo's locks, or None while a build uses the folder. Before it
/// deletes a shared cache's entry it holds the guard of every build root of
/// the host, since any build may read any cache.
struct Batch<'a> {
    users: &'a Users<'a>,
    /// Whether builds' Gradle daemons run, once the batch has asked.
    gradle_daemons: Option<bool>,
    held: HeldPaths,
    /// Each build root's guard, taken once for the batch.
    guards: HashMap<PathBuf, Option<crate::units::Guard>>,
    /// Each build folder's cargo locks, or None while cargo holds one.
    locks: HashMap<PathBuf, Option<Vec<std::fs::File>>>,
    /// The copies deleted in each folder and the entries deleted in each
    /// cache, with what they took.
    copies: BTreeMap<PathBuf, (usize, u64)>,
    entries: BTreeMap<PathBuf, (usize, u64)>,
    /// The files and the units deleted in each store, with what they took.
    files: BTreeMap<PathBuf, (usize, u64)>,
    units: BTreeMap<PathBuf, (usize, u64)>,
    in_use: usize,
}

impl Batch<'_> {
    /// Does no build hold the guard of the build root <root>, which <folder>
    /// is in? Holds the guard until the batch ends.
    fn holds_guard(&mut self, root: &Path, folder: &Path) -> Result<bool> {
        if !self.guards.contains_key(root) {
            let guard = match crate::units::lock_guard_creating(folder)? {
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
            if !self.holds_guard(root, root)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Does no build use <folder>? Holds what keeps builds out of it, its
    /// checkout's guard and cargo's locks, until the batch ends.
    fn holds(&mut self, folder: &Path) -> Result<bool> {
        let root = crate::checkout::Root::holding(folder)?.unwrap_or_else(|| folder.to_path_buf());
        if !self.holds_guard(&root, folder)? {
            return Ok(false);
        }
        if !self.locks.contains_key(folder) {
            self.locks
                .insert(folder.to_path_buf(), crate::evict::cargo_locks(folder)?);
        }
        Ok(self.locks[folder].is_some())
    }

    /// Does a Gradle daemon of builds run on the host? Such a daemon keeps
    /// what it resolved from Gradle's cache for its next build, so the floor
    /// trims no entry of that cache while one runs.
    fn gradle_daemons_run(&mut self) -> Result<bool> {
        if self.gradle_daemons.is_none() {
            self.gradle_daemons = Some((self.users.gradle_daemons)()?);
        }
        Ok(self.gradle_daemons == Some(true))
    }
}

/// Deletes <candidate>, or on a dry <run> says it would, as part of <batch>;
/// returns whether it did.
fn delete(tool: &Tool, run: Run, batch: &mut Batch, candidate: &Candidate) -> Result<bool> {
    let last = local_minute(candidate.used);
    match &candidate.what {
        What::Free(checkout) => batch.users.retiring.retire(tool, checkout, run),
        What::Copy { folder, paths } => {
            if !batch.holds(folder)? {
                batch.in_use += 1;
                return Ok(false);
            }
            if !run.dry() {
                for path in paths {
                    crate::units::remove(path)?;
                }
            }
            let counts = batch.copies.entry(folder.clone()).or_default();
            counts.0 += 1;
            counts.1 += candidate.kib;
            Ok(true)
        }
        What::Folder { path, recreate } => delete_folder(
            tool,
            path,
            run,
            &format!("{}, last write {last}", human(candidate.kib)),
            *recreate,
            Removal::Now,
            "",
        ),
        What::Entry { cache, path } => {
            let gradle = cache.file_name() == Some(std::ffi::OsStr::new(crate::manifest::GRADLE));
            if !batch.holds_every_root()? || (gradle && batch.gradle_daemons_run()?) {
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
        What::File { store, path } => {
            if batch.held.holds(path) {
                batch.in_use += 1;
                return Ok(false);
            }
            if !run.dry() {
                crate::whole_file::remove_if_present(path)?;
            }
            let counts = batch.files.entry(store.clone()).or_default();
            counts.0 += 1;
            counts.1 += candidate.kib;
            Ok(true)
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
    for (folder, (count, kib)) in &batch.copies {
        note(format!(
            "{} {} ({}) in {}, the ones no build used for longest",
            run.deleted(),
            counted(*count, "build copy", "build copies"),
            human(*kib),
            folder.display()
        ));
    }
    for (cache, (count, kib)) in &batch.entries {
        note(format!(
            "{} {} ({}) of the shared cache {}, the least recently written first",
            run.deleted(),
            counted(*count, "entry", "entries"),
            human(*kib),
            cache.display()
        ));
    }
    for (store, (count, kib)) in &batch.files {
        note(format!(
            "{} {} ({}) of {}, the least recently used first",
            run.deleted(),
            counted(*count, "file", "files"),
            human(*kib),
            store.display()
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
                "build copy, cache entry, file or stored unit",
                "build copies, cache entries, files and stored units"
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
            gradle_daemons: None,
            held: HeldPaths::read(&tool.system)?,
            guards: HashMap::new(),
            locks: HashMap::new(),
            copies: BTreeMap::new(),
            entries: BTreeMap::new(),
            files: BTreeMap::new(),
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
        // The copies and the cache entries last: a whole folder's or a
        // worktree's deletion takes the guard of its checkout, which the batch
        // holds once it deletes a copy there or any cache entry.
        chosen.sort_by_key(|candidate| {
            matches!(candidate.what, What::Copy { .. } | What::Entry { .. })
        });
        let mut deleted = 0;
        for candidate in &chosen {
            if delete(tool, free.run, &mut batch, candidate)? {
                deleted += free.takes(candidate);
            }
        }
        say(free.run, &batch);
        drop(batch);
        free.settle(deleted)?;
    }
    Ok(())
}

/// The candidates of the floor's step that no claim, agent or job holds
/// (module doc, step 2): DerivedData's entries but those of a workspace in
/// one of the main checkouts <mains>, the files of the shared compile cache
/// and the compile mirrors, the units of the step store and the hit store,
/// the shared caches' entries and the parts of <worktrees>' unclaimed build
/// folders.
fn unclaimed_parts(
    tool: &Tool,
    worktrees: &Worktrees,
    mains: &[PathBuf],
) -> Result<Vec<Candidate>> {
    let mut candidates = Vec::new();
    let (_, entries) = derived_data(tool)?;
    for entry in entries {
        if let Some(workspace) = &entry.workspace
            && mains.iter().any(|top| workspace.starts_with(top))
        {
            continue;
        }
        candidates.push(Candidate {
            what: What::Folder {
                path: entry.path,
                recreate: Recreate::No,
            },
            kib: entry.kib,
            used: entry.newest,
        });
    }
    let stores = [
        (
            crate::shared_cache::data_dir(&tool.places.caches()),
            crate::shared_cache::files(&tool.places.caches())?,
        ),
        (
            crate::rustc_wrapper::compile_mirror::folder(&tool.places),
            crate::rustc_wrapper::compile_mirror::files(&tool.places)?,
        ),
    ];
    for (store, files) in stores {
        for file in files {
            candidates.push(Candidate {
                kib: file.bytes.div_ceil(1024),
                used: file
                    .used
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs() as i64),
                what: What::File {
                    store: store.clone(),
                    path: file.path,
                },
            });
        }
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
    candidates.extend(parts_of(tool, &worktrees.unclaimed)?);
    Ok(candidates)
}

/// The units of the stores that have no cap, the step store and the hit
/// store, each measured and last used when its store says.
fn store_units(tool: &Tool) -> Result<Vec<Candidate>> {
    let places = &tool.places;
    let stores = [
        (
            crate::step_store::root(places),
            crate::step_store::units(places)?,
        ),
        (
            crate::rustc_wrapper::compile_hits::root(places),
            crate::rustc_wrapper::compile_hits::units(places)?,
        ),
    ];
    let mut candidates = Vec::new();
    for (store, units) in stores {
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
/// 5), each with what is left of its build root, last used by its last build.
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
    keep_floor_with(tool, roots, run, &crate::gradle_daemons::run_here)
}

/// `keep_floor`, which asks <gradle_daemons> whether builds' Gradle daemons
/// run on the host.
fn keep_floor_with(
    tool: &Tool,
    roots: &[Root],
    run: Run,
    gradle_daemons: &dyn Fn() -> Result<bool>,
) -> Result<()> {
    let floor = tool.rules.floor_kib;
    let target = tool.rules.floor_target_kib();
    let mut free = Free {
        tool,
        run,
        kib: 0,
        counted: BTreeMap::new(),
    };
    // Every cleanup sweeps the store, whose unreferenced files are no one's
    // build output, so the floor reads what deleting build output can free.
    if !run.dry() {
        crate::trash::empty_now(&tool.places, &tool.deleted)?;
    }
    crate::rustc_wrapper::clone_store::prune(tool, run)?;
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
        gradle_daemons,
    };
    let free_worktrees = retiring.free_worktrees(tool, roots)?;
    let worktrees = Worktrees::read(roots, &retiring)?;
    let mains: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| root.live.as_ref())
        .filter(|checkout| checkout.is_main())
        .map(|checkout| checkout.top.clone())
        .collect();
    if free.kib < target {
        let parts = unclaimed_parts(tool, &worktrees, &mains)?;
        delete_lru(tool, &users, &mut free, target, parts)?;
    }
    if free.kib < target {
        let whole = folders_whole(tool, &worktrees.unclaimed, Recreate::Yes)?;
        delete_lru(tool, &users, &mut free, target, whole)?;
    }
    if free.kib < target {
        let tops: Vec<&Path> = free_worktrees
            .iter()
            .map(|worktree| worktree.checkout.top.as_path())
            .collect();
        let bases: Vec<PathBuf> =
            crate::bazel_outputs::of_checkouts(crate::bazel_outputs::list(&tool.places)?, &tops)
                .into_iter()
                .map(|base| base.path)
                .collect();
        let whole = folders_whole(tool, &bases, Recreate::No)?;
        delete_lru(tool, &users, &mut free, target, whole)?;
    }
    if free.kib < target {
        let retired = to_retire(tool, free_worktrees)?;
        delete_lru(tool, &users, &mut free, target, retired)?;
    }
    if free.kib < target {
        let parts = parts_of(tool, &worktrees.claimed)?;
        delete_lru(tool, &users, &mut free, target, parts)?;
    }
    if free.kib < target {
        let whole = folders_whole(tool, &worktrees.claimed, Recreate::Yes)?;
        delete_lru(tool, &users, &mut free, target, whole)?;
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
    warn_left(tool, roots, &worktrees, free)
}

/// Warns that the volume has only <free>, under the floor, after the floor's
/// deletions, naming the biggest build folders left, main's, and the shared
/// caches.
fn warn_left(tool: &Tool, roots: &[Root], worktrees: &Worktrees, free: u64) -> Result<()> {
    let mut lines = vec![format!(
        "builds: warning: the build volume has {} free after this cleanup, under the {} floor; under {} builds stop.",
        human(free),
        human(tool.rules.floor_kib),
        human(tool.rules.hard_floor_kib)
    )];
    lines.push(format!(
        "Every build output left is in use, was written in the last {FLOOR_IDLE_MINUTES}m, or is a main checkout's, which stays warm. The biggest build folders of the side and job worktrees:"
    ));
    let folders: Vec<PathBuf> = worktrees
        .unclaimed
        .iter()
        .chain(&worktrees.claimed)
        .cloned()
        .collect();
    let mut biggest: Vec<(PathBuf, u64)> = folders
        .iter()
        .cloned()
        .zip(
            tool.measure_all(&folders)?
                .into_iter()
                .map(|measured| measured.kib),
        )
        .collect();
    biggest.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    for (path, kib) in biggest.iter().take(8) {
        lines.push(format!("    {}  {}", human(*kib), path.display()));
    }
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
