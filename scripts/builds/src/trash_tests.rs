use std::sync::mpsc;
use std::time::Duration;

use super::*;
use crate::testing::{Scratch, fill};

const BLOCKED: Duration = Duration::from_millis(400);

fn emptier_in_thread(places: &Places) -> mpsc::Receiver<Result<()>> {
    let (done, finished) = mpsc::channel();
    let places = places.clone();
    std::thread::spawn(move || {
        done.send(empty_now(&places, &crate::evict::Deleted::default()))
            .unwrap();
    });
    finished
}

fn emptying_folders(places: &Places) -> Vec<PathBuf> {
    std::fs::read_dir(&places.root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(EMPTYING_PREFIX)
        })
        .collect()
}

#[test]
fn an_eviction_holding_the_shared_lock_keeps_an_emptier_from_renaming_the_trash() {
    let scratch = Scratch::new("trash-shared");
    let places = scratch.places();
    fill(&places.trash().join("evict.old/blob"), 4);
    let eviction = lock_shared(&places).unwrap();
    let finished = emptier_in_thread(&places);
    assert!(
        finished.recv_timeout(BLOCKED).is_err(),
        "the emptier renamed the trash under an eviction"
    );
    assert!(
        places.trash().join("evict.old/blob").exists(),
        "the trash was taken while an eviction held the lock"
    );
    drop(eviction);
    finished
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap();
    assert!(!places.trash().exists());
    assert!(emptying_folders(&places).is_empty());
}

#[test]
fn an_emptier_never_takes_a_slot_from_an_eviction_that_made_it() {
    let scratch = Scratch::new("trash-slot");
    let places = scratch.places();
    let folder = places.root.join("demo/side-1/target");
    fill(&folder.join("debug/blob"), 4);
    let slot = Slot::make(&places).unwrap();
    let finished = emptier_in_thread(&places);
    assert!(finished.recv_timeout(BLOCKED).is_err());
    // The rename into the slot happens after the emptier asked to take the
    // trash; it must still find the slot.
    std::fs::rename(&folder, slot.path.join("target")).unwrap();
    slot.remove_now();
    finished
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap();
    assert!(!folder.exists() && !places.trash().exists());
}

#[test]
fn an_emptier_waits_for_a_slot_another_process_is_removing() {
    let scratch = Scratch::new("trash-slot-lock");
    let places = scratch.places();
    let slot = places.trash().join("evict.busy");
    fill(&slot.join("blob"), 4);
    let lock = lock_folder(&slot).unwrap();
    let finished = emptier_in_thread(&places);
    assert!(
        finished.recv_timeout(BLOCKED).is_err(),
        "the emptier removed a slot another process still holds"
    );
    drop(lock);
    finished
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap();
    assert!(emptying_folders(&places).is_empty());
}

#[test]
fn an_eviction_after_the_trash_was_taken_makes_a_fresh_one() {
    let scratch = Scratch::new("trash-fresh");
    let places = scratch.places();
    let folder = places.root.join("demo/side-1/target");
    fill(&folder.join("debug/blob"), 4);
    fill(&places.trash().join("evict.old/blob"), 4);
    empty_now(&places, &crate::evict::Deleted::default()).unwrap();
    assert_eq!(
        crate::evict::evict(
            &places,
            &scratch.with_lsof(),
            &folder,
            crate::evict::Recreate::No,
            crate::evict::Removal::Now,
            &crate::evict::Deleted::default(),
        )
        .unwrap(),
        crate::evict::Evicted::Deleted
    );
    assert!(!folder.exists());
}

#[test]
fn a_folder_a_killed_emptier_left_is_emptied_by_the_next() {
    let scratch = Scratch::new("trash-leftover");
    let places = scratch.places();
    let left = places.root.join(format!("{EMPTYING_PREFIX}ABCDEFGH"));
    fill(&left.join("evict.dead/blob"), 4);
    fill(&places.trash().join("evict.new/blob"), 4);
    empty_now(&places, &crate::evict::Deleted::default()).unwrap();
    assert!(!left.exists() && !places.trash().exists());
}

#[test]
fn an_emptier_counts_each_slot_an_earlier_process_left() {
    let scratch = Scratch::new("trash-count");
    let places = scratch.places();
    fill(&places.trash().join("evict.one/blob"), 4);
    fill(&places.trash().join("evict.two/blob"), 4);
    let deleted = crate::evict::Deleted::default();
    empty_now(&places, &deleted).unwrap();
    assert_eq!(deleted.folders(), 2);
}

/// An eviction's background removal holds its slot while it runs, and the
/// emptier that waits for it must not count the slot again; a slot an earlier
/// process left beside it counts once.
#[test]
fn a_slot_this_command_made_is_counted_once_and_a_leftover_beside_it_once() {
    let scratch = Scratch::new("trash-once");
    let places = scratch.places();
    let folder = places.root.join("demo/side-1/target");
    fill(&folder.join("debug/blob"), 4);
    fill(&places.trash().join("evict.left/blob"), 4);
    let deleted = crate::evict::Deleted::default();
    crate::evict::evict(
        &places,
        &scratch.with_lsof(),
        &folder,
        crate::evict::Recreate::No,
        crate::evict::Removal::Background,
        &deleted,
    )
    .unwrap();
    empty_now(&places, &deleted).unwrap();
    assert_eq!(deleted.folders(), 2);
}

/// A removal that cannot finish leaves this command's slot in the trash with
/// its folder already counted; the emptier that removes it later counts
/// nothing more.
#[test]
fn a_slot_this_commands_removal_could_not_finish_is_not_counted_again() {
    let scratch = Scratch::new("trash-failed-once");
    let places = scratch.places();
    let folder = places.root.join("demo/side-1/target");
    let held = folder.join("debug/blob");
    fill(&held, 4);
    let flag = |value: &str| {
        assert!(
            std::process::Command::new("/usr/bin/chflags")
                .arg(value)
                .arg(&held)
                .status()
                .unwrap()
                .success()
        );
    };
    flag("uchg");
    let deleted = crate::evict::Deleted::default();
    let evicted = crate::evict::evict(
        &places,
        &scratch.with_lsof(),
        &folder,
        crate::evict::Recreate::No,
        crate::evict::Removal::Now,
        &deleted,
    );
    let slot = std::fs::read_dir(places.trash())
        .unwrap()
        .next()
        .expect("the removal that failed left the slot")
        .unwrap()
        .path();
    std::process::Command::new("/usr/bin/chflags")
        .arg("-R")
        .arg("nouchg")
        .arg(&slot)
        .status()
        .unwrap();
    evicted.unwrap();
    empty_now(&places, &deleted).unwrap();
    assert_eq!(deleted.folders(), 1);
}

/// A folder whose subfolders Bazel left without write permission is
/// removed whole.
#[test]
fn removes_a_tree_with_read_only_folders() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = crate::testing::Scratch::new("trash-read-only");
    let tree = scratch.dir.join("tree");
    let inner = tree.join("out/bin");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::write(inner.join("lib.a"), "x").unwrap();
    for dir in [&inner, &tree.join("out")] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    }
    assert!(remove_or_warn(&tree));
    assert!(!tree.exists());
}
