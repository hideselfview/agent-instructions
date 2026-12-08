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

/// Gives <copy>'s fingerprint folder the file of the kind <kind>, used at
/// <used>.
fn used_by(copy: &Path, kind: &str, used: i64) {
    let file = copy
        .join("fingerprint")
        .join(format!("{}{kind}", crate::units::record::MARKER));
    crate::testing::fill(&file, 1);
    set_mtime(&file, used);
}

fn set_mtime(path: &Path, used: i64) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let at = libc::timeval {
        tv_sec: used,
        tv_usec: 0,
    };
    assert_eq!(unsafe { libc::utimes(name.as_ptr(), [at, at].as_ptr()) }, 0);
}

fn record_of(kinds: &[(&str, std::ops::Range<i64>)]) -> Record {
    kinds
        .iter()
        .map(|(kind, starts)| {
            (
                kind.to_string(),
                starts.clone().map(|start| start * 100).collect(),
            )
        })
        .collect()
}

/// A run is counted by its kind, and the record keeps each kind's last 10
/// starts.
#[test]
fn a_counted_run_keeps_its_kinds_last_ten_starts() {
    let scratch = crate::testing::Scratch::new("runs-count");
    for start in 1..=12 {
        count_run(&scratch.dir, "test", start).unwrap();
    }
    let record = count_run(&scratch.dir, "check", 20).unwrap();
    assert_eq!(record["test"], (3..=12).collect::<Vec<i64>>());
    assert_eq!(record["check"], vec![20]);
}

/// A copy that a kind used last before that kind's oldest recorded run goes,
/// and a copy that any kind used since stays.
#[test]
fn a_copy_stays_while_any_kind_used_it_in_its_window() {
    let scratch = crate::testing::Scratch::new("runs-kinds");
    let folder = scratch.dir.join("target");
    let profile = folder.join("debug");
    let record = record_of(&[("check", 10..20), ("clippy", 15..16)]);
    let stale = unit(&profile, "dep", 'a', 5_000);
    used_by(&stale, "check", 900);
    let current = unit(&profile, "dep", 'b', 5_000);
    used_by(&current, "check", 1_500);
    let rare = unit(&profile, "dep", 'c', 5_000);
    used_by(&rare, "clippy", 1_500);
    let both = unit(&profile, "dep", 'd', 5_000);
    used_by(&both, "check", 900);
    used_by(&both, "clippy", 1_600);
    let said = delete_unused(&[folder], &record).unwrap().unwrap();
    assert!(said.starts_with("deleted 1 build copy"), "{said}");
    assert!(!stale.exists());
    assert!(current.exists() && rare.exists() && both.exists());
}

/// A copy with no file of any kind goes only once a kind has filled its
/// window, and only when it is older than the oldest start of the kinds that
/// have.
#[test]
fn a_copy_no_kind_marked_waits_for_a_full_window() {
    let scratch = crate::testing::Scratch::new("runs-legacy");
    let folder = scratch.dir.join("target");
    let profile = folder.join("debug");
    let old = unit(&profile, "dep", 'a', 500);
    let newer = unit(&profile, "dep", 'b', 1_500);
    let partial = record_of(&[("check", 10..19)]);
    assert_eq!(
        delete_unused(std::slice::from_ref(&folder), &partial).unwrap(),
        None
    );
    let full = record_of(&[("check", 10..20), ("clippy", 5..6)]);
    let said = delete_unused(&[folder, scratch.dir.join("gone")], &full)
        .unwrap()
        .unwrap();
    assert!(said.starts_with("deleted 1 build copy"), "{said}");
    assert!(!old.exists());
    assert!(newer.exists());
}

#[test]
fn a_kind_key_is_one_file_name() {
    let words = |text: &str| -> Vec<String> { text.split(' ').map(String::from).collect() };
    assert_eq!(kind_key(&words("nextest run")), "nextest-run");
    assert_eq!(kind_key(&words("clippy")), "clippy");
}
