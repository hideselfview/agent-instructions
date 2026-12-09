//! A new side worktree's host `target`, filled from a warm checkout's.
//!
//! A side worktree whose `target` is empty spends its first clippy or test
//! build on the third-party build scripts and proc-macros sccache never
//! caches (aws-lc-sys, libsqlite3-sys with bindgen, async-trait: 57-105 s of
//! hook clippy against 12.9 s warm). The build volume is APFS, so
//! `clonefile(2)` copies another checkout's `target` in one call, sharing
//! blocks until either side writes. `builds new` does that for the host
//! `target` of the worktree it hands out.
//!
//! Source choice: among the repo's other checkouts (main's `target` is only
//! read) whose `target` holds a built debug profile and fits the new
//! worktree's cap, the one whose committed Cargo.lock is origin/main's (same
//! dependencies the new worktree will build), then the one with the most units
//! built (units with a fingerprint folder in `debug`, as prune lists them),
//! then the one whose last `builds cargo` build finished most recently
//! (`.after-build.log`, written as each build exits). A copy is taken while
//! holding the source's guard (`units::GUARD`, what `builds cargo` holds
//! while cargo runs) and every `.cargo-lock` of its folder, exclusively and
//! without waiting, so the clone is a state cargo itself left and no build
//! starts in the source meanwhile.
//! A source a build holds is passed over for the next; when every candidate is
//! building, the call waits on the best one's guard, which `builds cargo`
//! drops when its cargo exits (no time limit, no retry).
//!
//! Cargo calls a source file changed when its mtime is newer than the build's
//! record, and a fresh checkout stamps every file with the checkout's time, so
//! the cloned fingerprints would all read stale: every workspace crate's build
//! script reruns, and each crate above it is compiled again (path crates are
//! cached by sccache per path, so a new worktree misses). After the clone,
//! every tracked file of the new worktree that is byte for byte the source
//! checkout's gets the source's mtime, which makes the new tree look as the
//! source's did when it was built; a file that differs keeps its new mtime and
//! is rebuilt, as it must be.
//!
//! A build script that reads a path from its environment (ffmpeg-sys-next's
//! FFMPEG_DIR) prints it in a `cargo:` line, and cargo's record of the run
//! does not name the variable, so the clone would keep the source's path in
//! its links and fail once that checkout is removed. Before the clone is
//! placed, the record of each run whose `cargo:` lines name another checkout
//! is deleted from it (`OtherCheckouts::forget_runs_in`), and cargo runs those
//! scripts again.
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
use crate::evict::cargo_locks;
use crate::fail;
use crate::fail::{Context, Result};
use crate::git::resolve_revision;
use crate::manifest::build_dirs;
use crate::output::note;
use crate::tool::Tool;
use crate::units::other_checkouts::OtherCheckouts;
use crate::units::unit::built_count;
use crate::units::{Guard, is_profile_dir, lock_guard_creating};

/// A checkout whose host `target` could be cloned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// Its build root.
    pub root: PathBuf,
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

fn target_of(root: &Path) -> PathBuf {
    root.join("target")
}

/// The source's guard and cargo locks taken without waiting; None when a
/// build holds either.
fn try_hold(candidate: &Candidate) -> Result<Option<Held>> {
    let guard = match lock_guard_creating(&candidate.root)? {
        Guard::Busy => return Ok(None),
        guard => guard,
    };
    Ok(
        hold_folders(guard, &[target_of(&candidate.root)])?.map(|hold| Held {
            candidate: candidate.clone(),
            _hold: hold,
        }),
    )
}

/// <guard> and the cargo locks of each of <folders>, each taken without
/// waiting; None when a build holds any.
fn hold_folders(guard: Guard, folders: &[PathBuf]) -> Result<Option<Hold>> {
    let mut locks = Vec::new();
    for folder in folders {
        let Some(held) = cargo_locks(folder)? else {
            return Ok(None);
        };
        locks.extend(held);
    }
    Ok(Some(Hold {
        _guard: guard,
        _locks: locks,
    }))
}

/// Clones <from> to <to>, an empty folder, as one step: the clone is made
/// beside <to>, its build script runs that name a checkout but <others>' own
/// are forgotten (`OtherCheckouts::forget_runs_in`), and it is renamed over <to>, so <to> is empty or
/// whole. A clone that fails is deleted, and a failure to delete it is part of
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

/// Takes the best candidate no build holds. None when there is no candidate
/// or every one is held: the caller's first build is cold.
pub fn acquire(ranked: &[Candidate]) -> Result<Option<Held>> {
    for candidate in ranked {
        if let Some(held) = try_hold(candidate)? {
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

/// Every other checkout of <checkout>'s repo whose `target` could be cloned
/// into a folder capped at <cap_kib>, unranked.
fn candidates(tool: &Tool, checkout: &Checkout, cap_kib: u64) -> Result<Vec<Candidate>> {
    let dest_root = checkout.build_root(&tool.places);
    let wanted = resolve_revision(&checkout.top, "origin/main:Cargo.lock")?;
    let mut found: Vec<(Root, Checkout)> = Vec::new();
    for root in tool.roots()? {
        let Some(live) = root.live.clone() else {
            continue;
        };
        if live.main != checkout.main || root.path == dest_root {
            continue;
        }
        if !is_profile_dir(&target_of(&root.path).join("debug"))? {
            continue;
        }
        found.push((root, live));
    }
    let folders: Vec<PathBuf> = found
        .iter()
        .map(|(root, _)| target_of(&root.path))
        .collect();
    let sizes = tool.measure_all(&folders)?;
    let mut candidates = Vec::new();
    for ((root, live), size) in found.into_iter().zip(sizes) {
        // A clone over the cap would be deleted whole by the next prune.
        if size.kib > cap_kib {
            continue;
        }
        let finished = std::fs::metadata(root.path.join(".after-build.log"))
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_secs() as i64);
        let units = built_count(&target_of(&root.path).join("debug"))?;
        candidates.push(Candidate {
            top: live.top.clone(),
            units,
            same_lock: resolve_revision(&live.top, "HEAD:Cargo.lock")? == wanted,
            root: root.path,
            finished,
        });
    }
    Ok(candidates)
}

/// Gives each tracked file of <dest_top> that is byte for byte the same file of
/// <source_top> that file's mtime. A file the source lacks, a link, or a file
/// whose content differs keeps its own.
pub(crate) fn match_times(source_top: &Path, dest_top: &Path) -> Result<()> {
    let listed = Command::new("git")
        .arg("-C")
        .arg(dest_top)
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
    Ok(())
}

/// Fills <checkout>'s host `target` from a warm checkout's when it is empty
/// (a new worktree, or a free one whose folder prune, a cap or the floor
/// deleted). Nothing to clone from is not a failure: the first build is cold,
/// as it always was.
pub fn fill(tool: &Tool, checkout: &Checkout) -> Result<()> {
    let Some(entry) = build_dirs(&checkout.top)?
        .into_iter()
        .find(|entry| entry.path == "target" && entry.lanes.is_none())
    else {
        return Ok(());
    };
    let root = checkout.build_root(&tool.places);
    let dest = target_of(&root);
    if !dest.is_dir() || !is_empty_dir(&dest)? {
        return Ok(());
    }
    let mut ranked = candidates(tool, checkout, entry.cap_kib())?;
    rank(&mut ranked);
    let Some(held) = acquire(&ranked)? else {
        note(format!(
            "no free warm host build of {} to clone; its first build is cold",
            checkout.repo()
        ));
        return Ok(());
    };
    let source = target_of(&held.candidate.root);
    tool.changed.add(root.clone());
    clone_into_place(&source, &dest, &OtherCheckouts::of(&tool.places, checkout))?;
    // The source's files are read while its guard is held: no build there
    // writes them, so their mtimes are what its fingerprints were made from.
    match_times(&held.candidate.top, &checkout.top)?;
    drop(held);
    note(format!(
        "cloned {} into {}",
        source.display(),
        dest.display()
    ));
    Ok(())
}

#[cfg(test)]
#[path = "warm_tests.rs"]
mod tests;
