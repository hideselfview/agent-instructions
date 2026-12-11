use super::*;
use crate::fail::Fail;
use crate::testing::{Scratch, fill};
use std::os::unix::process::CommandExt;

/// Kills <build> and the `sleep` its `lockf` runs: killing `lockf` alone
/// leaves the child alive, holding the test's output open for its 60 seconds.
fn kill_group(build: &mut std::process::Child) {
    let group = build.id() as libc::pid_t;
    assert_eq!(unsafe { libc::kill(-group, libc::SIGKILL) }, 0);
    build.wait().unwrap();
}

#[test]
fn a_held_cargo_lock_keeps_the_folder() {
    let scratch = Scratch::new("evict-lock");
    let places = scratch.places();
    let folder = places.root.join("demo/side-1/target");
    fill(&folder.join("debug/blob"), 4);
    std::fs::write(folder.join("debug/.cargo-lock"), "").unwrap();
    // A build in another process holds the lock, as cargo does: a lock this
    // process held would also be held, for a moment, by every child another
    // test forks.
    let lock = folder.join("debug/.cargo-lock");
    let mut build = Command::new("lockf")
        .arg("-k")
        .arg(&lock)
        .args(["sh", "-c", "echo held; exec sleep 60"])
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let mut said = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(build.stdout.take().unwrap()),
        &mut said,
    )
    .unwrap();
    assert_eq!(said, "held\n");
    let kept = evict(
        &places,
        &scratch.with_lsof(),
        &folder,
        Removal::Now,
        &crate::evict::Deleted::default(),
    );
    kill_group(&mut build);
    assert_eq!(
        kept.unwrap(),
        Evicted::InUse,
        "a folder whose cargo lock a build holds was deleted"
    );
    assert!(folder.join("debug/blob").exists());
    assert_eq!(
        evict(
            &places,
            &scratch.with_lsof(),
            &folder,
            Removal::Now,
            &crate::evict::Deleted::default(),
        )
        .unwrap(),
        Evicted::Deleted
    );
    assert!(!folder.exists(), "the folder was not moved");
}

#[test]
fn a_process_working_inside_keeps_the_folder() {
    let scratch = Scratch::new("evict-cwd");
    let places = scratch.places();
    let folder = places.root.join("DerivedData/entry");
    fill(&folder.join("Build/blob"), 4);
    let mut sleeper = Command::new("sleep")
        .arg("60")
        .current_dir(folder.join("Build"))
        .spawn()
        .unwrap();
    let kept = evict(
        &places,
        &scratch.with_lsof(),
        &folder,
        Removal::Now,
        &crate::evict::Deleted::default(),
    );
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    assert_eq!(
        kept.unwrap(),
        Evicted::InUse,
        "a folder a process works in was deleted"
    );
    assert_eq!(
        evict(
            &places,
            &scratch.with_lsof(),
            &folder,
            Removal::Now,
            &crate::evict::Deleted::default(),
        )
        .unwrap(),
        Evicted::Deleted
    );
    assert!(!folder.exists());
    assert_eq!(
        std::fs::read_dir(places.trash()).unwrap().count(),
        0,
        "Removal::Now left the slot"
    );
}

#[test]
fn a_folder_another_process_renamed_away_first_is_not_this_eviction_s() {
    // Two processes can pick the same DerivedData entry; the one whose rename
    // finds it gone deleted nothing, and says so.
    let scratch = Scratch::new("evict-lost-rename");
    let places = scratch.places();
    let slot = places.root.join("slot");
    std::fs::create_dir_all(&slot).unwrap();
    let gone = places.root.join("DerivedData/entry");
    let moved = move_in(&gone, &slot, std::ffi::OsStr::new("entry")).unwrap();
    assert!(
        !moved,
        "a rename that found the folder gone counted as a deletion"
    );
    assert!(!gone.exists());
}

#[test]
fn a_refused_move_returns_the_filesystem_error_and_cleans_the_empty_slot() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("evict-refused-move");
    let places = scratch.places();
    let parent = places.root.join("DerivedData");
    let folder = parent.join("entry");
    fill(&folder.join("Build/blob"), 4);
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).unwrap();
    let moved = evict(
        &places,
        &scratch.with_lsof(),
        &folder,
        Removal::Now,
        &crate::evict::Deleted::default(),
    );
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert!(matches!(moved, Err(Fail::Move { from, error, .. })
        if from == folder.canonicalize().unwrap() && error.kind() == std::io::ErrorKind::PermissionDenied));
    assert!(folder.is_dir());
    assert_eq!(std::fs::read_dir(places.trash()).unwrap().count(), 0);
}

/// Sets <path>'s file flags (chflags).
fn flag(path: &Path, flags: u32) {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: <path> is a NUL-terminated string that outlives the call.
    let set = unsafe { libc::chflags(path.as_ptr(), flags) };
    assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
}

#[test]
fn a_removal_that_never_completes_leaves_the_slot_to_the_next_emptier() {
    // A folder the removal cannot empty: a file with the user immutable flag
    // cannot be unlinked, whatever the permissions of the folders. No process
    // holds anything in the folder, so nothing another test forks can make
    // the eviction find it in use.
    let scratch = Scratch::new("evict-stuck-removal");
    let places = scratch.places();
    let folder = places.root.join("DerivedData/entry");
    fill(&folder.join("Build/blob"), 4);
    flag(&folder.join("Build/blob"), libc::UF_IMMUTABLE);
    let moved = evict(
        &places,
        &scratch.with_lsof(),
        &folder,
        Removal::Now,
        &crate::evict::Deleted::default(),
    );
    let slots: Vec<PathBuf> = std::fs::read_dir(places.trash())
        .unwrap()
        .map(|slot| slot.unwrap().path())
        .collect();
    // Let the emptier below remove it.
    for slot in &slots {
        flag(&slot.join("entry/Build/blob"), 0);
    }
    assert_eq!(
        moved.expect("a removal that could not finish failed the build"),
        Evicted::Deleted,
        "the folder had been moved"
    );
    assert!(!folder.exists());
    assert_eq!(slots.len(), 1, "the slot is the trash's to empty");
    crate::trash::empty_now(&places, &crate::evict::Deleted::default()).unwrap();
    assert_eq!(
        std::fs::read_dir(places.trash()).map_or(0, |dir| dir.count()),
        0
    );
}
