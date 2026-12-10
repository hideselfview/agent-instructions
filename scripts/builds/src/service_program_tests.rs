use super::*;

/// A stand-in builds at <path> that says `builds <version>` to `version`.
fn builds_saying(path: &Path, version: &str) {
    crate::whole_file::write_executable(path, format!("#!/bin/sh\necho 'builds {version}'\n"))
        .unwrap();
}

/// The program of a key is copied once and never written over: a second
/// put of the same key, from a program of another version, leaves the file
/// launchd's job names as it was.
#[test]
fn a_keys_program_is_copied_once_and_never_replaced() {
    let scratch = crate::testing::Scratch::new("service-once");
    let home = scratch.dir.join("home");
    let (first, second) = (scratch.dir.join("first"), scratch.dir.join("second"));
    builds_saying(&first, "aaaa");
    builds_saying(&second, "bbbb");
    let held = hold(&home, "pool").unwrap();
    let put = held.put("c0de", &first, "aaaa").unwrap();
    assert_eq!(put, path(&home, "pool", "c0de"));
    let before = std::fs::metadata(&put).unwrap();
    assert_eq!(held.put("c0de", &second, "bbbb").unwrap(), put);
    let after = std::fs::metadata(&put).unwrap();
    assert_eq!(
        std::os::unix::fs::MetadataExt::ino(&before),
        std::os::unix::fs::MetadataExt::ino(&after)
    );
    assert!(std::fs::read_to_string(&put).unwrap().contains("aaaa"));
}

/// A program that says another version than the one the install expects
/// was replaced after the install started: the put fails and leaves no
/// program for the key.
#[test]
fn a_program_of_another_version_is_refused() {
    let scratch = crate::testing::Scratch::new("service-replaced");
    let home = scratch.dir.join("home");
    let program = scratch.dir.join("builds");
    builds_saying(&program, "bbbb");
    let held = hold(&home, "cleanup").unwrap();
    let error = held.put("aaaa", &program, "aaaa").unwrap_err().text();
    assert!(error.contains("not \"builds aaaa\""), "{error}");
    let folder = path(&home, "cleanup", "aaaa");
    let folder = folder.parent().unwrap();
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
}

/// Once the job of a key is loaded, the folders of the other keys go, and
/// the lock stays.
#[test]
fn the_other_keys_folders_go() {
    let scratch = crate::testing::Scratch::new("service-others");
    let home = scratch.dir.join("home");
    let program = scratch.dir.join("builds");
    builds_saying(&program, "v");
    let held = hold(&home, "pool").unwrap();
    let old = held.put("old", &program, "v").unwrap();
    let new = held.put("new", &program, "v").unwrap();
    held.remove_others(&["new"]).unwrap();
    assert!(new.is_file());
    assert!(!old.parent().unwrap().exists());
    assert!(home.join(FOLDER).join("pool/.lock").is_file());
}
