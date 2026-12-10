use super::*;
use std::path::PathBuf;

use crate::testing::{Scratch, fill};

#[test]
fn a_pattern_matches_names_with_any_run_for_each_star() {
    assert!(matches("*", "anything"));
    assert!(matches("transforms-*", "transforms-4"));
    assert!(!matches("transforms-*", "jars-9"));
    assert!(matches("*.*", "8.10.2"));
    assert!(!matches("*.*", "modules-2"));
    assert!(matches("a*b*c", "a-b-c"));
    assert!(!matches("a*b*c", "a-c"));
}

/// A pattern names the entries at its depth, never a hidden file or a
/// writer's lock file, and nothing below a file.
#[test]
fn patterns_name_the_entries_of_a_cache() {
    let scratch = Scratch::new("cache-entries");
    let dir = scratch.dir.join("gradle");
    fill(&dir.join("gradle.properties"), 1);
    fill(&dir.join("caches/8.10.2/transforms/abc/out.jar"), 1);
    fill(&dir.join("caches/transforms-4/def/out.jar"), 1);
    fill(&dir.join("caches/build-cache-1/0123"), 1);
    fill(&dir.join("caches/build-cache-1/build-cache-1.lock"), 1);
    fill(&dir.join("caches/build-cache-1/.tmp"), 1);
    fill(&dir.join("caches/modules-2/files-2.1/g/m/1.0/sha/m.jar"), 1);
    fill(
        &dir.join("caches/modules-2/metadata-2.106/module-metadata.bin"),
        1,
    );
    fill(&dir.join("wrapper/dists/CACHEDIR.TAG"), 1);
    fill(
        &dir.join("wrapper/dists/gradle-8.10.2-bin/hash/gradle.zip"),
        1,
    );
    let gradle = SHARED_CACHES
        .iter()
        .find(|cache| cache.name == "gradle")
        .unwrap();
    let mut found: Vec<String> = entries_of(gradle, &dir)
        .unwrap()
        .iter()
        .map(|path| path.strip_prefix(&dir).unwrap().display().to_string())
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            "caches/8.10.2/transforms/abc",
            "caches/build-cache-1/0123",
            "caches/modules-2/files-2.1/g/m/1.0/sha",
            "caches/transforms-4/def",
            "wrapper/dists/gradle-8.10.2-bin/hash",
        ]
    );
    let sccache = SHARED_CACHES
        .iter()
        .find(|cache| cache.name == "sccache")
        .unwrap();
    fill(&scratch.dir.join("sccache/a/b/c"), 1);
    assert!(
        entries_of(sccache, &scratch.dir.join("sccache"))
            .unwrap()
            .is_empty(),
        "sccache's cache has entries the floor deletes"
    );
}

/// A Swift packages folder with a file inside and its lock file beside it.
fn packages_folder(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let dir = scratch.dir.join("swift-packages");
    let entry = dir.join("0123456789abcdef");
    fill(&entry.join("checkouts/pkg/file"), 1);
    let lock_path = dir.join("0123456789abcdef.lock");
    std::fs::write(&lock_path, "").unwrap();
    (entry, lock_path)
}

/// No process holds a file anywhere.
fn nothing_held() -> crate::evict::HeldPaths {
    crate::evict::HeldPaths::of(Vec::new())
}

#[test]
fn an_entry_whose_lock_a_writer_holds_stays() {
    let scratch = Scratch::new("cache-entries-locked");
    let (entry, lock_path) = packages_folder(&scratch);
    let _writer = crate::evict::try_lock(&lock_path).unwrap().unwrap();
    assert_eq!(
        delete(&entry, &nothing_held(), Run::Real).unwrap(),
        Trimmed::InUse
    );
    assert!(entry.is_dir(), "an entry whose lock a writer holds went");
}

#[test]
fn an_entry_a_process_holds_a_file_in_stays() {
    let scratch = Scratch::new("cache-entries-held");
    let (entry, _) = packages_folder(&scratch);
    let held = crate::evict::HeldPaths::of(vec![entry.join("checkouts/pkg/file")]);
    assert_eq!(delete(&entry, &held, Run::Real).unwrap(), Trimmed::InUse);
    assert!(entry.is_dir(), "an entry a process holds went");
}

#[test]
fn a_dry_run_deletes_no_entry() {
    let scratch = Scratch::new("cache-entries-dry");
    let (entry, _) = packages_folder(&scratch);
    assert_eq!(
        delete(&entry, &nothing_held(), Run::Dry).unwrap(),
        Trimmed::Deleted
    );
    assert!(entry.is_dir(), "a dry run deleted an entry");
}

/// An entry nothing uses goes, and its lock file stays for the next writer.
#[test]
fn an_entry_nothing_uses_goes_and_its_lock_file_stays() {
    let scratch = Scratch::new("cache-entries-free");
    let (entry, lock_path) = packages_folder(&scratch);
    assert_eq!(
        delete(&entry, &nothing_held(), Run::Real).unwrap(),
        Trimmed::Deleted
    );
    assert!(!entry.exists());
    assert!(lock_path.is_file(), "the entry's lock file went with it");
}
