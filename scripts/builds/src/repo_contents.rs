//! Bazel's repo contents cache (`<volume>/bazel/repo-cache/contents`), which
//! keeps one extracted copy of each repository a build fetched, so that
//! checkouts and branches share it. Bazel collects an entry only while its
//! server idles, which a busy shared server rarely does, so the floor
//! (floor.rs) also deletes its entries, the longest unused first.
//!
//! An entry is a folder `<hash>/<uuid>` and, beside it, the file
//! `<hash>/<uuid>.recorded_inputs`, which Bazel writes when it stores the
//! entry and touches each time a build uses it (Bazel 9.3.3,
//! LocalRepoContentsCache). Its modification time is the entry's last use:
//! the files inside date from the extraction. A folder with no such file is
//! one nothing can look up, and counts as used when it was last written.

use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};
use crate::prune::Run;
use crate::tool::Tool;

/// The suffix of the file that records an entry's inputs.
const RECORDED_INPUTS_SUFFIX: &str = ".recorded_inputs";

/// One entry of the cache, with what it takes and when a build last used it.
pub struct RepoEntry {
    pub path: PathBuf,
    pub kib: u64,
    /// Seconds since 1970.
    pub used: i64,
}

/// The file beside <entry> that records its inputs.
fn recorded_inputs(entry: &Path) -> PathBuf {
    let mut name = entry.as_os_str().to_os_string();
    name.push(RECORDED_INPUTS_SUFFIX);
    PathBuf::from(name)
}

/// The entry folders of the cache whose folder is <cache>, sorted: each
/// folder in each `<hash>` folder. The `_trash` folder, `gc_lock` and
/// anything that is not a folder are no entries.
fn entry_folders(cache: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for hash in crate::units::names_if_present(cache)? {
        if hash == "_trash" {
            continue;
        }
        let hash = cache.join(hash);
        if !crate::units::is_folder(&hash)? || hash.is_symlink() {
            continue;
        }
        for name in crate::units::names_if_present(&hash)? {
            let path = hash.join(name);
            if crate::units::is_folder(&path)? && !path.is_symlink() {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The entries of the cache whose folder is <cache>, measured, in path
/// order; none when it has no folder. An entry that Bazel's own collection
/// deleted while this measured is left out.
pub fn entries(tool: &Tool, cache: &Path) -> Result<Vec<RepoEntry>> {
    let folders = entry_folders(cache)?;
    let measures = tool.measure_all(&folders)?;
    let mut entries = Vec::new();
    for (path, measured) in folders.into_iter().zip(measures) {
        let Some(newest) = measured.newest else {
            crate::output::note(format!(
                "{} disappeared during planning: Bazel's own collection deleted it",
                path.display()
            ));
            continue;
        };
        let used = match crate::capped_store::written_at(&recorded_inputs(&path))? {
            Some(used) => used,
            None => newest,
        };
        entries.push(RepoEntry {
            path,
            kib: measured.kib,
            used,
        });
    }
    Ok(entries)
}

/// Deletes <entry>: its recorded-inputs file first, so that no lookup finds
/// the entry half deleted, then its folder, whatever the folder's
/// permissions. On a dry <run> deletes nothing.
pub fn delete(entry: &Path, run: Run) -> Result<()> {
    if run.dry() {
        return Ok(());
    }
    let recorded = recorded_inputs(entry);
    match std::fs::remove_file(&recorded) {
        Err(error) if !crate::fail::gone(&error) => {
            crate::fail!("deleting {}: {error}", recorded.display())
        }
        _ => {}
    }
    crate::owned_tree::remove(entry).context(|| format!("deleting {}", entry.display()))
}

#[cfg(test)]
#[path = "repo_contents_tests.rs"]
mod tests;
