use super::*;
use crate::testing::Scratch;
use std::os::unix::fs::MetadataExt;

/// A main checkout of repo `app` whose one build folder is `out`, and the
/// places it is in, with the build volume's caches folder.
fn checkout(scratch: &Scratch) -> (Places, std::path::PathBuf, std::path::PathBuf) {
    let places = scratch.places();
    std::fs::create_dir_all(places.caches()).unwrap();
    let top = scratch.repo_path("app");
    crate::testing::repo(&top, "out 1G\n");
    let out = places.checkout_root("app", "main").join("out");
    std::fs::create_dir_all(&out).unwrap();
    (places, top, out)
}

#[test]
fn a_file_the_step_wrote_becomes_a_clone_of_the_stored_copy_with_its_own_time() {
    let scratch = Scratch::new("step-clones-replace");
    let (places, top, out) = checkout(&scratch);
    // Another checkout's file with the same bytes, already in the store.
    let other = scratch.dir.join("other/libx.a");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, vec![5u8; 100_000]).unwrap();
    let store = clone_store::root(&places);
    std::fs::create_dir_all(&store).unwrap();
    assert_eq!(
        clone_store::share_one(&store, &other).unwrap(),
        Shared::Stored
    );

    let since = SystemTime::now();
    let file = out.join("Build/Products/libx.a");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, vec![5u8; 100_000]).unwrap();
    let before = std::fs::metadata(&file).unwrap();

    let summary = share(&places, &top, since).unwrap();

    assert_eq!(
        summary,
        Summary {
            replaced: 1,
            replaced_bytes: 100_000,
            stored: 0,
            open: 0
        }
    );
    let after = std::fs::metadata(&file).unwrap();
    assert_ne!(after.ino(), before.ino(), "the file is a clone now");
    assert_eq!(
        (after.mtime(), after.mtime_nsec()),
        (before.mtime(), before.mtime_nsec()),
        "Xcode and Gradle read the file's own time"
    );
    assert_eq!(std::fs::read(&file).unwrap(), vec![5u8; 100_000]);
}

fn inode(file: &Path) -> u64 {
    std::fs::metadata(file).unwrap().ino()
}

#[test]
fn a_file_from_before_the_step_stays_as_written() {
    let scratch = Scratch::new("step-clones-earlier");
    let (places, top, out) = checkout(&scratch);
    let earlier = out.join("earlier.o");
    std::fs::write(&earlier, vec![1u8; 100_000]).unwrap();
    let since = SystemTime::now();

    assert_eq!(share(&places, &top, since).unwrap(), Summary::default());
}

#[test]
fn a_file_a_process_holds_open_stays_at_its_path() {
    let scratch = Scratch::new("step-clones-held");
    let (places, top, out) = checkout(&scratch);
    let since = SystemTime::now();
    let held = out.join("daemon-cache.bin");
    std::fs::write(&held, vec![2u8; 100_000]).unwrap();
    let _open = std::fs::File::open(&held).unwrap();
    let before = inode(&held);

    let summary = share(&places, &top, since).unwrap();

    assert_eq!(
        summary,
        Summary {
            open: 1,
            ..Summary::default()
        }
    );
    assert_eq!(inode(&held), before);
}

#[test]
fn a_new_file_goes_into_the_store_and_stays_the_file_it_was() {
    let scratch = Scratch::new("step-clones-stored");
    let (places, top, out) = checkout(&scratch);
    let since = SystemTime::now();
    let written = out.join("new.o");
    std::fs::write(&written, vec![4u8; 100_000]).unwrap();
    std::fs::write(out.join("small.o"), vec![3u8; 1000]).unwrap();
    let before = inode(&written);

    let summary = share(&places, &top, since).unwrap();

    assert_eq!(
        summary,
        Summary {
            stored: 1,
            ..Summary::default()
        },
        "a file under the store's least size is not shared"
    );
    assert_eq!(inode(&written), before);
}

#[test]
fn a_folder_in_no_checkout_shares_nothing() {
    let scratch = Scratch::new("step-clones-none");
    let places = scratch.places();
    std::fs::create_dir_all(places.caches()).unwrap();
    let folder = scratch.dir.join("loose");
    std::fs::create_dir_all(&folder).unwrap();

    assert_eq!(
        share(&places, &folder, SystemTime::now()).unwrap(),
        Summary::default()
    );
}
