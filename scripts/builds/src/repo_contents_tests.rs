use super::*;

use crate::testing::{Scratch, age, fill};

/// An entry `<hash>/<uuid>` of <cache> that takes <kib> KiB and was last used
/// <hours> ago.
fn entry(cache: &Path, hash: &str, uuid: &str, kib: usize, hours: u64) -> PathBuf {
    let path = cache.join(hash).join(uuid);
    fill(&path.join("repo/file"), kib);
    let recorded = recorded_inputs(&path);
    std::fs::write(&recorded, "inputs").unwrap();
    age(&recorded, hours);
    path
}

/// An entry's last use is its recorded-inputs file's time and not its files',
/// and the trash, the lock and files are no entries.
#[test]
fn an_entry_s_last_use_is_the_recorded_inputs_time() {
    let scratch = Scratch::new("repo-contents-order");
    let tool = scratch.tool(0);
    let cache = scratch.dir.join("contents");
    let recent = entry(&cache, "aa", "u1", 8, 1);
    let older = entry(&cache, "aa", "u3", 8, 90);
    fill(&cache.join("_trash/gone/file"), 1);
    std::fs::write(cache.join("gc_lock"), "").unwrap();
    let found = entries(&tool, &cache).unwrap();
    let paths: Vec<&PathBuf> = found.iter().map(|entry| &entry.path).collect();
    assert_eq!(paths, [&recent, &older]);
    assert!(found.iter().all(|entry| entry.kib >= 8));
    assert_eq!(found[0].used, tool.now - 3600);
    assert_eq!(found[1].used, tool.now - 90 * 3600);
}

/// A folder with no recorded-inputs file counts as used when it was written.
#[test]
fn a_folder_without_recorded_inputs_counts_as_used_when_written() {
    let scratch = Scratch::new("repo-contents-orphan");
    let tool = scratch.tool(0);
    let cache = scratch.dir.join("contents");
    let orphan = cache.join("aa/u1");
    fill(&orphan.join("file"), 1);
    crate::testing::age_all(&orphan, 70);
    let found = entries(&tool, &cache).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].used, tool.now - 70 * 3600);
}

#[test]
fn a_cache_with_no_folder_has_no_entries() {
    let scratch = Scratch::new("repo-contents-none");
    let tool = scratch.tool(0);
    assert!(
        entries(&tool, &scratch.dir.join("contents"))
            .unwrap()
            .is_empty()
    );
}

/// Deleting takes the folder, read-only files included, and its recorded
/// inputs; a dry run takes nothing.
#[test]
fn deleting_takes_the_folder_and_its_recorded_inputs() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("repo-contents-delete");
    let cache = scratch.dir.join("contents");
    let path = entry(&cache, "aa", "u1", 1, 1);
    delete(&path, Run::Dry).unwrap();
    assert!(path.is_dir() && recorded_inputs(&path).is_file());
    let inner = path.join("repo");
    std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o555)).unwrap();
    delete(&path, Run::Real).unwrap();
    assert!(!path.exists() && !recorded_inputs(&path).exists());
    assert!(cache.join("aa").is_dir(), "the hash folder went");
}

/// An entry that Bazel's own collection deleted after it was listed and
/// before it was measured is left out, and the other entries are kept. The
/// tool answers from a measurement taken while the folder was gone.
#[test]
fn an_entry_deleted_between_listing_and_measuring_is_left_out() {
    let scratch = Scratch::new("repo-contents-vanished");
    let mut tool = scratch.tool(0);
    let cache = scratch.dir.join("contents");
    let kept = entry(&cache, "aa", "u1", 8, 5);
    let vanished = cache.join("bb/u2");
    tool.measure_ahead(vec![vanished.clone()]).unwrap();
    fill(&vanished.join("repo/file"), 8);
    let found = entries(&tool, &cache).unwrap();
    let paths: Vec<&PathBuf> = found.iter().map(|entry| &entry.path).collect();
    assert_eq!(paths, [&kept]);
}
