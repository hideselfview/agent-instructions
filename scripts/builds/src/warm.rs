//! A checkout's empty cargo and Gradle build folders, filled from a warm
//! checkout's.
//!
//! A worktree whose `target` is empty spends its first clippy or test
//! build on the third-party build scripts and proc-macros sccache never
//! caches (aws-lc-sys, libsqlite3-sys with bindgen, async-trait: 57-105 s of
//! hook clippy against 12.9 s warm). The build volume is APFS, so
//! `clonefile(2)` copies another checkout's folder in one call, sharing
//! blocks until either side writes. Every build that starts in an empty
//! folder does that: `builds new` for the worktree it hands out, `builds
//! setup` (which a host's job worktree runs when an app build claims it), and
//! `builds cargo` for a folder the cleanup emptied after the hand-out.
//!
//! Two kinds of the manifest's build folders are cloned, the kinds whose
//! builds read a copy at a new path as up to date:
//!
//! - A cargo folder: one that a sibling's same folder holds a cargo profile in
//!   (`target`, and the lane folders `target-ios`, `target-macos`,
//!   `target-android`). Cargo records the sources by their times and paths
//!   relative to the workspace, and the build script runs as the section
//!   below says.
//! - A Gradle folder: a project's `build` beside its build script, or a root
//!   project's `.gradle` beside its settings script. Gradle checks a task's
//!   inputs and outputs by content and by paths relative to the project, so
//!   a clone of a project's folders at a new path reads as up to date (with
//!   Gradle 9, every task of a cloned project was UP-TO-DATE, where an empty
//!   copy took its outputs from the build cache and ran the rest), and the
//!   build cache already moves the same outputs between checkouts. A root
//!   project's folders all come from one checkout, since the history in its
//!   `.gradle` records the outputs its `build` folders hold.
//!
//! Every other folder starts empty. Xcode's derived data and SwiftPM's `.build`
//! record each source and output by its absolute path, and a build at a new
//! path compiles every file again: a package cloned to another folder with its
//! derived data, or with its `.build`, recompiled every Swift file under
//! xcodebuild and under `swift build`. builds knows no rule by which the other
//! writers (dotnet's obj and bin, Lake's .lake, a script's output folder) read
//! a moved copy as fresh, so it clones none of them.
//!
//! Source choice, for each empty cargo folder: among the repo's other checkouts
//! (main's folder is only read) whose same folder holds a built profile and
//! fits the folder's cap, the one whose committed Cargo.lock is origin/main's
//! (same dependencies the worktree will build), then the one with the most
//! units built (units with a fingerprint folder in a profile, as prune lists
//! them),
//! then the one whose last `builds cargo` build finished most recently
//! (`.after-build.log`, written as each build exits). For a Gradle project:
//! among the other checkouts, the one in which the most of the project's empty
//! folders hold anything and fit their caps, then the one whose folders
//! changed most recently. A copy is taken while
//! holding the source's guard (`units::GUARD`, what `builds cargo` holds
//! while cargo runs and an app build's job holds for its whole run) and every
//! `.cargo-lock` of its folders, exclusively, so the clone is a state its
//! build left and no build starts in the source meanwhile.
//! A source a build holds is passed over for the next. When every candidate is
//! building, only a `builds cargo` run waits, and only for the folder it builds
//! (`Waits`): it waits on the best one's guard and cargo locks, which each build
//! drops when it ends (no time limit, no retry), so its folder starts warm
//! rather than cold. A source whose folder no longer holds a build when the
//! wait ends (a cleanup deleted it meanwhile) gives way to the next. `builds
//! new` and `builds setup` never wait: `builds new` holds the repo's picking
//! lock, and an app build's job worktree runs `builds setup` while the app
//! build may hold the guard of the very checkout that would be the source.
//! They leave the folder empty, and the first `builds cargo` run there clones
//! it.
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

/// The kinds of build folder a clone at a new path is reused in (the module's
/// doc says why no other kind is cloned).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A cargo target folder: it holds a cargo profile.
    Cargo,
    /// The `.gradle` and `build` folders of one Gradle root project.
    Gradle,
}

/// A checkout whose build folders could be cloned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Its build root.
    pub root: PathBuf,
    pub kind: Kind,
    /// The build folders cloned, relative to the root: `target`, or a Gradle
    /// project's `bae-android/.gradle` and `bae-android/app/build`.
    pub folders: Vec<String>,
    /// Its working tree: the sources its folders were built from.
    pub top: PathBuf,
    /// Does its committed Cargo.lock equal origin/main's? True for a Gradle
    /// project, which reads no Cargo.lock.
    pub same_lock: bool,
    /// How much of the build it holds. For a cargo folder, how many units its
    /// profiles hold a fingerprint for: a target a recent small build touched
    /// holds a few hundred, one that has run the hook's clippy holds the whole
    /// dependency tree. For a Gradle project, how many of its empty folders
    /// hold anything there.
    pub units: usize,
    /// For a cargo folder, when its last `builds cargo` build finished; for a
    /// Gradle project, when its folders last changed. In seconds since 1970;
    /// 0 when none is recorded.
    pub finished: i64,
}

/// Best source first: origin/main's dependencies, then the most built (the
/// clone saves what was built, so a recent build of one small crate must not
/// outrank a target that holds the whole tree), then the newest build.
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
    let mut locks = Vec::new();
    for folder in &candidate.folders {
        let Some(held) = cargo_locks(&candidate.root.join(folder))? else {
            return Ok(None);
        };
        locks.extend(held);
    }
    Ok(Some(Held {
        candidate: candidate.clone(),
        _hold: Hold {
            _guard: guard,
            _locks: locks,
        },
    }))
}

/// The source's guard and cargo locks, waiting while a build holds either;
/// None when its build root is gone or, once the wait ends, its folders hold
/// no build.
fn wait_hold(candidate: &Candidate) -> Result<Option<Held>> {
    if !candidate.root.is_dir() {
        return Ok(None);
    }
    let guard = lock_creating(&candidate.root.join(GUARD), libc::LOCK_EX)?;
    let mut locks = Vec::new();
    for folder in &candidate.folders {
        locks.extend(wait_cargo_locks(&candidate.root.join(folder))?);
    }
    if !holds_a_build(candidate)? {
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

/// Does <candidate> still hold what made it one: a cargo profile in its
/// folder, or anything in one of a Gradle project's folders?
fn holds_a_build(candidate: &Candidate) -> Result<bool> {
    for folder in &candidate.folders {
        let folder = candidate.root.join(folder);
        let built = match candidate.kind {
            Kind::Cargo => !profile_dirs(&folder)?.is_empty(),
            Kind::Gradle => folder.is_dir() && !is_empty_dir(&folder)?,
        };
        if built {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Clones <from> to <to>, an empty folder, as one step: the clone is made
/// beside <to>, its build script runs that name a checkout but <others>' own
/// outside their own OUT_DIR are forgotten (`OtherCheckouts::forget_runs_in`),
/// and it is renamed over <to>, so <to> is empty or whole. A clone that fails
/// is deleted, and a failure to delete it is part of the error.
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

/// Takes the best candidate no build holds; when a build holds every one and
/// <wait> says so, waits for the best one's build to end and takes it. None
/// when there is no candidate, when a build holds every one and <wait> is
/// false, or when each one's folder was deleted before its wait ended.
pub fn acquire(ranked: &[Candidate], wait: bool) -> Result<Option<Held>> {
    for candidate in ranked {
        if let Some(held) = try_hold(candidate)? {
            return Ok(Some(held));
        }
    }
    if !wait {
        return Ok(None);
    }
    for candidate in ranked {
        note(format!(
            "waiting for the build in {} to end, to clone its {}",
            candidate.root.display(),
            candidate.folders.join(", ")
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

/// The build roots among <roots> of <checkout>'s repo's other live
/// checkouts, with each one's checkout.
fn siblings<'a>(
    tool: &Tool,
    checkout: &Checkout,
    roots: &'a [Root],
) -> impl Iterator<Item = (&'a Root, &'a Checkout)> {
    let dest_root = checkout.build_root(&tool.places);
    let main = checkout.main.clone();
    roots.iter().filter_map(move |root| {
        let live = root.live.as_ref()?;
        (live.main == main && root.path != dest_root).then_some((root, live))
    })
}

/// Every other checkout of <checkout>'s repo whose build folder <entry> holds
/// a built cargo profile and fits <entry>'s cap, unranked; None when no
/// other checkout's <entry> holds a cargo profile, so it is no cargo folder or
/// none was built. <roots> are the build roots of the volume.
fn cargo_candidates(
    tool: &Tool,
    checkout: &Checkout,
    entry: &BuildDir,
    roots: &[Root],
) -> Result<Option<Vec<Candidate>>> {
    let wanted = revision_in(&checkout.top, "origin/main:Cargo.lock")?;
    let mut found: Vec<(&Root, &Checkout, Vec<PathBuf>)> = Vec::new();
    for (root, live) in siblings(tool, checkout, roots) {
        let profiles = profile_dirs(&root.path.join(&entry.path))?;
        if profiles.is_empty() {
            continue;
        }
        found.push((root, live, profiles));
    }
    if found.is_empty() {
        return Ok(None);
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
            kind: Kind::Cargo,
            folders: vec![entry.path.clone()],
            units,
            same_lock: revision_in(&live.top, "HEAD:Cargo.lock")? == wanted,
            root: root.path.clone(),
            finished,
        });
    }
    Ok(Some(candidates))
}

/// Every other checkout of <checkout>'s repo in which any of <entries>, the
/// empty folders of one Gradle project, holds anything and fits its cap,
/// unranked; each names those of its folders only. <roots> are the build
/// roots of the volume.
fn gradle_candidates(
    tool: &Tool,
    checkout: &Checkout,
    entries: &[BuildDir],
    roots: &[Root],
) -> Result<Vec<Candidate>> {
    let mut found: Vec<(&Root, &Checkout, Vec<&BuildDir>)> = Vec::new();
    for (root, live) in siblings(tool, checkout, roots) {
        let mut filled = Vec::new();
        for entry in entries {
            let folder = root.path.join(&entry.path);
            if folder.is_dir() && !is_empty_dir(&folder)? {
                filled.push(entry);
            }
        }
        if !filled.is_empty() {
            found.push((root, live, filled));
        }
    }
    let folders: Vec<PathBuf> = found
        .iter()
        .flat_map(|(root, _, filled)| filled.iter().map(|entry| root.path.join(&entry.path)))
        .collect();
    let mut sizes = tool.measure_all(&folders)?.into_iter();
    let mut candidates = Vec::new();
    for (root, live, filled) in found {
        let mut folders = Vec::new();
        let mut finished = 0;
        for entry in filled {
            let size = sizes.next().expect("one size for each folder measured");
            // A clone over the cap would be deleted whole by the next prune.
            if size.kib > entry.cap_kib() {
                continue;
            }
            let changed = std::fs::metadata(root.path.join(&entry.path))
                .and_then(|meta| meta.modified())
                .context(|| {
                    format!(
                        "reading the time of {}",
                        root.path.join(&entry.path).display()
                    )
                })?;
            finished = finished.max(
                changed
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |since| since.as_secs() as i64),
            );
            folders.push(entry.path.clone());
        }
        if folders.is_empty() {
            continue;
        }
        candidates.push(Candidate {
            root: root.path.clone(),
            kind: Kind::Gradle,
            units: folders.len(),
            folders,
            top: live.top.clone(),
            same_lock: true,
            finished,
        });
    }
    Ok(candidates)
}

/// The root project of the Gradle build that writes <path>, a build folder of
/// the checkout <top>, as its folder relative to <top>: for a project's
/// `build` beside its build script, the nearest folder at or above the
/// project's with a settings script; for a `.gradle` beside a settings
/// script, that folder. None for a folder no Gradle build writes.
fn gradle_project(top: &Path, path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    let parent = path.parent()?;
    let has = |dir: &Path, script: &str| {
        ["gradle", "gradle.kts"].iter().any(|extension| {
            top.join(dir)
                .join(format!("{script}.{extension}"))
                .is_file()
        })
    };
    match path.file_name()?.to_str()? {
        ".gradle" if has(parent, "settings") => Some(parent.to_path_buf()),
        "build" if has(parent, "build") => Some(
            parent
                .ancestors()
                .find(|dir| has(dir, "settings"))
                .unwrap_or(parent)
                .to_path_buf(),
        ),
        _ => None,
    }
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
/// changed, and an unmerged file is left as it is (`--unmerged`, which git
/// applies only to the `--refresh` after it), so a worktree with an unresolved
/// conflict refreshes too; a failure to write the
/// index, such as another git command holding its lock, fails.
fn refresh_index(top: &Path) -> Result<()> {
    let refreshed = git_in(top)?
        .args(["update-index", "-q", "--unmerged", "--refresh"])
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
/// is building in the folder, so the folder is no longer empty. It waits for
/// no busy source (`Waits::Never`).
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
        Some(_lock) => fill(tool, checkout, Waits::Never),
        None => Ok(()),
    }
}

/// Which empty folder's clone may wait for a busy source (`acquire`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waits<'a> {
    /// None: a folder whose every source is busy stays empty.
    Never,
    /// The build folder that the caller's `builds cargo` run builds into
    /// (`target`), by its manifest path; every other folder waits for none.
    For(&'a str),
}

/// Fills each empty cargo and Gradle build folder of <checkout> from a warm
/// checkout's (a new worktree's, a free one whose folder prune, a cap or the
/// floor deleted, or one the cleanup emptied while an agent held it). Nothing
/// to clone from is not a failure: the first build is cold, as it always was.
///
/// Every cargo folder of one call comes from one checkout, the best for the
/// first folder: `match_times` gives the worktree's files the mtimes of one
/// source, which are what that source's fingerprints were made from. A call
/// that finds a folder other than a Gradle project's already built leaves the
/// file times alone.
/// Each Gradle project's folders come from one checkout, which may be another
/// one: Gradle reads files by content, not by time. The caller holds the
/// checkout's build folder lock (`build_folder`), so no build writes a folder
/// between the check that it is empty and the clone. Only macOS has
/// `clonefile`, and only a Mac hands out worktrees that need a seed. Only the
/// folder <waits> names waits for a busy source.
pub fn fill(tool: &Tool, checkout: &Checkout, waits: Waits) -> Result<()> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let root = checkout.build_root(&tool.places);
    let mut cargo = Vec::new();
    let mut gradle: Vec<(PathBuf, Vec<BuildDir>)> = Vec::new();
    // A folder some build already wrote has records made from the worktree's
    // own file times: setting the times to a source's would make them newer
    // than that folder's outputs, and cargo, Xcode or SwiftPM would build
    // there again. Only Gradle reads files by content.
    let mut built = false;
    for entry in build_dirs(&checkout.top)? {
        let dest = root.join(&entry.path);
        if !dest.is_dir() {
            continue;
        }
        let empty = is_empty_dir(&dest)?;
        match gradle_project(&checkout.top, &entry.path) {
            Some(project) if empty => match gradle.iter_mut().find(|(at, _)| *at == project) {
                Some((_, entries)) => entries.push(entry),
                None => gradle.push((project, vec![entry])),
            },
            Some(_) => {}
            None if empty => cargo.push(entry),
            None => built |= !empty,
        }
    }
    if cargo.is_empty() && gradle.is_empty() {
        return Ok(());
    }
    let roots = tool.roots_keeping_env()?;
    let others = OtherCheckouts::of(&tool.places, checkout);
    let mut from: Option<PathBuf> = None;
    for entry in cargo {
        // None: no other checkout's folder holds a cargo profile, so the
        // folder is of a kind no clone is reused in (the module's doc).
        let Some(mut ranked) = cargo_candidates(tool, checkout, &entry, &roots)? else {
            continue;
        };
        ranked.retain(|candidate| from.as_ref().is_none_or(|top| *top == candidate.top));
        let wait = waits == Waits::For(&entry.path);
        let Some(held) = take(&mut ranked, &entry.path, checkout, wait)? else {
            continue;
        };
        let source = held.candidate.root.join(&entry.path);
        let dest = root.join(&entry.path);
        tool.changed.add(root.clone());
        clone_into_place(&source, &dest, &others)?;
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
    for (project, entries) in gradle {
        let mut ranked = gradle_candidates(tool, checkout, &entries, &roots)?;
        let what = format!("Gradle build of {}", project.display());
        let Some(held) = take(&mut ranked, &what, checkout, false)? else {
            continue;
        };
        for folder in &held.candidate.folders {
            let source = held.candidate.root.join(folder);
            // A folder the source's last build emptied has nothing to give.
            if !source.is_dir() || is_empty_dir(&source)? {
                continue;
            }
            let dest = root.join(folder);
            tool.changed.add(root.clone());
            clone_into_place(&source, &dest, &others)?;
            note(format!(
                "cloned {} into {}",
                source.display(),
                dest.display()
            ));
        }
    }
    Ok(())
}

/// Ranks <candidates> and takes the best one (`acquire`, waiting when <wait>
/// says so), saying why when there is none: <what> names what the clone would
/// fill.
fn take(
    candidates: &mut [Candidate],
    what: &str,
    checkout: &Checkout,
    wait: bool,
) -> Result<Option<Held>> {
    if candidates.is_empty() {
        note(format!(
            "no warm {what} of {} to clone; its first build is cold",
            checkout.repo()
        ));
        return Ok(None);
    }
    rank(candidates);
    let held = acquire(candidates, wait)?;
    if held.is_none() && !wait {
        note(format!(
            "a build uses every warm {what} of {}, so this leaves it empty",
            checkout.repo()
        ));
    } else if held.is_none() {
        note(format!(
            "every warm {what} of {} was deleted while this waited; its first build is cold",
            checkout.repo()
        ));
    }
    Ok(held)
}

#[cfg(test)]
#[path = "warm_tests.rs"]
mod tests;
