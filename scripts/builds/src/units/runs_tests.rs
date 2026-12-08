use super::*;

fn unit(profile: &Path, package: &str, hash: char, used: i64) -> PathBuf {
    let folder = profile
        .join("build")
        .join(package)
        .join(hash.to_string().repeat(16));
    crate::testing::fill(&folder.join("out/lib.a"), 4);
    let fingerprint = folder.join("fingerprint");
    crate::testing::fill(&fingerprint.join("lib-x"), 1);
    for path in [fingerprint.join("lib-x"), fingerprint] {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        let at = libc::timeval {
            tv_sec: used,
            tv_usec: 0,
        };
        assert_eq!(unsafe { libc::utimes(name.as_ptr(), [at, at].as_ptr()) }, 0);
    }
    folder
}

fn runs(starts: std::ops::Range<i64>) -> Vec<i64> {
    starts.map(|start| start * 100).collect()
}

/// Nothing is deleted until one kind has filled its window, and then the
/// oldest start of any kind's record is the line: a kind that ran less keeps
/// the copies its runs used, and never holds back the deletion.
#[test]
fn the_line_is_the_oldest_start_once_one_kind_has_filled_its_window() {
    let mut record = Record::new();
    record.insert("clippy".into(), runs(1..10));
    assert_eq!(unused_before(&record), None, "no kind has 10 runs");
    record.insert("check".into(), runs(10..20));
    assert_eq!(unused_before(&record), Some(100));
    record.insert("bench".into(), vec![50]);
    assert_eq!(unused_before(&record), Some(50));
    assert_eq!(unused_before(&Record::new()), None);
}

/// A run is counted by its kind, the record keeps each kind's last 10, and
/// the first 9 runs of a kind give no line.
#[test]
fn a_counted_run_keeps_its_kinds_last_ten_starts() {
    let scratch = crate::testing::Scratch::new("runs-count");
    for start in 1..=9 {
        assert_eq!(count_run(&scratch.dir, "test", start).unwrap(), None);
    }
    assert_eq!(count_run(&scratch.dir, "test", 10).unwrap(), Some(1));
    assert_eq!(count_run(&scratch.dir, "test", 11).unwrap(), Some(2));
    // The line stays the oldest start of any kind's record.
    assert_eq!(count_run(&scratch.dir, "check", 12).unwrap(), Some(2));
}

/// Copies last used before the line go, in either profile's `build` folder,
/// and the ones used since stay.
#[test]
fn copies_used_before_the_line_are_deleted_and_the_rest_stay() {
    let scratch = crate::testing::Scratch::new("runs-delete");
    let folder = scratch.dir.join("target");
    let profile = folder.join("debug");
    let old = unit(&profile, "bae-library", 'a', 500);
    let on_the_line = unit(&profile, "bae-library", 'b', 1_000);
    let new = unit(&profile, "dep", 'c', 2_000);
    let said = delete_unused(&[folder, scratch.dir.join("gone")], 1_000)
        .unwrap()
        .unwrap();
    assert!(said.starts_with("deleted 1 build copy"), "{said}");
    assert!(!old.exists());
    assert!(on_the_line.exists() && new.exists());
    assert_eq!(
        delete_unused(&[scratch.dir.join("target")], 1_000).unwrap(),
        None
    );
}
