//! The entries of the shared caches (manifest.rs `SHARED_CACHES`) that the
//! floor deletes, the least recently written first, when the volume is under
//! it (floor.rs). builds never replaces a cache with an empty folder: each
//! cache names, by patterns (`Bound::Entries`), the entries its tool fetches
//! or makes again when it finds one missing, and the rest of the cache, such
//! as its settings, databases, journals and lock files, stays.
//!
//! An entry's last use is its newest write: APFS does not refresh access
//! times, so a Gradle module that every build reads counts as used when Gradle
//! downloaded it. An entry that a process holds a file in, or whose
//! `<entry>.lock` beside it a writer holds (a Swift packages folder while a
//! script resolves into it), stays. While any build holds its checkout's
//! guard (units.rs `GUARD`), every entry stays: an app build that resolved its
//! packages in one step reads them in a later one, and holds no file of them
//! open between the two (floor.rs `Batch`).

use std::path::{Path, PathBuf};

use crate::fail::Result;
use crate::manifest::{Bound, SHARED_CACHES, SharedCache};
use crate::prune::Run;
use crate::tool::Tool;
use crate::usage::Measure;

/// One entry of a shared cache, with what it takes and its newest write.
pub struct CacheEntry {
    /// The cache's folder.
    pub cache: PathBuf,
    pub path: PathBuf,
    pub measured: Measure,
}

/// Does <name> match <pattern>, in which each `*` stands for any run of
/// characters?
fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((head, rest)) => {
            let Some(after) = name.strip_prefix(head) else {
                return false;
            };
            (0..=after.len())
                .filter(|at| after.is_char_boundary(*at))
                .any(|at| matches(rest, &after[at..]))
        }
    }
}

/// Is <name> one that no pattern picks: a hidden file or a writer's lock
/// file?
fn never_an_entry(name: &str) -> bool {
    name.starts_with('.') || name.ends_with(".lock")
}

/// The paths in <dir> that <pattern>, a path relative to <dir> whose
/// segments may hold `*`, names, sorted.
fn expand(dir: &Path, pattern: &str) -> Result<Vec<PathBuf>> {
    let mut found = vec![dir.to_path_buf()];
    for segment in pattern.split('/') {
        let mut next = Vec::new();
        for folder in &found {
            if !crate::units::is_folder(folder)? || folder.is_symlink() {
                continue;
            }
            for name in crate::units::names_if_present(folder)? {
                if !never_an_entry(&name) && matches(segment, &name) {
                    next.push(folder.join(name));
                }
            }
        }
        found = next;
    }
    found.sort();
    Ok(found)
}

/// The entries of each shared cache that the floor trims, measured, the
/// least recently written first; none of a cache that has no folder.
pub fn all_entries(tool: &Tool) -> Result<Vec<CacheEntry>> {
    let caches = tool.places.caches();
    let mut listed = Vec::new();
    for cache in SHARED_CACHES {
        let dir = caches.join(cache.name);
        for path in entries_of(cache, &dir)? {
            listed.push((dir.clone(), path));
        }
    }
    let paths: Vec<PathBuf> = listed.iter().map(|(_, path)| path.clone()).collect();
    let measures = tool.measure_all(&paths)?;
    let mut entries: Vec<CacheEntry> = listed
        .into_iter()
        .zip(measures)
        .map(|((cache, path), measured)| CacheEntry {
            cache,
            path,
            measured,
        })
        .collect();
    entries.sort_by(|a, b| {
        a.measured
            .newest
            .cmp(&b.measured.newest)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(entries)
}

/// The entries of <cache>, whose folder is <dir>, that the floor may delete.
pub fn entries_of(cache: &SharedCache, dir: &Path) -> Result<Vec<PathBuf>> {
    let Bound::Entries(patterns) = cache.bound else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for pattern in patterns {
        entries.extend(expand(dir, pattern)?);
    }
    Ok(entries)
}

/// What became of an entry the floor set out to delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trimmed {
    /// builds deleted it, or on a dry run would.
    Deleted,
    /// A process holds a file in it, or a writer holds its lock.
    InUse,
}

/// Deletes <entry>, unless <held> says a process holds a file in it or a
/// writer holds `<entry>.lock`, which it takes without waiting while it
/// deletes; on a dry <run>, deletes nothing.
pub fn delete(entry: &Path, held: &crate::evict::HeldPaths, run: Run) -> Result<Trimmed> {
    if held.holds(entry) {
        return Ok(Trimmed::InUse);
    }
    let mut lock_path = entry.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock_path = PathBuf::from(lock_path);
    let _lock = if lock_path.is_file() {
        match crate::evict::try_lock(&lock_path)? {
            Some(lock) => Some(lock),
            None => return Ok(Trimmed::InUse),
        }
    } else {
        None
    };
    if !run.dry() {
        crate::units::remove(entry)?;
    }
    Ok(Trimmed::Deleted)
}

#[cfg(test)]
#[path = "cache_entries_tests.rs"]
mod tests;
