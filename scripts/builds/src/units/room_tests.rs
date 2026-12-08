use super::*;

const MIB: u64 = 1024;

/// A unit folder of cargo's unit folders layout in <profile>: <package>'s
/// unit <hash> with <mib> of output, last used at <used>.
fn unit(profile: &Path, package: &str, hash: char, mib: u64, used: i64) -> PathBuf {
    let folder = profile
        .join("build")
        .join(package)
        .join(hash.to_string().repeat(16));
    crate::testing::fill(&folder.join("out/lib.a"), (mib * MIB) as usize);
    let fingerprint = folder.join("fingerprint");
    crate::testing::fill(&fingerprint.join("lib-x"), 1);
    let at = filetime(used);
    for path in [fingerprint.join("lib-x"), fingerprint] {
        set_mtime(&path, at);
    }
    folder
}

fn filetime(at: i64) -> libc::timeval {
    libc::timeval {
        tv_sec: at,
        tv_usec: 0,
    }
}

fn set_mtime(path: &Path, at: libc::timeval) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let times = [at, at];
    assert_eq!(unsafe { libc::utimes(name.as_ptr(), times.as_ptr()) }, 0);
}

/// A folder of the unit folders layout over its cap loses the copies no build
/// used for longest, until it and the most a build grew it fit the cap, and
/// keeps the ones the last builds used.
#[test]
fn a_folder_over_its_cap_loses_its_least_used_copies_until_a_build_fits() {
    let scratch = crate::testing::Scratch::new("room-copies");
    let folder = scratch.dir.join("target-macos");
    let profile = folder.join("debug");
    let oldest = unit(&profile, "bae-bridge", 'a', 4, 1_000);
    let older = unit(&profile, "bae-bridge", 'b', 4, 2_000);
    let newer = unit(&profile, "bae-bridge", 'c', 4, 3_000);
    let newest = unit(&profile, "dep", 'd', 1, 4_000);
    let place = Folder {
        key: "target-macos".to_string(),
        path: folder.clone(),
        cap_kib: 10 * MIB,
    };
    // The last room-making left 9 MiB, and the build since grew it by about
    // 4.
    let mut booking = Booking {
        left_kib: 9 * MIB,
        grows_kib: 0,
    };
    let (made, said) = make_room(&place, &mut booking).unwrap();
    assert!(
        booking.grows_kib >= 4 * MIB && booking.grows_kib < 5 * MIB,
        "{booking:?}"
    );
    assert!(matches!(made, Made::Copies(2, _)), "{made:?}: {said}");
    assert!(!oldest.exists() && !older.exists());
    assert!(newer.exists() && newest.exists());
    assert!(
        booking.left_kib + booking.grows_kib <= place.cap_kib,
        "{booking:?}"
    );
    assert!(
        said.contains("so its next build fits in its 10M cap"),
        "{said}"
    );

    // Nothing grew it since: the folder and its booking fit.
    let (made, _) = make_room(&place, &mut booking).unwrap();
    assert_eq!(made, Made::Fits);
    assert!(newer.exists());
}

/// A folder whose build copies are too few to free the room goes whole, and
/// the record of the root's folders keeps each folder's booking.
#[test]
fn a_folder_its_copies_cannot_free_goes_whole_and_the_root_records_its_booking() {
    let scratch = crate::testing::Scratch::new("room-whole");
    let root = scratch.dir.join("root");
    let folder = root.join("bae-macos/bae/.build");
    crate::testing::fill(&folder.join("runApp/app"), (3 * MIB) as usize);
    let folders = [Folder {
        key: "bae-macos/bae/.build".to_string(),
        path: folder.clone(),
        cap_kib: 2 * MIB,
    }];
    let said = make_room_in(&root, &folders).unwrap();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("whole"), "{said:?}");
    assert!(folder.is_dir() && !folder.join("runApp").exists());
    let bookings: Bookings = crate::readings_file::read_value(&root.join(RECORD)).unwrap();
    let booking = bookings["bae-macos/bae/.build"];
    assert!(booking.grows_kib >= 3 * MIB, "{booking:?}");
    assert!(booking.left_kib < MIB, "{booking:?}");
}
