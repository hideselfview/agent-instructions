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
    let booking = Booking {
        left_kib: 9 * MIB,
        emptied: false,
        growths_kib: Vec::new(),
    };
    let (said, booking) = make_room(&place, Some(booking), None).unwrap();
    let grows = booking.grows_kib();
    assert!((4 * MIB..5 * MIB).contains(&grows), "{booking:?}");
    assert!(said.starts_with("deleted 2 build copies"), "{said}");
    assert!(!oldest.exists() && !older.exists());
    assert!(newer.exists() && newest.exists());
    assert!(booking.left_kib + grows <= place.cap_kib, "{booking:?}");
    assert!(
        said.contains("so its next build fits in its 10M cap"),
        "{said}"
    );

    // Nothing grew it since: the folder and its booking fit.
    let (said, booking) = make_room(&place, Some(booking), None).unwrap();
    assert_eq!(said, "");
    assert!(newer.exists());
    assert_eq!(booking.growths_kib.len(), 2, "{booking:?}");
}

/// A folder under its cap still loses the copies that none of its last
/// `GROWTHS_KEPT` builds used, and keeps the ones the oldest of those builds
/// or a later one used. A record that has fewer builds deletes none.
#[test]
fn copies_none_of_the_last_builds_used_go_though_the_folder_fits() {
    let scratch = crate::testing::Scratch::new("room-unread");
    let root = scratch.dir.join("root");
    let folder = root.join("target");
    let profile = folder.join("debug");
    let superseded = unit(&profile, "dep", 'a', 1, 100);
    let read_by_the_oldest = unit(&profile, "dep", 'b', 1, 1_000);
    let read_lately = unit(&profile, "dep", 'c', 1, 2_500);
    let folders = [Folder {
        key: "target".to_string(),
        path: folder.clone(),
        cap_kib: 100 * MIB,
    }];
    // Nine builds began at 1000, 1100 and so on; with a build that makes room
    // again, each is counted once.
    for n in 0..GROWTHS_KEPT as i64 - 1 {
        let now = 1_000 + n * 100;
        assert!(
            make_room_in(&root, &folders, now, Counts::Build)
                .unwrap()
                .is_empty()
        );
        assert!(
            make_room_in(&root, &folders, now + 1, Counts::SameBuild)
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        superseded.exists(),
        "nothing is judged unread before ten builds"
    );

    // The tenth build: the oldest of the last ten began at 1000.
    let said = make_room_in(&root, &folders, 1_900, Counts::Build).unwrap();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("deleted 1 build copy"), "{said:?}");
    assert!(
        said[0].contains("none of its last 10 builds used"),
        "{said:?}"
    );
    assert!(!superseded.exists());
    assert!(read_by_the_oldest.exists() && read_lately.exists());
    let starts: Vec<i64> = crate::readings_file::read_value(&root.join(BUILDS)).unwrap();
    assert_eq!(starts.len(), GROWTHS_KEPT);
    assert_eq!(starts.last(), Some(&1_900));
}

/// A booking keeps the growths of the last `GROWTHS_KEPT` builds, so an old
/// large growth stops counting.
#[test]
fn a_booking_books_the_most_one_of_the_last_builds_grew_the_folder() {
    let mut booking = Booking {
        left_kib: 0,
        emptied: false,
        growths_kib: vec![Some(50)],
    };
    for _ in 0..GROWTHS_KEPT - 2 {
        booking.measured(booking.left_kib + 5);
    }
    // A refill of an emptied folder books no growth, and counts as a build.
    booking.emptied = true;
    booking.measured(booking.left_kib + 80);
    booking.emptied = false;
    assert_eq!(booking.grows_kib(), 50);
    booking.measured(booking.left_kib + 5);
    assert_eq!(booking.grows_kib(), 5, "{booking:?}");
}

/// A folder with no record books no growth, since nothing measured one: it
/// goes whole only when it alone passes its cap. The refill of a folder
/// room-making emptied books no growth either, and the root's record keeps
/// each folder's booking.
#[test]
fn a_first_measure_and_the_refill_of_an_emptied_folder_book_no_growth() {
    let scratch = crate::testing::Scratch::new("room-whole");
    let root = scratch.dir.join("root");
    let folder = root.join("bae-macos/bae/.build");
    let folders = [Folder {
        key: "bae-macos/bae/.build".to_string(),
        path: folder.clone(),
        cap_kib: 2 * MIB,
    }];
    crate::testing::fill(&folder.join("runApp/app"), MIB as usize);
    assert!(
        make_room_in(&root, &folders, 1_000, Counts::Build)
            .unwrap()
            .is_empty()
    );
    let record = || -> Booking {
        let bookings: Bookings = crate::readings_file::read_value(&root.join(RECORD)).unwrap();
        bookings["bae-macos/bae/.build"].clone()
    };
    assert_eq!(record().growths_kib, Vec::<Option<u64>>::new());

    // A build grew it past its cap: the folder goes whole.
    crate::testing::fill(&folder.join("runApp/more"), 1536);
    let said = make_room_in(&root, &folders, 1_000, Counts::Build).unwrap();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("whole"), "{said:?}");
    assert!(folder.is_dir() && !folder.join("runApp").exists());
    let emptied = record();
    assert!(emptied.emptied && emptied.left_kib < MIB, "{emptied:?}");

    // The next build refilled it: its growth is not booked, and the folder
    // and the growth of the build that passed the cap fit.
    crate::testing::fill(&folder.join("runApp/app"), 400);
    assert!(
        make_room_in(&root, &folders, 1_000, Counts::Build)
            .unwrap()
            .is_empty()
    );
    let refilled = record().growths_kib;
    assert_eq!(refilled[..refilled.len() - 1], emptied.growths_kib[..]);
    assert_eq!(refilled.last(), Some(&None));
}

/// `builds units room` on a host makes room while the build's
/// `builds __hold-guard` there holds the checkout's guard shared, and
/// returns: the room step runs under the build's hold and never waits on it.
#[test]
fn the_room_step_on_a_host_makes_room_under_the_builds_hold_of_its_guard() {
    let scratch = crate::testing::Scratch::new("room-host");
    let places = scratch.places();
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1M\n");
    let top = scratch.dir.join("demo-worktrees/app-1");
    let top_arg = top.display().to_string();
    crate::testing::git(&main, &["worktree", "add", "-q", "--detach", &top_arg]);
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::write(
        places.app_checkouts_file("demo", crate::lane::Lane::MAC),
        "app-1\n",
    )
    .unwrap();
    let root = places.root.join("demo").join("app-1");
    std::fs::create_dir_all(&root).unwrap();
    crate::checkout::Root::mark(&root, &top).unwrap();
    let old = root.join("target/debug/build/dep/aaaaaaaaaaaaaaaa");
    crate::testing::fill(&old.join("out/lib.a"), 2048);
    crate::testing::fill(&old.join("fingerprint/lib-dep"), 1);
    let builds_hold = super::super::hold_guard_of(&places, "demo", "app-1")
        .unwrap()
        .unwrap();
    let (done, finished) = std::sync::mpsc::channel();
    let room_places = places.clone();
    std::thread::spawn(move || {
        let args = crate::args::Args::of(
            crate::command::Command::Units(crate::command::units::Room),
            &["demo".to_string(), "app-1".to_string()],
        )
        .unwrap();
        let _ = done.send(cmd_room(&room_places, &args).map_err(|error| error.to_string()));
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the room step waited on the build's own hold of the guard")
        .unwrap();
    assert!(!old.exists(), "the copy passed the cap");
    drop(builds_hold);
}
