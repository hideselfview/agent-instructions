use super::*;
use crate::testing::Scratch;
use std::os::unix::fs::MetadataExt;

/// A file of <len> bytes, each <byte>, with modification time <secs>.
fn output(file: &Path, byte: u8, len: usize, secs: i64) {
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, vec![byte; len]).unwrap();
    set_modified(file, secs, 0).unwrap();
}

fn stored_files(store: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for (_, prefix) in capped_store::tops_in(store).unwrap() {
        for (_, file) in capped_store::entries_in(&prefix).unwrap() {
            found.push(file);
        }
    }
    found
}

#[test]
fn a_second_output_with_the_same_bytes_becomes_a_clone_with_its_own_time() {
    let scratch = Scratch::new("rustc-wrapper-clone-same");
    let store = scratch.dir.join("store");
    let (first, second) = (
        scratch.dir.join("a/libx-1.rlib"),
        scratch.dir.join("b/libx-1.rlib"),
    );
    output(&first, 7, 100_000, 1_000_000_000);
    output(&second, 7, 100_000, 1_100_000_000);
    let second_inode = std::fs::metadata(&second).unwrap().ino();

    std::fs::create_dir_all(&store).unwrap();
    assert_eq!(share_one(&store, &first).unwrap(), Shared::Stored);
    assert_eq!(stored_files(&store).len(), 1);
    assert_eq!(share_one(&store, &second).unwrap(), Shared::Replaced);

    assert_eq!(
        stored_files(&store).len(),
        1,
        "the same bytes are stored once"
    );
    assert_eq!(std::fs::read(&second).unwrap(), vec![7u8; 100_000]);
    let after = std::fs::metadata(&second).unwrap();
    assert_ne!(after.ino(), second_inode, "the output is a new file");
    assert_eq!(
        after.mtime(),
        1_100_000_000,
        "cargo reads the output's own time"
    );
    assert_eq!(std::fs::metadata(&first).unwrap().mtime(), 1_000_000_000);
    let stored = std::fs::metadata(&stored_files(&store)[0]).unwrap();
    assert!(
        stored.mtime() > 1_100_000_000,
        "a use marks the stored file used"
    );
    let left: Vec<_> = capped_store::entries_in(second.parent().unwrap()).unwrap();
    assert_eq!(left.len(), 1, "no temporary file stays beside the output");
}

#[test]
fn an_output_with_other_bytes_is_stored_and_stays() {
    let scratch = Scratch::new("rustc-wrapper-clone-other");
    let store = scratch.dir.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let (first, second) = (
        scratch.dir.join("a/libx-1.rlib"),
        scratch.dir.join("b/libx-2.rlib"),
    );
    output(&first, 1, 100_000, 1_000_000_000);
    output(&second, 2, 100_000, 1_000_000_000);
    let inode = std::fs::metadata(&second).unwrap().ino();
    assert_eq!(share_one(&store, &first).unwrap(), Shared::Stored);
    assert_eq!(share_one(&store, &second).unwrap(), Shared::Stored);
    assert_eq!(stored_files(&store).len(), 2);
    assert_eq!(std::fs::metadata(&second).unwrap().ino(), inode);
    assert_eq!(std::fs::read(&second).unwrap(), vec![2u8; 100_000]);
}

#[test]
fn a_small_file_is_left_alone() {
    let scratch = Scratch::new("rustc-wrapper-clone-small");
    let store = scratch.dir.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let file = scratch.dir.join("a/libx-1.d");
    output(&file, 1, 1000, 1_000_000_000);
    assert_eq!(share_one(&store, &file).unwrap(), Shared::Left);
    assert!(stored_files(&store).is_empty());
}

#[test]
fn only_a_folder_on_the_stores_volume_can_hold_a_clone() {
    assert!(can_clone(16, 16));
    assert!(!can_clone(16, 17));
    // /dev is a volume of its own on macOS.
    let scratch = Scratch::new("rustc-wrapper-clone-volume");
    let tmp = std::fs::metadata(&scratch.dir).unwrap().dev();
    let dev = std::fs::metadata("/dev").unwrap().dev();
    assert!(can_clone(tmp, tmp));
    assert!(!can_clone(tmp, dev));
}

#[test]
fn a_failed_clone_leaves_the_output_as_written() {
    let scratch = Scratch::new("rustc-wrapper-clone-failed");
    let store = scratch.dir.join("store");
    std::fs::create_dir_all(&store).unwrap();
    let (first, second) = (
        scratch.dir.join("a/libx-1.rlib"),
        scratch.dir.join("b/libx-1.rlib"),
    );
    output(&first, 7, 100_000, 1_000_000_000);
    output(&second, 7, 100_000, 1_100_000_000);
    assert_eq!(share_one(&store, &first).unwrap(), Shared::Stored);
    // The output's folder is read-only, so the clone cannot be made there.
    let folder = second.parent().unwrap();
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = share_one(&store, &second);
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err());
    assert_eq!(std::fs::read(&second).unwrap(), vec![7u8; 100_000]);
    assert_eq!(std::fs::metadata(&second).unwrap().mtime(), 1_100_000_000);
}

#[test]
fn the_cap_deletes_the_least_recently_used_stored_file_first() {
    let scratch = Scratch::new("rustc-wrapper-clone-prune");
    let tool = scratch.tool(1);
    let store = root(&tool.places);
    std::fs::create_dir_all(&store).unwrap();
    for (byte, secs) in [(1u8, 1_000_000_000i64), (2, 1_100_000_000)] {
        let file = scratch.dir.join(format!("out{byte}/libx.rlib"));
        output(&file, byte, 100_000, 1_000_000_000);
        share_one(&store, &file).unwrap();
        for stored in stored_files(&store) {
            if std::fs::read(&stored).unwrap()[0] == byte {
                set_modified(&stored, secs, 0).unwrap();
            }
        }
    }
    prune_to(&tool, Run::Real, 100).unwrap();
    let left = stored_files(&store);
    assert_eq!(left.len(), 1);
    assert_eq!(std::fs::read(&left[0]).unwrap()[0], 2);
}
