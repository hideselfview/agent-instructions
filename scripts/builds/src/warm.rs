//! A checkout's empty cargo build folders, filled from a warm checkout's.
//!
//! A worktree whose `target` is empty spends its first clippy or test
//! build on the third-party build scripts and proc-macros sccache never
//! caches (aws-lc-sys, libsqlite3-sys with bindgen, async-trait: 57-105 s of
//! hook clippy against 12.9 s warm). The build volume is APFS, so
//! `clonefile(2)` copies another checkout's folder in one call, sharing
//! blocks until either side writes. Every build that starts in an empty
//! folder does that: `builds new` for the worktree it hands out, `builds
//! setup` (which a host's job worktree runs when an app build claims it), and
//! `builds cargo` for a folder the cleanup emptied after the hand-out. A
//! folder is one of the manifest's build folders that a sibling's same folder
//! holds a cargo profile in (`target`, and the lane folders `target-ios`,
//! `target-macos`, `target-android`); the others are never cloned.
//!
//! Source choice, for each empty folder: among the repo's other checkouts
//! (main's folder is only read) whose same folder holds a built profile and
//! fits the folder's cap, the one whose committed Cargo.lock is origin/main's
//! (same dependencies the worktree will build), then the one with the most
//! units built (units with a fingerprint folder in a profile, as prune lists
//! them),
//! then the one whose last `builds cargo` build finished most recently
//! (`.after-build.log`, written as each build exits). A copy is taken while
//! holding the source's guard (`units::GUARD`, what `builds cargo` holds
//! while cargo runs and an app build's job holds for its whole run) and every
//! `.cargo-lock` of its folder, exclusively, so the clone is a state cargo
//! itself left and no build starts in the source meanwhile.
//! A source a build holds is passed over for the next; when every candidate is
//! building, the call waits on the best one's guard and cargo locks, which
//! each build drops when it ends (no time limit, no retry), so a new folder
//! starts warm rather than cold. A source whose folder no longer holds a build
//! when the wait ends (a cleanup deleted it meanwhile) gives way to the next.
//!
//! Cargo calls a source file changed when its mtime is newer than the build's
//! record, and a fresh checkout stamps every file with the checkout's time, so
//! the cloned fingerprints would all read stale: every workspace crate's build
//! script reruns, and each crate above it is compiled again (path crates are
//! cached by sccache per path, so a new worktree misses). After the clone,
//! every tracked file of the new worktree that is byte for byte the source
//! checkout's gets the source's mtime, which makes the new tree look as the
//! source's did when it was built; a file that differs keeps its new mtime and
//! is rebuilt, as it must be. git's index then records the new times, so a
//! later forced checkout leaves the unchanged files as they are.
//!
//! A build script that reads a path from its environment (ffmpeg-sys-next's
//! FFMPEG_DIR) prints it in a `cargo:` line, and cargo's record of the run
//! does not name the variable, so the clone would keep the source's path in
//! its links and fail once that checkout is removed. Before the clone is
//! placed, the record of each run whose `cargo:` lines name another checkout
//! is deleted from it (`OtherCheckouts::forget_runs_in`), and cargo runs those
//! scripts again. A path in the run's own OUT_DIR does not count: cargo
//! replaces the OUT_DIR the run recorded (`root-output`) with the clone's when
//! it reads the lines, so the C libraries that aws-lc-sys and libsqlite3-sys
//! build there are reused.
//!
//! The clone is made beside its destination and renamed over the empty folder,
//! so the folder is empty or whole. Every incremental folder is then deleted,
//! whatever its age: the clone's folders were written by the source's builds
//! (a new directory in a clone has a new mtime, so each would otherwise pass
//! for written just now and stay for the idle hours), and a side worktree's
//! builds name other crate paths. The same prune `setup` runs then deletes the
//! rest of what a side worktree's builds never read.

use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::checkout::{Checkout, Root};
use crate::evict::{cargo_locks, wait_cargo_locks};
use crate::fail;
use crate::fail::{Context, Result};
use crate::flock::lock_creating;
use crate::manifest::{BuildDir, build_dirs};
use crate::output::note;
use crate::tool::Tool;
use crate::units::other_checkouts::OtherCheckouts;
use crate::units::unit::built_count;
use crate::units::{GUARD, Guard, lock_guard_creating, profile_dirs};

/// A checkout whose host `target` could be cloned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Its build root.
    pub root: PathBuf,
    /// The build folder cloned, relative to the root: `target`,
    /// `target-ios`.
    pub folder: String,
    /// Its working tree: the sources its `target` was built from.
    pub top: PathBuf,
    /// Does its committed Cargo.lock equal origin/main's?
    pub same_lock: bool,
    /// How many units its debug profile holds a fingerprint for: a target a
    /// recent small build touched holds a few hundred, one that has run the
    /// hook's clippy holds the whole dependency tree.
    pub units: usize,
    /// When its last `builds cargo` build finished, in seconds since 1970; 0
    /// when none is recorded.
    pub finished: i64,
}

/// Best source first: origin/main's dependencies, then the most units built
/// (the clone saves what was built, so a recent build of one small crate must
/// not outrank a target that holds the whole tree), then the newest build.
pub fn rank(candidates: &mut [Candidate]) {
    candidates.sort_by(|a, b| {
        (
            !a.same_lock,
            std::cmp::Reverse(a.units),
            -a.finished,
            &a.root,
        )
            .cmp(&(
                !b.same_lock,
                std::cmp::Reverse(b.units),
                -b.finished,
                &b.root,
            ))
    });
}

/// What a taken source holds until the clone is made.
pub struct Held {
    pub candidate: Candidate,
    _hold: Hold,
}

/// A source checkout's guard and the cargo locks of some of its folders.
pub struct Hold {
    _guard: Guard,
    _locks: Vec<File>,
}

/// The source's guard and cargo locks taken without waiting; None when a
/// build holds either.
fn try_hold(candidate: &Candidate) -> Result<Option<Held>> {
    let guard = match lock_guard_creating(&candidate.root)? {
        Guard::Busy => return Ok(None),
        guard => guard,
    };
    let Some(locks) = cargo_locks(&candidate.root.join(&candidate.folder))? else {
        return Ok(None);
    };
    Ok(Some(Held {
        candidate: candidate.clone(),
        _hold: Hold {
            _guard: guard,
            _locks: locks,
        },
    }))
}

/// The source's guard and cargo locks, waiting while a build holds either;
/// None when its build root is gone or, once the wait ends, its folder holds
/// no build.
fn wait_hold(candidate: &Candidate) -> Result<Option<Held>> {
    if !candidate.root.is_dir() {
        return Ok(None);
    }
    let guard = lock_creating(&candidate.root.join(GUARD), libc::LOCK_EX)?;
    let folder = candidate.root.join(&candidate.folder);
    let locks = wait_cargo_locks(&folder)?;
    if profile_dirs(&folder)?.is_empty() {
        return Ok(None);
    }
    Ok(Some(Held {
        candidate: candidate.clone(),
        _hold: Hold {
            _guard: Guard::Held(guard),
            _locks: locks,
        },
    }))
}

/// Clones <from> to <to>, an empty folder, as one step: the clone is made
/// beside <to>, its build script runs that name a checkout but <others>' own
/// outside their own OUT_DIR are forgotten (`OtherCheckouts::forget_runs_in`),
/// and it is renamed over <to>, so <to> is empty or whole. A clone that fails is deleted, and a failure to delete it is part of
/// the error.
fn clone_into_place(from: &Path, to: &Path, others: &OtherCheckouts) -> Result<()> {
    let staging = to.with_file_name(format!(
        ".{}.warm.{}",
        crate::checkout::file_name(to),
        crate::text::staged_suffix()
    ));
    let cloned = clone_dir(from, &staging)
        .and_then(|()| others.forget_runs_in(&staging))
        .and_then(|()| {
            std::fs::rename(&staging, to)
                .context(|| format!("moving the clone into {}", to.display()))
        });
    if cloned.is_err() {
        let removed = match std::fs::remove_dir_all(&staging) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(error).context(|| format!("deleting the failed clone {}", staging.display()))
            }
            _ => Ok(()),
        };
        return crate::fail::with_cleanup(cloned, removed);
    }
    Ok(())
}

/// Takes the best candidate no build holds; when a build holds every one,
/// waits for the best one's build to end and takes it. None when there is no
/// candidate, or when each one's folder was deleted before its wait ended:
/// the caller's first build is cold.
pub fn acquire(ranked: &[Candidate]) -> Result<Option<Held>> {
    for candidate in ranked {
        if let Some(held) = try_hold(candidate)? {
            return Ok(Some(held));
        }
    }
    for candidate in ranked {
        note(format!(
            "waiting for the build in {} to end, to clone its {}",
            candidate.root.display(),
            candidate.folder
        ));
        if let Some(held) = wait_hold(candidate)? {
            return Ok(Some(held));
        }
    }
    Ok(None)
}

/// clonefile(2)'s CLONE_NOFOLLOW (sys/clonefile.h): a link at the top is cloned
/// as a link, never followed.
#[cfg(target_os = "macos")]
const CLONE_NOFOLLOW: u32 = 0x0001;

/// Off macOS no side worktree is handed out: `builds new` runs on the Mac
/// the person works on.
#[cfg(not(target_os = "macos"))]
pub(crate) fn clone_dir(source: &Path, _staging: &Path) -> Result<()> {
    fail!(
        "cloning {} needs macOS's clonefile, and this machine runs Linux",
        source.display()
    )
}

/// Clones <source> to <staging> (which must not exist).
#[cfg(target_os = "macos")]
pub(crate) fn clone_dir(source: &Path, staging: &Path) -> Result<()> {
    use std::ffi::CString;
    let from = CString::new(source.as_os_str().as_bytes()).expect("a path holds no NUL");
    let to = CString::new(staging.as_os_str().as_bytes()).expect("a path holds no NUL");
    if unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), CLONE_NOFOLLOW) } != 0 {
        fail!(
            "cloning {} to {}: {}",
            source.display(),
            staging.display(),
            std::io::Error::last_os_error()
        );
    }
    match_dir_times(source, staging)
}

/// Gives each folder under <to>, and <to> itself, the modification time of the
/// same folder under <from>, which a clone is of. clonefile(2) keeps a cloned
/// file's times but gives each cloned folder the time of the clone, and
/// builds reads a build copy's last use from its fingerprint folder's time
/// (units/mod.rs), so without this every copy in a clone looks used at the
/// moment of the clone and the rules that delete the copies no build used for
/// hours wait that long again. A folder <to> lacks is an error.
#[cfg(target_os = "macos")]
fn match_dir_times(from: &Path, to: &Path) -> Result<()> {
    for entry in std::fs::read_dir(from).context(|| format!("listing {}", from.display()))? {
        let entry = entry.context(|| format!("listing {}", from.display()))?;
        let is_dir = entry
            .file_type()
            .context(|| format!("reading {}", entry.path().display()))?
            .is_dir();
        if is_dir {
            match_dir_times(&entry.path(), &to.join(entry.file_name()))?;
        }
    }
    let when = std::fs::metadata(from)
        .and_then(|meta| meta.modified())
        .context(|| format!("reading the time of {}", from.display()))?;
    std::fs::File::open(to)
        .and_then(|folder| folder.set_modified(when))
        .context(|| format!("setting the time of {}", to.display()))
}

pub(crate) fn is_empty_dir(dir: &Path) -> Result<bool> {
    Ok(std::fs::read_dir(dir)
        .context(|| format!("listing {}", dir.display()))?
        .next()
        .is_none())
}

/// Every other checkout of <checkout>'s repo whose build folder <entry> holds
/// a built cargo profile and fits <entry>'s cap, unranked. <roots> are the
/// build roots of the volume.
fn candidates(
    tool: &Tool,
    checkout: &Checkout,
    entry: &BuildDir,
    roots: &[Root],
) -> Result<Vec<Candidate>> {
    let dest_root = checkout.build_root(&tool.places);
    let wanted = revision_in(&checkout.top, "origin/main:Cargo.lock")?;
    let mut found: Vec<(&Root, &Checkout, Vec<PathBuf>)> = Vec::new();
    for root in roots {
        let Some(live) = root.live.as_ref() else {
            continue;
        };
        if live.main != checkout.main || root.path == dest_root {
            continue;
        }
        let profiles = profile_dirs(&root.path.join(&entry.path))?;
        if profiles.is_empty() {
            continue;
        }
        found.push((root, live, profiles));
    }
    let folders: Vec<PathBuf> = found
        .iter()
        .map(|(root, _, _)| root.path.join(&entry.path))
        .collect();
    let sizes = tool.measure_all(&folders)?;
    let mut candidates = Vec::new();
    for ((root, live, profiles), size) in found.into_iter().zip(sizes) {
        // A clone over the cap would be deleted whole by the next prune.
        if size.kib > entry.cap_kib() {
            continue;
        }
        let finished = std::fs::metadata(root.path.join(".after-build.log"))
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs() as i64);
        let mut units = 0;
        for profile in &profiles {
            units += built_count(profile)?;
        }
        candidates.push(Candidate {
            top: live.top.clone(),
            folder: entry.path.clone(),
            units,
            same_lock: revision_in(&live.top, "HEAD:Cargo.lock")? == wanted,
            root: root.path.clone(),
            finished,
        });
    }
    Ok(candidates)
}

/// The object ID <rev> names in the repository of <dir>; None when it names
/// none.
fn revision_in(dir: &Path, rev: &str) -> Result<Option<String>> {
    crate::git::resolve_revision_with(git_in(dir)?, dir, rev)
}

/// A git command in <dir> that answers for the repository of <dir>, whatever
/// repository the caller's environment names: a pre-commit hook's check runs
/// `builds cargo` with git's variables for the commit being made.
fn git_in(dir: &Path) -> Result<Command> {
    let mut command = boards::git(dir);
    crate::checkout::without_git_variables(&mut command)?;
    Ok(command)
}

/// Gives each tracked file of <dest_top> that is byte for byte the same file of
/// <source_top> that file's mtime. A file the source lacks, a link, or a file
/// whose content differs keeps its own.
///
/// Then refreshes <dest_top>'s git index, so it records the new times: a
/// forced checkout (a job worktree's next claim, an app build's switch)
/// rewrites every file whose times differ from the index's, even when its
/// content is the same, and each rewritten file would read as changed to
/// cargo.
pub(crate) fn match_times(source_top: &Path, dest_top: &Path) -> Result<()> {
    let listed = git_in(dest_top)?
        .args(["ls-files", "-z"])
        .stdin(Stdio::null())
        .output()
        .context(|| format!("listing the files of {}", dest_top.display()))?;
    if !listed.status.success() {
        fail!(
            "git ls-files in {}: {} {}",
            dest_top.display(),
            listed.status,
            String::from_utf8_lossy(&listed.stderr).trim()
        );
    }
    for name in listed
        .stdout
        .split(|byte| *byte == 0)
        .filter(|n| !n.is_empty())
    {
        let name = Path::new(std::ffi::OsStr::from_bytes(name));
        let (from, to) = (source_top.join(name), dest_top.join(name));
        let (Ok(from_meta), Ok(to_meta)) = (
            std::fs::symlink_metadata(&from),
            std::fs::symlink_metadata(&to),
        ) else {
            continue;
        };
        if !from_meta.is_file() || !to_meta.is_file() || from_meta.len() != to_meta.len() {
            continue;
        }
        let (Ok(from_bytes), Ok(to_bytes)) = (std::fs::read(&from), std::fs::read(&to)) else {
            continue;
        };
        if from_bytes != to_bytes {
            continue;
        }
        let when = from_meta
            .modified()
            .context(|| format!("reading the mtime of {}", from.display()))?;
        File::open(&to)
            .and_then(|file| file.set_modified(when))
            .context(|| format!("setting the mtime of {}", to.display()))?;
    }
    refresh_index(dest_top)
}

/// Records in <top>'s git index the times of its files whose content the
/// index already has. A file whose content changed is left for git to show as
/// changed; a failure to write the index, such as another git command holding
/// its lock, fails.
fn refresh_index(top: &Path) -> Result<()> {
    let refreshed = git_in(top)?
        .args(["update-index", "-q", "--refresh"])
        .stdin(Stdio::null())
        .output()
        .context(|| format!("refreshing the git index of {}", top.display()))?;
    if !refreshed.status.success() {
        fail!(
            "git update-index --refresh in {}: {} {}",
            top.display(),
            refreshed.status,
            String::from_utf8_lossy(&refreshed.stderr).trim()
        );
    }
    Ok(())
}

/// `fill` for a caller that holds no lock of the build folder (`builds
/// setup`): it fills only when a folder is empty, and only while it takes the
/// lock a `builds cargo` run takes, without waiting. A run that holds the lock
/// is building in the folder, so the folder is no longer empty.
pub fn fill_unlocked_run(tool: &Tool, checkout: &Checkout) -> Result<()> {
    let root = checkout.build_root(&tool.places);
    let mut any_empty = false;
    for entry in build_dirs(&checkout.top)? {
        let dest = root.join(&entry.path);
        any_empty |= dest.is_dir() && is_empty_dir(&dest)?;
    }
    if !any_empty {
        return Ok(());
    }
    match crate::build_folder::try_hold(&root)? {
        Some(_lock) => fill(tool, checkout),
        None => Ok(()),
    }
}

/// Fills each empty cargo build folder of <checkout> from a warm checkout's
/// (a new worktree's, a free one whose folder prune, a cap or the floor
/// deleted, or one the cleanup emptied while an agent held it). Nothing to
/// clone from is not a failure: the first build is cold, as it always was.
///
/// Every folder of one call comes from one checkout, the best for the first
/// folder: `match_times` gives the worktree's files the mtimes of one source,
/// which are what that source's fingerprints were made from. A call that finds
/// another folder already built leaves the file times alone. The caller holds the
/// checkout's build folder lock (`build_folder`), so no build writes a folder
/// between the check that it is empty and the clone. Only macOS has
/// `clonefile`, and only a Mac hands out worktrees that need a seed.
pub fn fill(tool: &Tool, checkout: &Checkout) -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let root = checkout.build_root(&tool.places);
    let mut roots: Option<Vec<Root>> = None;
    let mut from: Option<PathBuf> = None;
    let entries = build_dirs(&checkout.top)?;
    // A folder some build already wrote has fingerprints made from the
    // worktree's own file times: setting the times to a source's would make
    // them newer than that folder's outputs, and cargo would rebuild there.
    let mut built = false;
    for entry in &entries {
        let dest = root.join(&entry.path);
        built |= dest.is_dir() && !is_empty_dir(&dest)?;
    }
    for entry in entries {
        let dest = root.join(&entry.path);
        if !dest.is_dir() || !is_empty_dir(&dest)? {
            continue;
        }
        let roots = match &mut roots {
            Some(roots) => roots,
            none => none.insert(tool.roots_keeping_env()?),
        };
        let mut ranked = candidates(tool, checkout, &entry, roots)?;
        ranked.retain(|candidate| from.as_ref().is_none_or(|top| *top == candidate.top));
        if ranked.is_empty() {
            note(format!(
                "no warm {} of {} to clone; its first build is cold",
                entry.path,
                checkout.repo()
            ));
            continue;
        }
        rank(&mut ranked);
        let Some(held) = acquire(&ranked)? else {
            note(format!(
                "every warm {} of {} was deleted while this waited; its first build is cold",
                entry.path,
                checkout.repo()
            ));
            continue;
        };
        let source = held.candidate.root.join(&entry.path);
        tool.changed.add(root.clone());
        clone_into_place(&source, &dest, &OtherCheckouts::of(&tool.places, checkout))?;
        // The source's files are read while its guard is held: no build there
        // writes them, so their mtimes are what its fingerprints were made from.
        if from.is_none() {
            if !built {
                match_times(&held.candidate.top, &checkout.top)?;
            }
            from = Some(held.candidate.top.clone());
        }
        drop(held);
        note(format!(
            "cloned {} into {}",
            source.display(),
            dest.display()
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "warm_tests.rs"]
mod tests;
