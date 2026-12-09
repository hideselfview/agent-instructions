use super::*;
use crate::app_config::parse_config;
use crate::app_config::{check_out, run_git};
use crate::testing::{Scratch, git, repo};
use std::os::fd::AsFd;

#[test]
fn the_copy_replaces_the_test_app() {
    let scratch = Scratch::new("build-app-copy");
    let places = scratch.places();
    let config = parse_config("mac build b\nmac app out/out.app\nmac bundle demo.test\n").unwrap();
    let app = copy_path(
        &places,
        "demo",
        Lane::MAC,
        copied_app(&config, Lane::MAC).unwrap(),
    )
    .unwrap();
    assert_eq!(app, places.home.join("Applications/demo-test/out.app"));
    std::fs::create_dir_all(app.join("old")).unwrap();

    let built = scratch.dir.join("built/out.app");
    std::fs::create_dir_all(built.join("new")).unwrap();
    let lock = lock::take_unrecorded_checkout(&places, "demo", Lane::MAC, "side-1").unwrap();
    let copied = copy_out(
        &built,
        &app,
        CheckoutLock::new(&places.root, lock.as_fd(), None),
    )
    .unwrap();
    assert!(
        app.join("old").exists(),
        "the test app stays until its replacement is ready"
    );
    replace(&app, copied).unwrap();
    assert!(app.join("new").exists());
    assert!(!app.join("old").exists());
    assert!(!with_new(&app).exists());
}

/// The Date Added of <path>, which Finder shows and std reads no way.
#[cfg(target_os = "macos")]
fn date_added(path: &Path) -> std::time::SystemTime {
    use std::os::unix::ffi::OsStrExt;
    #[repr(C, packed(4))]
    struct Answer {
        length: u32,
        added: libc::timespec,
    }
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let mut list: libc::attrlist = unsafe { std::mem::zeroed() };
    list.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    list.commonattr = libc::ATTR_CMN_ADDEDTIME;
    let mut answer: Answer = unsafe { std::mem::zeroed() };
    let got = unsafe {
        libc::getattrlist(
            name.as_ptr(),
            (&raw mut list).cast(),
            (&raw mut answer).cast(),
            size_of::<Answer>(),
            0,
        )
    };
    assert_eq!(got, 0, "{}", std::io::Error::last_os_error());
    let added = answer.added;
    std::time::UNIX_EPOCH + Duration::new(added.tv_sec as u64, added.tv_nsec as u32)
}

#[cfg(target_os = "macos")]
#[test]
fn finder_dates_the_test_app_when_it_was_copied_out() {
    use std::fs::{File, FileTimes};
    use std::time::SystemTime;
    let scratch = Scratch::new("build-app-dates");
    let app = scratch.dir.join("Applications/demo-test/out.app");
    let built = scratch.dir.join("built/out.app");
    std::fs::create_dir_all(&built).unwrap();
    std::fs::write(built.join("Info.plist"), "").unwrap();
    // An incremental build keeps the bundle folder it made on an earlier day.
    // Setting an earlier modification time moves the creation time back too.
    let earlier = SystemTime::now() - Duration::from_secs(86_400);
    for path in [built.join("Info.plist"), built.clone()] {
        File::open(path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(earlier))
            .unwrap();
    }

    let places = scratch.places();
    let lock = lock::take_unrecorded_checkout(&places, "demo", Lane::MAC, "side-1").unwrap();
    let before = SystemTime::now();
    let copied = copy_out(
        &built,
        &app,
        CheckoutLock::new(&places.root, lock.as_fd(), None),
    )
    .unwrap();
    replace(&app, copied).unwrap();
    let after = SystemTime::now();

    let folder = std::fs::metadata(&app).unwrap();
    for (column, shown) in [
        ("Date Created", folder.created().unwrap()),
        ("Date Modified", folder.modified().unwrap()),
        ("Date Added", date_added(&app)),
    ] {
        assert!(
            before <= shown && shown <= after,
            "{column} is {shown:?}, outside the copy, {before:?} to {after:?}"
        );
    }
    let inside = std::fs::metadata(app.join("Info.plist")).unwrap();
    assert_eq!(inside.modified().unwrap(), earlier);
}

#[test]
fn a_platform_the_config_lacks_is_refused() {
    let config = parse_config("android build ./a.sh\n").unwrap();
    assert_eq!(
        Target::of(Lane::ANDROID).build(&config).unwrap(),
        ["./a.sh".to_string()]
    );
    assert!(Target::of(Lane::MAC).build(&config).is_err());
    assert!(Target::parse(&config, "tv").is_err());
}

#[test]
fn a_platform_builds_in_its_lane() {
    let config = parse_config("mac build b\nmac app a\nmac bundle c\nandroid build d\n").unwrap();
    assert_eq!(Target::parse(&config, "mac").unwrap().lane(), Lane::MAC);
    assert_eq!(
        Target::parse(&config, "android").unwrap().lane(),
        Lane::ANDROID
    );
}

#[test]
fn no_ref_builds_the_origin_main_the_fetch_brought_not_a_stale_local_main() {
    let scratch = Scratch::new("build-app-default-ref");
    let args = |words: &[&str]| {
        words
            .iter()
            .map(|word| word.to_string())
            .collect::<Vec<_>>()
    };
    let (no_ref, with_ref) = (args(&["demo", "mac"]), args(&["demo", "mac", "v1"]));
    let (no_ref, with_ref) = (
        crate::args::Args::of(crate::command::Command::BuildApp, &no_ref).unwrap(),
        crate::args::Args::of(crate::command::Command::BuildApp, &with_ref).unwrap(),
    );
    let (_, _, default) = parse_args(&no_ref).unwrap();
    let (_, _, explicit) = parse_args(&with_ref).unwrap();
    assert_eq!(explicit, "v1");

    let top = scratch.dir.join("top");
    repo(&top, "out.app 1G\n");
    std::fs::write(
        top.join(CONFIG),
        "mac build mkdir out.app\nmac app out.app\nmac bundle demo.test\n",
    )
    .unwrap();
    git(&top, &["add", CONFIG]);
    git(&top, &["commit", "-q", "-m", "Test app"]);
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    git(&top, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&top, &["push", "-q", "origin", "main"]);

    // Another clone pushes a newer main; the app checkout's local main stays behind.
    let other = scratch.dir.join("other");
    git(
        &scratch.dir,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["config", "user.email", "test@example.com"]);
    git(&other, &["config", "user.name", "test"]);
    std::fs::write(other.join("newer"), "").unwrap();
    git(&other, &["add", "newer"]);
    git(&other, &["commit", "-q", "-m", "Newer"]);
    git(&other, &["push", "-q", "origin", "main"]);
    let newer = run_git(&other, &["rev-parse", "HEAD"]).unwrap();

    let lock =
        lock::take_unrecorded_checkout(&scratch.places(), "demo", Lane::MAC, "side-1").unwrap();
    let volume = scratch.places().root;
    let checkout = CheckoutLock::new(&volume, lock.as_fd(), None);
    let config = check_out(&top, &scratch.system(), default, checkout)
        .unwrap()
        .config;
    assert_eq!(
        run_git(&top, &["rev-parse", "HEAD"]).unwrap(),
        newer,
        "built the stale local main"
    );
    run_command_with(
        &top,
        &config.test_app_of(Lane::MAC).unwrap().build,
        checkout,
        &[],
    )
    .unwrap();
    assert!(top.join("out.app").is_dir() && top.join("newer").exists());
}

#[test]
fn the_mac_build_may_take_a_hosts_checkout_unless_it_runs_a_here_step() {
    let mac = "mac build ./run.sh --no-open\nmac app out.app\nmac bundle demo.test\nstep mac signed ./run.sh --no-open\n";
    let free = parse_config(mac).unwrap();
    assert_eq!(
        Target::of(Lane::MAC).allowed(&free).unwrap(),
        Where::Anywhere
    );

    let here = parse_config(&format!("{mac}here signed\n")).unwrap();
    assert_eq!(Target::of(Lane::MAC).allowed(&here).unwrap(), Where::Here);

    let other = parse_config(&format!("{mac}step mac other ./other.sh\nhere other\n")).unwrap();
    assert_eq!(
        Target::of(Lane::MAC).allowed(&other).unwrap(),
        Where::Anywhere
    );
    assert_eq!(
        Target::of(Lane::ANDROID).allowed(&free).unwrap(),
        Where::Here
    );
}

#[test]
fn only_a_stop_signal_gives_the_status_the_dashboard_reads_as_stopped() {
    let stopped = ended(
        Err(fail::Fail::Message("the build stopped".into())),
        Some(15),
    );
    assert!(matches!(stopped, Err(fail::Fail::Exit(143))));
    // A build command that crashed (139) or lost its host (255) is a failure.
    for code in [1, 139, 255] {
        let failed = ended(Err(fail::Fail::Exit(code)), None);
        assert!(matches!(failed, Err(fail::Fail::Exit(1))), "{code}");
    }
    assert!(ended(Ok(()), None).is_ok());
}

/// Runs the <lane> build of a config with a step of the build's command: the
/// command gets its host's cores in `BUILDS_CORES` and a FIFO it joined to
/// this Mac's token pool, the ledger holds the reservation while the command
/// runs, and the reservation ends with the run.
fn assert_the_build_runs_in_its_steps_reservation(lane: Lane) {
    let scratch = Scratch::new("build-app-cores");
    let places = scratch.places();
    // A test run inside a builds job inherits that job's FIFO, which the
    // build would then use in place of joining the scratch pool. nextest runs
    // each test in a process of its own, so clearing it affects no other test.
    // SAFETY: this test's process is single-threaded here, before it starts
    // the pool or any build.
    unsafe { std::env::remove_var(crate::token_pool_job::VARIABLE) };
    scratch.run_token_pool();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::write(places.app_checkouts_file("demo", lane), "app-1\n").unwrap();
    let ssh = scratch.ssh();
    let word = lane.word();
    let copied = if lane == Lane::MAC {
        "mac app out.app\nmac bundle demo.test\n"
    } else {
        ""
    };
    let config = parse_config(&format!(
        "{word} build ./build.sh\n{copied}step {word} the-app ./build.sh\n"
    ))
    .unwrap();
    let step = Target::of(lane).step(&config).unwrap();
    assert_eq!(step.name, "the-app");
    let top = scratch.dir.join("top");
    std::fs::create_dir_all(&top).unwrap();
    let ledger = crate::reservations::dir_of(&places);
    let seen = scratch.dir.join("seen");
    let script = top.join("build.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$BUILDS_CORES $BUILDS_TOKENS\" > {seen}\nls {ledger} | grep \"^reserved.$BUILDS_RESERVATION$\" >> {seen}\n",
            seen = seen.display(),
            ledger = ledger.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let need = crate::app_build::ask_of(step).things;
    let mut held = lock::take_first(
        &places,
        &ssh,
        "demo",
        lane,
        Where::Here,
        crate::testing::bare_growth(&places),
        need,
    )
    .unwrap();
    held.person = true;
    let mut site = Site::Local(
        top,
        scratch.dir.join("settings"),
        held.checkout_lock(),
        scratch.system(),
    );
    let ran = run_build(&held, &mut site, step).unwrap();
    assert!(matches!(ran, Within::Ran(lock::Ran::Finished)));
    let seen = std::fs::read_to_string(&seen).unwrap();
    let mut lines = seen.lines();
    let (cores, fifo) = lines
        .next()
        .and_then(|line| line.split_once(' '))
        .expect("the command wrote its cores and its FIFO");
    assert_eq!(cores, crate::procs::cores().to_string());
    assert!(
        std::path::Path::new(fifo).starts_with(crate::token_pool::jobs_dir(&places.token_pool)),
        "{fifo}"
    );
    assert!(
        lines
            .next()
            .is_some_and(|line| line.starts_with("reserved.")),
        "the ledger held the reservation while the command ran: {seen:?}"
    );
    assert!(
        crate::reservations::read(&places)
            .unwrap()
            .reserved
            .is_empty(),
        "the reservation ends with the run"
    );
    drop(site);
    held.release();
}

#[test]
fn the_mac_build_runs_in_a_reservation_that_gives_its_command_its_hosts_cores() {
    assert_the_build_runs_in_its_steps_reservation(Lane::MAC);
}

#[test]
fn the_android_build_runs_in_a_reservation_that_gives_its_command_its_hosts_cores() {
    assert_the_build_runs_in_its_steps_reservation(Lane::ANDROID);
}

/// A build of <lane> with no step of its command has nothing that says what
/// it uses: it is refused.
fn assert_a_build_that_no_step_names_is_refused(lane: Lane) {
    let config = parse_config(
        "mac build ./build.sh\nmac app out.app\nmac bundle demo.test\nandroid build ./a.sh\n",
    )
    .unwrap();
    let said = Target::of(lane).step(&config).unwrap_err().text();
    assert!(said.contains("has no `step"), "{said}");
}

#[test]
fn a_mac_build_that_no_step_names_is_refused() {
    assert_a_build_that_no_step_names_is_refused(Lane::MAC);
}

#[test]
fn an_android_build_that_no_step_names_is_refused() {
    assert_a_build_that_no_step_names_is_refused(Lane::ANDROID);
}
