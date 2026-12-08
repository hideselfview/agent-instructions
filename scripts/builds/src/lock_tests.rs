use super::*;
use crate::lane::Lane;
use crate::testing::Scratch;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

/// What the first step of these tests' builds asks its host for: 2 cores
/// and 2 GB of memory, with no thing of its host.
const STEP: crate::reservations::Need = crate::reservations::Need {
    cores: 2,
    takes_core_count: true,
    memory: 2 << 30,
    things: crate::reservations::Things {
        simulator: false,
        gradle: false,
        window: None,
    },
    takes_back: false,
};

const SETTLE: Duration = Duration::from_millis(200);

fn places(scratch: &Scratch) -> Places {
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), "app-1\n").unwrap();
    places
}

/// Takes the lock on a thread of its own, saying <name> once it holds it, and
/// frees it when told to.
fn take_on_thread(
    places: &Places,
    name: &'static str,
    said: std::sync::mpsc::Sender<&'static str>,
) -> std::sync::mpsc::Sender<()> {
    let (free, freed): (_, Receiver<()>) = channel();
    let places = places.clone();
    std::thread::spawn(move || {
        let held = take(&places, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
        said.send(name).unwrap();
        freed.recv().unwrap();
        held.release();
    });
    free
}

/// Waits until <ready> is true, asking again each time a file is made,
/// renamed or removed in the queue's folder. The watch starts before the first
/// question, so a change that comes between the question and the wait is not
/// lost (daemon/vnode.rs).
#[cfg(target_os = "macos")]
fn until_queue_folder_says(queue: &Queue, what: &str, ready: impl Fn() -> bool) {
    std::fs::create_dir_all(queue.dir_for_tests()).unwrap();
    let (told, heard) = channel();
    let _watch = crate::daemon::vnode::Watch::start(queue.dir_for_tests(), move || {
        let _ = told.send(());
    })
    .unwrap();
    let ends = Instant::now() + Duration::from_secs(30);
    while !ready() {
        let left = ends.saturating_duration_since(Instant::now());
        if let Err(error) = heard.recv_timeout(left) {
            panic!("{what}: {error}");
        }
    }
}

/// Waits until the queue holds <count> tickets.
fn until_tickets(queue: &Queue, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while queue.order().unwrap().len() < count {
        assert!(Instant::now() < deadline, "{count} tickets never appeared");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn waiters_take_the_lock_in_the_order_they_came() {
    let scratch = Scratch::new("lock-order");
    let places = places(&scratch);
    let queue = Queue::of(&places, "demo", Lane::MAC);
    let (said, heard) = channel();
    let free_first = take_on_thread(&places, "first", said.clone());
    assert_eq!(heard.recv().unwrap(), "first");
    let free_second = take_on_thread(&places, "second", said.clone());
    until_tickets(&queue, 2);
    let free_third = take_on_thread(&places, "third", said.clone());
    until_tickets(&queue, 3);
    let free_fourth = take_on_thread(&places, "fourth", said);
    until_tickets(&queue, 4);

    free_first.send(()).unwrap();
    assert_eq!(heard.recv().unwrap(), "second");
    assert!(
        heard.recv_timeout(SETTLE).is_err(),
        "only one holds the lock"
    );
    free_second.send(()).unwrap();
    assert_eq!(heard.recv().unwrap(), "third");
    free_third.send(()).unwrap();
    assert_eq!(heard.recv().unwrap(), "fourth");
    free_fourth.send(()).unwrap();
}

#[test]
fn a_build_in_a_group_finishes_or_fails_with_its_exit_status() {
    let scratch = Scratch::new("lock-ran");
    let places = places(&scratch);
    let held = take(&places, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
    assert_eq!(
        run_in_group(Command::new("true"), "true").unwrap(),
        Ran::Finished
    );
    assert!(matches!(
        run_in_group(Command::new("false"), "false"),
        Err(Fail::Exit(1))
    ));
    held.release();
}

/// A build that checks out the commit it builds makes room in its checkout's
/// build folders by the caps of that commit's `.build-dirs`, not those of the
/// commit the checkout held: an old build copy that fit the old cap goes once
/// the new commit's cap is tighter. The build holds the checkout's build
/// guard, so no deletion empties the checkout while it builds.
#[test]
fn a_build_makes_room_by_the_caps_of_the_commit_it_builds_and_holds_its_build_guard() {
    let scratch = Scratch::new("lock-guard");
    let places = places(&scratch);
    let lane = Lane::MAC;
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 100M\n");
    let top = scratch.dir.join("demo-worktrees/app-1");
    let top_arg = top.display().to_string();
    crate::testing::git(&main, &["worktree", "add", "-q", "--detach", &top_arg]);
    std::fs::write(main.join(".build-dirs"), "target 1M\n").unwrap();
    std::fs::write(main.join(".app-build"), "").unwrap();
    crate::testing::git(&main, &["add", ".app-build"]);
    crate::testing::git(&main, &["commit", "-q", "-am", "Tighter cap"]);
    let tighter = crate::testing::git_out(&main, &["rev-parse", "HEAD"]);
    let origin = scratch.dir.join("origin.git").display().to_string();
    crate::testing::git(&scratch.dir, &["init", "-q", "--bare", &origin]);
    crate::testing::git(&main, &["remote", "add", "origin", &origin]);
    crate::testing::git(&main, &["push", "-q", "origin", "main"]);
    let root = places.root.join("demo").join("app-1");
    std::fs::create_dir_all(&root).unwrap();
    crate::checkout::Root::mark(&root, &top).unwrap();
    let old = root.join("target/debug/build/dep/aaaaaaaaaaaaaaaa");
    crate::testing::fill(&old.join("out/lib.a"), 2048);
    crate::testing::fill(&old.join("fingerprint/lib-dep"), 1);
    std::fs::write(places.app_checkouts_file("demo", lane), "app-1\n").unwrap();
    let held = take(&places, &crate::testing::no_ssh(), "demo", lane).unwrap();
    assert_eq!(held.checkout, "app-1");
    held.make_room().unwrap();
    assert!(
        old.exists(),
        "the copy fits the cap of the commit checked out"
    );
    let mut site = crate::app_site::Site::Local(
        top.clone(),
        scratch.dir.join("settings"),
        held.checkout_lock(),
        scratch.system(),
    );
    site.check_out(&places, "demo", tighter.trim(), &held)
        .unwrap();
    drop(site);
    assert!(
        !old.exists(),
        "the copy passed the cap of the commit the build builds"
    );
    assert!(root.join("target").is_dir());
    assert!(matches!(
        crate::units::lock_guard_creating(&root.join("target")).unwrap(),
        crate::units::Guard::Busy
    ));
    held.release();
    assert!(matches!(
        crate::units::lock_guard_creating(&root.join("target")).unwrap(),
        crate::units::Guard::Held(_)
    ));
}

/// A build that took a checkout with no build root makes room once a step
/// of it made the root, and holds the checkout's build guard from then on.
#[test]
fn a_build_makes_room_in_a_build_root_one_of_its_steps_made() {
    let scratch = Scratch::new("lock-guard-late");
    let places = places(&scratch);
    let lane = Lane::MAC;
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1M\n");
    let top = scratch.dir.join("demo-worktrees/app-1");
    let top_arg = top.display().to_string();
    crate::testing::git(&main, &["worktree", "add", "-q", "--detach", &top_arg]);
    std::fs::write(places.app_checkouts_file("demo", lane), "app-1\n").unwrap();
    let held = take(&places, &crate::testing::no_ssh(), "demo", lane).unwrap();
    held.make_room().unwrap();
    let root = places.root.join("demo").join("app-1");
    std::fs::create_dir_all(&root).unwrap();
    crate::checkout::Root::mark(&root, &top).unwrap();
    let old = root.join("target/debug/build/dep/aaaaaaaaaaaaaaaa");
    crate::testing::fill(&old.join("out/lib.a"), 2048);
    crate::testing::fill(&old.join("fingerprint/lib-dep"), 1);
    held.make_room().unwrap();
    assert!(!old.exists(), "the copy passed the cap");
    assert!(matches!(
        crate::units::lock_guard_creating(&root.join("target")).unwrap(),
        crate::units::Guard::Busy
    ));
    held.release();
}

#[test]
fn an_android_step_can_leave_a_daemon_without_holding_the_checkout() {
    use std::io::Read;
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;

    let scratch = Scratch::new("lock-daemon");
    let places = places(&scratch);
    let lane = Lane::ANDROID;
    std::fs::write(places.app_checkouts_file("demo", lane), "app-1\n").unwrap();
    let held = take(&places, &crate::testing::no_ssh(), "demo", lane).unwrap();
    let lock = places.app_lock_file("demo", lane, &held.checkout);
    let ticket = held.queue.ticket_path(&held.ticket.as_ref().unwrap().name);

    // The step exits after forking. The daemon starts a new session and stays
    // alive until the test closes its socket, including if an assertion fails.
    let (mut test, daemon) = UnixStream::pair().unwrap();
    test.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut step = Command::new("python3");
    step.args([
        "-c",
        r#"
import os

if os.fork() == 0:
    os.setsid()
    os.write(0, b"R")
    os.read(0, 1)
"#,
    ])
    .stdin(Stdio::from(OwnedFd::from(daemon)))
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    held.runs("android-step").unwrap();
    assert_eq!(
        held.checkout_lock()
            .run(step, |step| run_in_group_within(
                step,
                "android-step",
                Some(Duration::from_secs(10))
            ))
            .unwrap(),
        Within::Ran(Ran::Finished)
    );
    let mut ready = [0];
    test.read_exact(&mut ready).unwrap();
    assert_eq!(ready, *b"R");
    assert!(crate::flock::is_held(&lock).unwrap());
    held.release();

    assert!(
        !crate::flock::is_held(&lock).unwrap(),
        "the daemon kept the checkout lock"
    );
    assert!(
        !crate::flock::is_held(&ticket).unwrap(),
        "the daemon kept the queue ticket locked"
    );
}

/// Records <count> app checkouts in the mac lane.
fn set_of(places: &Places, count: usize) {
    let text: String = (1..=count).map(|n| format!("app-{n}\n")).collect();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), text).unwrap();
}

#[test]
fn builds_take_different_checkouts_at_once_and_wait_when_every_lock_is_held() {
    let scratch = Scratch::new("lock-set");
    let places = places(&scratch);
    set_of(&places, 2);
    let first = take(&places, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
    let second = take(&places, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
    let mut held = [first.checkout.clone(), second.checkout.clone()];
    held.sort();
    assert_eq!(
        held,
        ["app-1", "app-2"],
        "each build has a checkout of its own"
    );

    let (said, heard) = channel();
    let free_third = take_on_thread(&places, "third", said);
    assert!(heard.recv_timeout(SETTLE).is_err(), "no lock is free");
    // The second to join leaves: the third has its checkout.
    let freed = second.checkout.clone();
    second.release();
    assert_eq!(heard.recv().unwrap(), "third");
    assert!(places.app_lock_file("demo", Lane::MAC, &freed).is_file());
    free_third.send(()).unwrap();
    first.release();
}

#[test]
fn a_capturing_run_keeps_what_the_command_printed_on_both_streams() {
    let mut start = Command::new("sh");
    start.args(["-c", "echo out; echo err >&2; exit 4"]);
    let kept = Captured::default();
    assert!(matches!(
        run_in_group_keeping(
            start,
            "sh",
            None,
            Keep {
                all: Some(&kept),
                line_with: None,
                each_line: None,
                suspended: None,
                overrun: None,
            }
        ),
        Err(Fail::Exit(4))
    ));
    let text = String::from_utf8(kept.lock().unwrap().clone()).unwrap();
    assert!(text.contains("out\n") && text.contains("err\n"), "{text:?}");
}

/// A watch keeps the first whole line that holds its text, from either
/// stream, and a last line with no newline counts.
#[test]
fn a_watching_run_keeps_the_first_line_that_holds_the_text() {
    let run = |script: &str| {
        let mut start = Command::new("sh");
        start.args(["-c", script]);
        let found = Found::default();
        let _ = run_in_group_keeping(
            start,
            "sh",
            None,
            Keep {
                all: None,
                line_with: Some((&["plugin failed"], &found)),
                each_line: None,
                suspended: None,
                overrun: None,
            },
        );
        found.lock().unwrap().clone()
    };
    assert_eq!(
        run(
            "echo one; echo 'A required plugin failed to load' >&2; echo 'plugin failed again' >&2; exit 1"
        ),
        Some("A required plugin failed to load".to_string())
    );
    assert_eq!(
        run("printf 'the plugin failed'"),
        Some("the plugin failed".to_string())
    );
    assert_eq!(run("echo fine"), None);
}

/// A run gives each line of both streams to its reader, a last line with no
/// newline included.
#[test]
fn a_reading_run_gives_each_line_to_its_reader() {
    let mut start = Command::new("sh");
    start.args(["-c", "echo one; echo two >&2; printf three"]);
    let read: Arc<Mutex<Vec<String>>> = Arc::default();
    let each: EachLine = {
        let read = read.clone();
        Arc::new(move |line: &str| read.lock().unwrap().push(line.to_string()))
    };
    run_in_group_keeping(
        start,
        "sh",
        None,
        Keep {
            all: None,
            line_with: None,
            each_line: Some(&each),
            suspended: None,
            overrun: None,
        },
    )
    .unwrap();
    let mut read = read.lock().unwrap().clone();
    read.sort();
    assert_eq!(read, ["one", "three", "two"]);
}

/// A watch joins a line that arrives in two reads before it looks for the
/// text in it.
#[test]
fn a_watch_joins_a_line_split_across_two_reads() {
    let found = Found::default();
    let mut watch = StreamLines {
        watch: Some((&["plugin failed"], found.clone())),
        each: None,
        line: Vec::new(),
    };
    watch.feed(b"one\nA required plu");
    assert_eq!(*found.lock().unwrap(), None);
    watch.feed(b"gin failed to load\nmore\n");
    assert_eq!(
        *found.lock().unwrap(),
        Some("A required plugin failed to load".to_string())
    );
}

/// A program in place of ssh that answers a host probe with <load> on one
/// core and runs nothing else.
fn ssh_with_load(dir: &std::path::Path, load: &str) -> Ssh {
    let ssh = crate::testing::ssh_program(dir, &crate::testing::probe_answer(load));
    crate::testing::stand_in_top(dir);
    ssh
}

fn places_with_host(scratch: &Scratch, entries: &str) -> Places {
    let places = places(scratch);
    // This Mac's free disk is read from its home.
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::ANDROID), entries).unwrap();
    let ssh = ssh_with_load(&scratch.dir.join("add"), "0.00");
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    places
}

#[test]
fn a_build_that_runs_here_never_takes_a_checkout_on_a_host() {
    let scratch = Scratch::new("lock-here");
    let places = places_with_host(&scratch, "m1:app-1\n");
    let ssh = ssh_with_load(&scratch.dir.join("ssh"), "0.00");
    let Err(error) = take_in(
        RepoLane {
            places: &places,
            ssh: &ssh,
            repo: "demo",
            lane: Lane::ANDROID,
        },
        Takes {
            allowed: Where::Here,
            rule: crate::testing::live_rule(&places),
            windows: Default::default(),
            first: false,
            need: STEP,
        },
        None,
        (None, 0),
    ) else {
        panic!("only a host's checkout is recorded");
    };
    assert!(error.text().contains("on this Mac"));
    let held = take_where(&places, &ssh, "demo", Lane::ANDROID, Where::Anywhere, 0).unwrap();
    assert_eq!(held.checkout, "m1:app-1");
    held.release();
}

#[test]
fn the_checkout_on_the_host_with_more_unreserved_cores_goes_first() {
    let scratch = Scratch::new("lock-cores");
    let places = places_with_host(&scratch, "app-2\nm1:app-1\n");
    // The host has 1 core and this Mac has more.
    let ssh = ssh_with_load(&scratch.dir.join("ssh"), "0.00");
    let entries = || vec!["app-2".to_string(), "m1:app-1".to_string()];
    let ordered = |ssh: &Ssh| {
        let mut rooms = Rooms {
            places: &places,
            ssh,
            rule: crate::testing::live_rule(&places),
            asked: HashMap::new(),
            fresh_for: None,
        };
        let (ordered, skipped, _) = by_room(&mut rooms, entries(), STEP);
        (ordered, skipped)
    };
    let (first, skipped) = ordered(&ssh);
    assert_eq!(first, vec!["app-2", "m1:app-1"]);
    assert!(skipped.is_empty());
    // Every core of this Mac is reserved, so the host's one core is more.
    let _full = crate::reservations::Reservation::in_ledger_for_test(
        &places,
        "local",
        crate::host::Host::local().cores,
    );
    let (second, _) = ordered(&ssh);
    assert_eq!(second, vec!["m1:app-1", "app-2"]);
}

#[test]
fn a_host_that_does_not_answer_is_skipped_and_named_when_it_was_the_only_one() {
    let scratch = Scratch::new("lock-unreachable");
    let places = places_with_host(&scratch, "m1:app-1\n");
    let dir = scratch.dir.join("down");
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("ssh");
    crate::testing::executable(
        &program,
        "#!/bin/sh\necho 'ssh: connect to host m1 port 22: Connection refused' >&2\nexit 255\n",
    );
    let down = crate::testing::ssh_at(&program);
    let Err(error) = take_where(&places, &down, "demo", Lane::ANDROID, Where::Anywhere, 0) else {
        panic!("the only checkout is on a host that is down");
    };
    let text = error.text();
    assert!(
        text.contains("m1:app-1") && text.contains("Connection refused"),
        "{text}"
    );
}

#[test]
fn a_holder_records_how_long_it_waited_and_the_step_it_runs() {
    let scratch = Scratch::new("lock-record");
    let places = places(&scratch);
    let record = places.app_lock_run_file("demo", Lane::MAC, "app-1");
    let first = take(&places, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
    let (said, heard) = channel();
    let (free, freed): (_, Receiver<()>) = channel();
    let waiter = places.clone();
    std::thread::spawn(move || {
        let held = take(&waiter, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
        said.send(()).unwrap();
        freed.recv().unwrap();
        held.runs("macos-tests").unwrap();
        said.send(()).unwrap();
        freed.recv().unwrap();
        held.release();
    });
    until_tickets(&Queue::of(&places, "demo", Lane::MAC), 2);
    std::thread::sleep(SETTLE);
    first.release();
    heard.recv().unwrap();
    let taken = HolderRun::read(&record).unwrap().unwrap();
    assert_eq!(taken.pid, std::process::id() as i32);
    assert!(
        taken.waited_ms >= SETTLE.as_millis() as u64,
        "the second holder waited for the first build: {taken:?}"
    );
    assert_eq!(taken.step, None, "no step runs yet");
    free.send(()).unwrap();
    heard.recv().unwrap();
    let running = HolderRun::read(&record).unwrap().unwrap();
    assert_eq!(
        (running.joined_at, running.waited_ms),
        (taken.joined_at, taken.waited_ms),
        "a step changes neither when it joined nor how long it waited"
    );
    assert_eq!(running.step.unwrap().name, "macos-tests");
    free.send(()).unwrap();
}

/// An ssh that answers every command with a host's probe and display
/// reading (host_display.rs `SCRIPT`): an unlocked screen, Terminal in front,
/// and the lid lines <lids> gives the host's target, `lid=open` for a target
/// it does not name.
fn ssh_with_lids(dir: &std::path::Path, lids: &[(&str, &str)]) -> Ssh {
    ssh_with_display(dir, lids, &[])
}

/// `ssh_with_lids`, and the hosts <asking> name, whose Automation Mode asks
/// for a password.
fn ssh_with_display(dir: &std::path::Path, lids: &[(&str, &str)], asking: &[&str]) -> Ssh {
    let arms: String = lids
        .iter()
        .map(|(target, lid)| format!("  *' {target} '*) lid='{lid}';;\n"))
        .collect();
    let asks: String = asking
        .iter()
        .map(|target| {
            format!("  *' {target} '*) automation='This device REQUIRES user authentication.';;\n")
        })
        .collect();
    let probe = crate::testing::probe_answer("0.00");
    crate::testing::ssh_program(
        dir,
        &format!(
            "lid='lid=open\\n'\nautomation='This device DOES NOT REQUIRE user authentication to enable Automation Mode.'\ncase \" $* \" in\n{arms}{asks}esac\n{probe}\nprintf \"$lid\"\nprintf '%s\\n' 'screen_locked=\"IOConsoleLocked\" = No' 'front_app=\"LSDisplayName\"=\"Terminal\" \"pid\"=1'\nprintf 'login_dialogs=\\n'\nprintf 'ui_automation=%s\\n' \"$automation\"\nprintf 'alerts=\\n'\n"
        ),
    )
}

/// A build that draws window scenes takes a host that can draw them over one
/// whose lid is closed with no display, and takes that one when no host left
/// can draw: its window steps then wait until the host can (host_display.rs
/// `WaitReason`).
#[test]
fn a_build_that_draws_takes_a_host_whose_lid_is_closed_only_when_no_other_can_draw() {
    let scratch = Scratch::new("lock-lid");
    let places = places_with_host(&scratch, "m1:app-1\n");
    let closed = ssh_with_lids(
        &scratch.dir.join("closed"),
        &[("user@m1", "lid=closed\\nscreens=0\\n")],
    );
    let held = take_windows_owning(
        &places,
        &closed,
        "demo",
        Lane::ANDROID,
        Where::Anywhere,
        crate::testing::bare_growth(&places),
        (
            None,
            STEP,
            crate::host_display::Windows {
                draws: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    assert_eq!(held.checkout, "m1:app-1", "no host left can draw");
    held.release();

    let ssh = ssh_with_load(&scratch.dir.join("add-m2"), "0.00");
    crate::host::add(&places, &ssh, "m2", "user@m2").unwrap();
    std::fs::write(
        places.app_checkouts_file("demo", Lane::ANDROID),
        "m1:app-1\nm2:app-2\n",
    )
    .unwrap();
    let held = take_windows_owning(
        &places,
        &closed,
        "demo",
        Lane::ANDROID,
        Where::Anywhere,
        crate::testing::bare_growth(&places),
        (
            None,
            STEP,
            crate::host_display::Windows {
                draws: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    assert_eq!(held.checkout, "m2:app-2", "m2 can draw");
    held.release();
}

#[test]
fn a_build_that_draws_takes_this_macs_checkout_without_asking_about_a_lid() {
    let scratch = Scratch::new("lock-lid-local");
    let places = places_with_host(&scratch, "app-2\n");
    let closed = ssh_with_lids(
        &scratch.dir.join("closed"),
        &[("user@m1", "lid=closed\\nscreens=0\\n")],
    );
    let held = take_windows_owning(
        &places,
        &closed,
        "demo",
        Lane::ANDROID,
        Where::Anywhere,
        crate::testing::bare_growth(&places),
        (
            None,
            STEP,
            crate::host_display::Windows {
                draws: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    assert_eq!(held.checkout, "app-2");
    held.release();
}

#[test]
fn a_build_that_draws_takes_a_host_with_its_lid_open_or_another_display() {
    let scratch = Scratch::new("lock-lid-open");
    let places = places_with_host(&scratch, "m1:app-1\n");
    for (name, screen) in [
        ("open", "lid=open\\n"),
        ("external", "lid=closed\\nscreens=1\\n"),
    ] {
        let ssh = ssh_with_lids(&scratch.dir.join(name), &[("user@m1", screen)]);
        let held = take_windows_owning(
            &places,
            &ssh,
            "demo",
            Lane::ANDROID,
            Where::Anywhere,
            crate::testing::bare_growth(&places),
            (
                None,
                STEP,
                crate::host_display::Windows {
                    draws: true,
                    ..Default::default()
                },
            ),
        )
        .unwrap();
        assert_eq!(held.checkout, "m1:app-1", "{name}");
        held.release();
    }
}

#[test]
fn a_command_that_passes_its_limit_leaves_no_git_lock_when_its_git_gets_time_to_remove_it() {
    let scratch = Scratch::new("lock-limit-git");
    let index_lock = scratch.dir.join("index.lock");
    // The step's leader ends on SIGTERM at once. Its child, which holds the
    // lock as git does, removes the lock on SIGTERM after a moment.
    let mut step = Command::new("sh");
    step.args([
        "-c",
        r#"touch "$1"
(trap 'sleep 1; rm -f "$1"; exit 1' TERM; while :; do sleep 0.1; done) &
wait"#,
        "step",
    ])
    .arg(&index_lock);
    let within = run_in_group_within(step, "step", Some(Duration::from_millis(500))).unwrap();
    assert_eq!(within, Within::TimedOut);
    assert!(
        !index_lock.exists(),
        "the lock stayed: git was killed before it removed it"
    );
}

#[test]
fn a_command_that_keeps_printing_runs_past_its_limit_and_one_gone_quiet_does_not() {
    let each: EachLine = Arc::new(|_| {});
    let keep = || Keep {
        all: None,
        line_with: None,
        each_line: Some(&each),
        suspended: None,
        overrun: None,
    };
    let mut printing = Command::new("sh");
    printing.args([
        "-c",
        "for i in 1 2 3 4 5 6 7 8; do echo $i; sleep 0.2; done",
    ]);
    let within = run_in_group_keeping(
        printing,
        "printing",
        Some(Duration::from_millis(600)),
        keep(),
    )
    .unwrap();
    assert_eq!(within, Within::Ran(Ran::Finished));

    let mut quiet = Command::new("sh");
    quiet.args(["-c", "echo started; sleep 30"]);
    let within =
        run_in_group_keeping(quiet, "quiet", Some(Duration::from_millis(600)), keep()).unwrap();
    assert_eq!(within, Within::TimedOut);
}

/// Waits for app-1's lock, which this test holds, on a thread of its own,
/// and sends how the wait ended.
fn wait_for_checkout_on_thread(places: &Places) -> Receiver<Result<std::fs::File>> {
    let (said, heard) = channel();
    let places = places.clone();
    std::thread::spawn(move || {
        said.send(take_checkout(&places, "demo", Lane::MAC, "app-1"))
            .unwrap();
    });
    heard
}

#[test]
fn a_wait_for_a_checkouts_lock_ends_with_the_lock_once_its_holder_lets_go() {
    let scratch = Scratch::new("lock-checkout-freed");
    let places = places(&scratch);
    let held = take_checkout(&places, "demo", Lane::MAC, "app-1").unwrap();
    let heard = wait_for_checkout_on_thread(&places);
    assert!(heard.recv_timeout(SETTLE).is_err(), "the lock is held");
    drop(held);
    let taken = heard.recv_timeout(Duration::from_secs(10)).unwrap();
    let file = places.app_lock_file("demo", Lane::MAC, "app-1");
    assert!(crate::flock::names(&taken.unwrap(), &file).unwrap());
}

#[test]
fn a_stop_signal_ends_a_wait_for_a_checkouts_lock() {
    let scratch = Scratch::new("lock-checkout-stopped");
    let places = places(&scratch);
    let _held = take_checkout(&places, "demo", Lane::MAC, "app-1").unwrap();
    end_on_stop_signals();
    let heard = wait_for_checkout_on_thread(&places);
    assert!(heard.recv_timeout(SETTLE).is_err(), "the lock is held");
    // kill() sends the signal to the process, as a supervisor's does.
    assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGTERM) }, 0);
    let ended = heard.recv_timeout(Duration::from_secs(10)).unwrap();
    let said = ended.unwrap_err().text();
    assert!(
        said.contains("stopped on SIGTERM while it waited for app-1's lock"),
        "{said}"
    );
}

/// Sends <signal>, ignored so that no handler runs for it, to this process
/// once a wait's kqueue counts it, and reads the wait's report of it.
fn report_with_no_handler(signal: libc::c_int) {
    unsafe { libc::signal(signal, libc::SIG_IGN) };
    let wake = crate::lock_wake::Wake::new(libc::SIGUSR2).unwrap();
    assert_eq!(unsafe { libc::kill(libc::getpid(), signal) }, 0);
    wake.wait().unwrap();
}

/// The kqueue of a wait reports a signal as soon as it is sent, which can be
/// before the signal's handler runs on the thread the system picked for it.
/// The wait that reads the report records the stop signal.
#[test]
fn a_wait_records_a_stop_signal_before_its_handler_runs() {
    assert_eq!(stop_signal(), None);
    report_with_no_handler(libc::SIGTERM);
    assert_eq!(stop_signal(), Some(libc::SIGTERM));
}

/// `a_wait_records_a_stop_signal_before_its_handler_runs` for a takeover's
/// SIGUSR2, sent to a build that holds its place in a queue.
#[test]
fn a_wait_records_a_takeover_before_its_handler_runs() {
    QUEUED.store(true, Ordering::SeqCst);
    assert!(!takeover_stopped());
    report_with_no_handler(libc::SIGUSR2);
    assert!(takeover_stopped());
}

mod owners {
    use super::*;
    use crate::app_owner::Owner;
    use crate::app_owner::tests::owner_in;

    fn pool(scratch: &Scratch, checkouts: &str) -> Places {
        let places = scratch.places();
        std::fs::create_dir_all(places.root.join("demo")).unwrap();
        std::fs::write(places.app_checkouts_file("demo", Lane::MAC), checkouts).unwrap();
        places
    }

    fn take_as(places: &Places, owner: Option<&Owner>) -> Held {
        take_where_owning(
            places,
            &crate::testing::no_ssh(),
            "demo",
            Lane::MAC,
            Where::Here,
            crate::testing::bare_growth(places),
            (owner, STEP),
        )
        .unwrap()
    }

    /// Takes the lock for <owner> on a thread of its own, sending the
    /// checkout it got, and frees the lock when told to.
    fn take_on_thread_as(
        places: &Places,
        owner: Option<Owner>,
    ) -> (Receiver<String>, std::sync::mpsc::Sender<()>) {
        let (got, heard) = channel();
        let (free, freed) = channel();
        let places = places.clone();
        std::thread::spawn(move || {
            let held = take_as(&places, owner.as_ref());
            got.send(held.checkout.clone()).unwrap();
            freed.recv().unwrap();
            held.release();
        });
        (heard, free)
    }

    /// Waits until <count> builds in the line have recorded what they wait
    /// for among the checkouts.
    #[cfg(target_os = "macos")]
    fn until_waits_recorded(queue: &Queue, count: usize) {
        until_queue_folder_says(queue, "no build recorded its wait", || {
            std::fs::read_dir(queue.dir_for_tests())
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .ends_with(".checkouts")
                })
                .count()
                >= count
        });
    }

    #[test]
    fn an_agents_builds_all_run_in_the_checkout_its_first_build_took() {
        let scratch = Scratch::new("lock-owner-same");
        let places = pool(&scratch, "app-1\napp-2\n");
        let agent = owner_in(&scratch, "agent");
        let other = take_as(&places, None);
        assert_eq!(other.checkout, "app-1");
        let first = take_as(&places, Some(&agent));
        assert_eq!(first.checkout, "app-2");
        first.release();
        other.release();
        // Both are free and app-1 comes first, yet the agent's build goes to
        // its own.
        assert_eq!(take_as(&places, Some(&agent)).checkout, "app-2");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn no_other_build_takes_a_checkout_while_the_agent_that_owns_it_builds_in_it() {
        let scratch = Scratch::new("lock-owner-reserved");
        let places = pool(&scratch, "app-1\n");
        let agent = owner_in(&scratch, "agent");
        let building = take_as(&places, Some(&agent));
        let (heard, free) = take_on_thread_as(&places, None);
        until_waits_recorded(&Queue::of(&places, "demo", Lane::MAC), 1);
        assert!(
            heard.try_recv().is_err(),
            "a build took the checkout its agent builds in"
        );
        // The agent's build ends, and the checkout is free for the build that
        // has no checkout of its own.
        building.release();
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(30)).unwrap(),
            "app-1"
        );
        free.send(()).unwrap();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn an_agents_second_build_waits_for_its_checkout_while_its_first_build_runs() {
        let scratch = Scratch::new("lock-owner-busy");
        let places = pool(&scratch, "app-1\napp-2\n");
        let agent = owner_in(&scratch, "agent");
        let first = take_as(&places, Some(&agent));
        assert_eq!(first.checkout, "app-1");
        let (heard, free) = take_on_thread_as(&places, Some(agent.clone()));
        let queue = Queue::of(&places, "demo", Lane::MAC);
        until_queue_folder_says(&queue, "the build never waited", || {
            !queue.owned_waits().unwrap().is_empty()
        });
        assert_eq!(
            queue.owned_waits().unwrap()[0].checkout,
            "app-1",
            "it waits for its own checkout"
        );
        assert!(
            heard.try_recv().is_err(),
            "the second build took another checkout, though app-2 was free"
        );
        first.release();
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(30)).unwrap(),
            "app-1"
        );
        free.send(()).unwrap();
    }

    #[test]
    fn a_build_that_took_the_agents_checkout_tells_its_next_build_and_gives_it_another() {
        let scratch = Scratch::new("lock-owner-lost");
        let places = pool(&scratch, "app-1\napp-2\n");
        let agent = owner_in(&scratch, "agent");
        take_as(&places, Some(&agent)).release();
        {
            let _guard = Queue::of(&places, "demo", Lane::MAC).guard().unwrap();
            crate::app_owner::take_from_owner(&places, "demo", Lane::MAC, "app-1", "disk was low")
                .unwrap();
        }
        let next = take_as(&places, Some(&agent));
        assert_eq!(next.checkout, "app-1");
        assert!(
            crate::app_owner::read(&places, "demo", Lane::MAC)
                .unwrap()
                .checkouts_of(&agent)
                == vec!["app-1"]
        );
        assert_eq!(
            crate::app_owner::take_notice(&places, "demo", Lane::MAC, &agent).unwrap(),
            None,
            "the build said it and removed it"
        );
    }

    #[test]
    fn an_owner_record_for_a_checkout_outside_the_set_fails_the_build_and_names_the_file() {
        let scratch = Scratch::new("lock-owner-outside");
        let places = pool(&scratch, "app-1\n");
        let agent = owner_in(&scratch, "agent");
        {
            let _guard = Queue::of(&places, "demo", Lane::MAC).guard().unwrap();
            crate::app_owner::give(&places, "demo", Lane::MAC, &agent, "app-9").unwrap();
        }
        let Err(error) = take_where_owning(
            &places,
            &crate::testing::no_ssh(),
            "demo",
            Lane::MAC,
            Where::Here,
            crate::testing::bare_growth(&places),
            (Some(&agent), STEP),
        ) else {
            panic!("the record names a checkout the lane does not have");
        };
        let said = error.text();
        assert!(
            said.contains("app-9") && said.contains("app-mac-owners"),
            "{said}"
        );
    }

    #[test]
    fn a_build_with_no_checkout_takes_a_free_one_an_agent_owns_and_that_agent_hears() {
        let scratch = Scratch::new("lock-owner-borrow");
        let places = pool(&scratch, "app-1\napp-2\n");
        let owner = owner_in(&scratch, "owner");
        let busy = owner_in(&scratch, "busy");
        let stranger = owner_in(&scratch, "stranger");
        // The owner has app-1 and is not building. Another agent has app-2
        // and is building in it.
        take_as(&places, Some(&owner)).release();
        let held = take_as(&places, Some(&busy));
        assert_eq!(held.checkout, "app-2");
        let (heard, free) = take_on_thread_as(&places, Some(stranger));
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(30)).unwrap(),
            "app-1",
            "the build waited beside a free checkout"
        );
        let said = crate::app_owner::take_notice(&places, "demo", Lane::MAC, &owner)
            .unwrap()
            .unwrap();
        assert!(
            said.contains("app-1") && said.contains("another build used"),
            "{said}"
        );
        // The owner keeps it.
        let owners = crate::app_owner::read(&places, "demo", Lane::MAC).unwrap();
        assert_eq!(owners.checkouts_of(&owner), vec!["app-1"]);
        free.send(()).unwrap();
        held.release();
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn an_owner_whose_checkout_is_lent_takes_a_free_one_of_the_pool_and_counts_as_waiting_until_then()
     {
        let scratch = Scratch::new("lock-owner-lent");
        let places = pool(&scratch, "app-1\napp-2\n");
        let owner = owner_in(&scratch, "owner");
        let busy = owner_in(&scratch, "busy");
        let stranger = owner_in(&scratch, "stranger");
        // The owner has app-1 and is not building. Another agent builds in
        // app-2, so a build of a third agent runs in app-1, lent.
        take_as(&places, Some(&owner)).release();
        let held = take_as(&places, Some(&busy));
        assert_eq!(held.checkout, "app-2");
        let (lent, free_lent) = take_on_thread_as(&places, Some(stranger));
        assert_eq!(lent.recv_timeout(Duration::from_secs(30)).unwrap(), "app-1");
        // The owner builds now: it takes a place in the line, which records
        // what it waits for among the checkouts, and no checkout.
        let (got, free_owner) = take_on_thread_as(&places, Some(owner));
        let queue = Queue::of(&places, "demo", Lane::MAC);
        until_waits_recorded(&queue, 1);
        assert!(got.try_recv().is_err());
        // The checkout the other agent owns frees, and is not building: the
        // owner takes it, not waiting for app-1.
        held.release();
        assert_eq!(got.recv_timeout(Duration::from_secs(30)).unwrap(), "app-2");
        free_owner.send(()).unwrap();
        free_lent.send(()).unwrap();
    }

    #[test]
    fn a_build_with_no_checkout_takes_an_unowned_free_one_before_one_an_agent_owns() {
        let scratch = Scratch::new("lock-owner-prefer");
        let places = pool(&scratch, "app-1\napp-2\n");
        let owner = owner_in(&scratch, "owner");
        let stranger = owner_in(&scratch, "stranger");
        take_as(&places, Some(&owner)).release();
        assert_eq!(take_as(&places, Some(&stranger)).checkout, "app-2");
        assert_eq!(
            crate::app_owner::take_notice(&places, "demo", Lane::MAC, &owner).unwrap(),
            None
        );
    }

    #[test]
    fn an_owned_checkout_is_not_a_place_for_the_queue_to_fill() {
        let scratch = Scratch::new("lock-owner-pool");
        let places = pool(&scratch, "app-1\napp-2\n");
        let agent = owner_in(&scratch, "agent");
        let held = take_as(&places, Some(&agent));
        let queue = Queue::of(&places, "demo", Lane::MAC);
        assert_eq!(queue.pool_size().unwrap(), 1);
        // The agent's build holds a ticket, which asks the pool for nothing.
        assert_eq!(queue.pool_tickets(&Where::Anywhere).unwrap(), 0);
        held.release();
    }
}

mod owner_fallbacks {
    use super::*;
    use crate::app_owner::tests::owner_in;

    #[test]
    fn a_build_that_may_run_only_here_leaves_the_checkout_on_a_host_to_the_pool_for_that_build() {
        let scratch = Scratch::new("lock-owner-here");
        let places = places_with_host(&scratch, "m1:app-1\n");
        let ssh = ssh_with_load(&scratch.dir.join("ssh"), "0.00");
        let agent = owner_in(&scratch, "agent");
        let owned = take_where_owning(
            &places,
            &ssh,
            "demo",
            Lane::ANDROID,
            Where::Anywhere,
            crate::testing::bare_growth(&places),
            (Some(&agent), STEP),
        )
        .unwrap();
        let owned_checkout = owned.checkout.clone();
        assert_eq!(owned_checkout, "m1:app-1");
        owned.release();
        std::fs::write(
            places.app_checkouts_file("demo", Lane::ANDROID),
            "m1:app-1\napp-2\n",
        )
        .unwrap();
        let here = take_where_owning(
            &places,
            &ssh,
            "demo",
            Lane::ANDROID,
            Where::Here,
            crate::testing::bare_growth(&places),
            (Some(&agent), STEP),
        )
        .unwrap();
        // A build that may run only on this Mac cannot use a checkout on a
        // host, so it runs in the pool's checkout here, which the agent then
        // owns as its checkout on this Mac, and the agent keeps the one it
        // owns on the host.
        assert_eq!(here.checkout, "app-2");
        let owners = crate::app_owner::read(&places, "demo", Lane::ANDROID).unwrap();
        assert_eq!(
            owners.checkouts_of(&agent),
            vec![owned_checkout.as_str(), "app-2"]
        );
    }

    /// An ssh whose hosts each say they have 4 cores, and, when <full> says
    /// so, that macOS and the person's apps use all their memory; this Mac's
    /// stand-in has its own memory (host_room.rs `STAND_IN`).
    fn ssh_with_memory(dir: &std::path::Path, full: bool) -> Ssh {
        let answer = crate::testing::probe_answer("0.00").replace("cores=1", "cores=4");
        let answer = if full {
            answer.replace("memory_reserve=0", "memory_reserve=16000000000")
        } else {
            answer
        };
        let ssh = crate::testing::ssh_program(dir, &answer);
        crate::testing::stand_in_top(dir);
        ssh
    }

    /// The agent's first build on the host m1, which leaves the agent owning
    /// m1:app-1, with the lane's set then naming <entries>.
    fn owning_on_m1(scratch: &Scratch, entries: &str) -> (Places, Owner) {
        let places = places_with_host(scratch, "m1:app-1\n");
        let ssh = ssh_with_memory(&scratch.dir.join("first"), false);
        let agent = owner_in(scratch, "agent");
        let first = take_where_owning(
            &places,
            &ssh,
            "demo",
            Lane::ANDROID,
            Where::Anywhere,
            crate::testing::bare_growth(&places),
            (Some(&agent), STEP),
        )
        .unwrap();
        assert_eq!(first.checkout, "m1:app-1");
        first.release();
        std::fs::write(places.app_checkouts_file("demo", Lane::ANDROID), entries).unwrap();
        (places, agent)
    }

    #[test]
    fn an_agents_build_runs_on_a_host_with_room_when_its_checkouts_host_has_none() {
        let scratch = Scratch::new("lock-owner-room");
        let (places, agent) = owning_on_m1(&scratch, "m1:app-1\napp-2\n");
        // m1 runs a step and has no memory left to book, so it admits no
        // other step; this Mac runs none.
        let ssh = ssh_with_memory(&scratch.dir.join("full"), true);
        let _busy = crate::reservations::Reservation::in_ledger_for_test(&places, "m1", 1);
        let moved = take_where_owning(
            &places,
            &ssh,
            "demo",
            Lane::ANDROID,
            Where::Anywhere,
            crate::testing::bare_growth(&places),
            (Some(&agent), STEP),
        )
        .unwrap();
        assert_eq!(moved.checkout, "app-2");
        moved.release();
        // The agent keeps its checkout with its build output on each host.
        let owners = crate::app_owner::read(&places, "demo", Lane::ANDROID).unwrap();
        assert_eq!(owners.checkouts_of(&agent), vec!["m1:app-1", "app-2"]);
    }

    #[test]
    fn an_agents_build_whose_checkout_with_room_is_lent_runs_in_its_checkout_on_the_other_host() {
        let scratch = Scratch::new("lock-owner-lent-other");
        let (places, agent) = owning_on_m1(&scratch, "m1:app-1\napp-2\n");
        {
            let _guard = Queue::of(&places, "demo", Lane::ANDROID).guard().unwrap();
            crate::app_owner::give(&places, "demo", Lane::ANDROID, &agent, "app-2").unwrap();
        }
        let ssh = ssh_with_memory(&scratch.dir.join("full"), true);
        let _busy = crate::reservations::Reservation::in_ledger_for_test(&places, "m1", 1);
        // A build of no agent finds no checkout of the pool, so it runs in
        // the agent's app-2, lent.
        let lent = take_where(&places, &ssh, "demo", Lane::ANDROID, Where::Here, 0).unwrap();
        assert_eq!(lent.checkout, "app-2");
        let (taken, got) = channel();
        let thread_places = places.clone();
        std::thread::spawn(move || {
            let held = take_where_owning(
                &thread_places,
                &ssh,
                "demo",
                Lane::ANDROID,
                Where::Anywhere,
                crate::testing::bare_growth(&places),
                (Some(&agent), STEP),
            )
            .unwrap();
            taken.send(held.checkout.clone()).unwrap();
            held.release();
        });
        assert_eq!(
            got.recv_timeout(Duration::from_secs(30)).unwrap(),
            "m1:app-1"
        );
        lent.release();
    }

    /// The cores of this Mac as a build's look for room reads them.
    fn local_cores(places: &Places, ssh: &Ssh) -> u32 {
        crate::host::probe(places, ssh, &crate::host::Host::local())
            .unwrap()
            .cores
    }

    /// Both Macs take builds at once: an agent's build goes to the host with
    /// the most room for its step, here this Mac, even while its own
    /// checkout's host still has room for the step.
    #[test]
    fn an_agents_build_runs_on_the_host_with_the_most_room_while_its_own_has_some() {
        let scratch = Scratch::new("lock-owner-roomier");
        let (places, agent) = owning_on_m1(&scratch, "m1:app-1\napp-2\n");
        let ssh = ssh_with_memory(&scratch.dir.join("roomy"), false);
        // m1 has 2 of its 4 cores free, as many as the step books.
        let _busy = crate::reservations::Reservation::in_ledger_for_test(&places, "m1", 2);
        assert!(local_cores(&places, &ssh) > 2, "this Mac has more room");
        let moved = take_where_owning(
            &places,
            &ssh,
            "demo",
            Lane::ANDROID,
            Where::Anywhere,
            crate::testing::bare_growth(&places),
            (Some(&agent), STEP),
        )
        .unwrap();
        assert_eq!(moved.checkout, "app-2");
        moved.release();
        let owners = crate::app_owner::read(&places, "demo", Lane::ANDROID).unwrap();
        assert_eq!(owners.checkouts_of(&agent), vec!["m1:app-1", "app-2"]);
    }

    /// When this Mac and a host have the same room, a build goes to the
    /// host, since this Mac is the person's own.
    #[test]
    fn a_build_goes_to_the_host_when_this_mac_has_the_same_room() {
        let scratch = Scratch::new("lock-room-tie");
        let places = places_with_host(&scratch, "app-1\nm1:app-1\n");
        let ssh = ssh_with_memory(&scratch.dir.join("tie"), false);
        let here = local_cores(&places, &ssh);
        let _held_here = (here > 4).then(|| {
            crate::reservations::Reservation::in_ledger_for_test(&places, "local", here - 4)
        });
        let taken = take_where(&places, &ssh, "demo", Lane::ANDROID, Where::Anywhere, 0).unwrap();
        assert_eq!(taken.checkout, "m1:app-1");
        taken.release();
    }

    #[test]
    fn an_agents_build_stays_in_its_checkout_when_the_host_with_room_has_no_free_checkout() {
        let scratch = Scratch::new("lock-owner-no-free");
        let (places, agent) = owning_on_m1(&scratch, "m1:app-1\napp-2\n");
        let ssh = ssh_with_memory(&scratch.dir.join("full"), true);
        let _busy = crate::reservations::Reservation::in_ledger_for_test(&places, "m1", 1);
        // Another build holds this Mac's checkout.
        let other = take_where(&places, &ssh, "demo", Lane::ANDROID, Where::Here, 0).unwrap();
        assert_eq!(other.checkout, "app-2");
        let stayed = take_where_owning(
            &places,
            &ssh,
            "demo",
            Lane::ANDROID,
            Where::Anywhere,
            crate::testing::bare_growth(&places),
            (Some(&agent), STEP),
        )
        .unwrap();
        assert_eq!(stayed.checkout, "m1:app-1");
        stayed.release();
        other.release();
        let owners = crate::app_owner::read(&places, "demo", Lane::ANDROID).unwrap();
        assert_eq!(owners.checkouts_of(&agent), vec!["m1:app-1"]);
    }
}

#[test]
fn a_place_names_the_host_a_build_chose_and_this_mac_is_here() {
    let on = Where::on_host("m1");
    assert_eq!(on, Where::On("m1".to_string()));
    assert_eq!(on.word(), "on-m1");
    assert_eq!(Where::parse("on-m1"), Some(on.clone()));
    assert_eq!(Where::parse("on-local"), Some(Where::Here));
    assert_eq!(Where::parse("elsewhere"), None);
    assert!(on.allows("m1:builds-mac-1"));
    assert!(!on.allows("m2:builds-mac-1"));
    assert!(!on.allows("app-1"));
    assert_eq!(Where::on_host(crate::host::LOCAL), Where::Here);
}

/// A command whose job stands still makes no progress and is not stuck: its
/// quiet time stops while the job stands still. The job stands still once the
/// command has started, since a job that stands still starts no command.
#[test]
fn a_command_whose_job_stands_still_does_not_pass_its_limit() {
    let suspended = Arc::new(crate::reservations::Suspended::default());
    let mut start = Command::new("sh");
    start.args(["-c", "echo started; sleep 0.6"]);
    let stands_still = suspended.clone();
    let each: EachLine = Arc::new(move |line: &str| {
        if line == "started" {
            stands_still.stop();
        }
    });
    let within = run_in_group_keeping(
        start,
        "sh",
        Some(Duration::from_millis(200)),
        Keep {
            each_line: Some(&each),
            suspended: Some(suspended),
            ..Keep::default()
        },
    )
    .unwrap();
    assert!(matches!(within, Within::Ran(Ran::Finished)));
}

/// The stop script kills the daemons that carry a job's reservation id, not
/// the person's, and fails when `ps` fails.
#[test]
fn the_stop_script_kills_the_daemons_of_builds_and_fails_when_ps_fails() {
    let scratch = Scratch::new("simulator-lock-script");
    let run = |listing: &str, code: i32| {
        std::fs::create_dir_all(scratch.dir.join("bin")).unwrap();
        scratch.script("bin/ps", &format!("echo '{listing}'\nexit {code}"));
        std::process::Command::new("sh")
            .args(["-c", &stop_daemons_script()])
            .env(
                "PATH",
                format!("{}:/bin:/usr/bin", scratch.dir.join("bin").display()),
            )
            .status()
            .unwrap()
            .success()
    };
    let sleeper = || {
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap()
    };
    let (mut ours, mut theirs) = (sleeper(), sleeper());
    let listing = format!(
        "{} java GradleDaemon BUILDS_RESERVATION=7.1\n{} java GradleDaemon HOME=/x",
        ours.id(),
        theirs.id()
    );
    assert!(run(&listing, 0));
    assert!(ours.wait().unwrap().code().is_none());
    assert!(theirs.try_wait().unwrap().is_none());
    theirs.kill().unwrap();
    assert!(!run("", 1));
}

/// A step whose work has measured runs books the cores they kept busy, and
/// its tools keep its line's number; the person's `--cores` still decides
/// the booking of a step of the person's run outside the simulator.
#[test]
fn a_step_with_measured_runs_books_what_they_kept_busy() {
    let scratch = Scratch::new("lock-step-measured");
    let places = scratch.places();
    let path = places.lists.join("demo").join(crate::db::DATABASE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(crate::db::open(&path, crate::db::Make::Allowed).unwrap());
    // A run of 1 second whose processes used 7 seconds of CPU.
    let usage = crate::app_build_step_usage::StepUsage {
        cpu: None,
        host: "m1".to_string(),
        cpu_ms: 7_000,
        peak_bytes: 1,
        device: None,
        gradle: None,
    };
    let run = crate::app_timing::RunRecord {
        purpose: crate::app_build_purpose::Purpose::Check,
        started_at: 1_000_000,
        repo: "demo".to_string(),
        lane: Lane::MAC,
        checkout: "side-1".to_string(),
        built_ref: "branch".to_string(),
        requested_commit: None,
        built_commit: None,
        who: None,
        wait_ms: 0,
        outcome: crate::run_end::RunEnd::Passed,
        load: None,
        steps: vec![crate::app_timing::StepRecord {
            granted: None,
            name: "test".to_string(),
            kind: crate::app_timing::StepKind::Step,
            work: "step test".to_string(),
            started_at: 1_000_000,
            wall_ms: 1_000,
            at_merge_base: None,
            result: crate::app_timing::StepResult::Passed,
            shots: None,
            usage: Some(usage),
            swift: Vec::new(),
        }],
        base: None,
    };
    crate::app_timing::record(&path, &run).unwrap();
    let booking = crate::reservations::Booking::flagged(4).unwrap();
    let ask = |job| StepAsk {
        step: "test",
        work: "step test",
        job,
        booking: &booking,
        things: crate::reservations::Things::default(),
    };
    use crate::reservations::Job;
    let asked = ask(Job::Xcodebuild)
        .need((&places, &crate::testing::live_rule(&places)), "demo", None)
        .unwrap();
    assert_eq!(
        (asked.booking.cores, asked.need.cores, asked.busy_at_most),
        (7, 7, Some(7))
    );
    assert_eq!(asked.booking.from, "1 measured run of step test");
    let person = Some(crate::reservations::Person {
        cores: std::num::NonZeroU32::new(8),
    });
    let theirs = ask(Job::Xcodebuild)
        .need(
            (&places, &crate::testing::live_rule(&places)),
            "demo",
            person,
        )
        .unwrap();
    assert_eq!((theirs.booking.cores, theirs.busy_at_most), (8, None));
    let in_simulator = ask(Job::Simulator)
        .need(
            (&places, &crate::testing::live_rule(&places)),
            "demo",
            person,
        )
        .unwrap();
    assert_eq!(
        (in_simulator.booking.cores, in_simulator.need.cores),
        (7, 1)
    );
}

/// A step of the person's run books the run's `--cores`, but one in the
/// simulator, which books for its device and asks for 1 core; any other
/// run's step asks for its own booking.
#[test]
fn a_step_of_the_persons_run_asks_for_the_runs_cores() {
    let scratch = Scratch::new("lock-step-ask");
    let places = scratch.places();
    let booking = crate::reservations::Booking::flagged(4).unwrap();
    let ask = |job| StepAsk {
        step: "test",
        work: "step test",
        job,
        booking: &booking,
        things: crate::reservations::Things::default(),
    };
    let person = Some(crate::reservations::Person {
        cores: std::num::NonZeroU32::new(8),
    });
    let cores = |job, person| {
        let asked = ask(job)
            .need(
                (&places, &crate::testing::live_rule(&places)),
                "demo",
                person,
            )
            .unwrap();
        (asked.booking.cores, asked.need.cores)
    };
    use crate::reservations::Job;
    assert_eq!(cores(Job::Xcodebuild, None), (4, 4));
    assert_eq!(cores(Job::Xcodebuild, person), (8, 8));
    assert_eq!(cores(Job::Simulator, person), (4, 1));
}

/// A build that drives the UI takes a host whose Automation Mode needs no
/// password over one whose does, and takes that one when no other host can
/// (host_display.rs `WaitReason::AutomationNeedsPassword`).
#[test]
fn a_build_that_drives_the_ui_takes_a_host_whose_automation_mode_asks_for_no_password() {
    let scratch = Scratch::new("lock-automation");
    let places = places_with_host(&scratch, "m1:app-1\n");
    let asking = ssh_with_display(&scratch.dir.join("asking"), &[], &["user@m1"]);
    let drives_ui = crate::host_display::Windows {
        drives_ui: true,
        ..Default::default()
    };
    let take = |ssh: &Ssh| {
        take_windows_owning(
            &places,
            ssh,
            "demo",
            Lane::ANDROID,
            Where::Anywhere,
            crate::testing::bare_growth(&places),
            (None, STEP, drives_ui),
        )
        .unwrap()
    };
    let held = take(&asking);
    assert_eq!(held.checkout, "m1:app-1", "no host left can run it");
    held.release();

    let ssh = ssh_with_load(&scratch.dir.join("add-m2"), "0.00");
    crate::host::add(&places, &ssh, "m2", "user@m2").unwrap();
    std::fs::write(
        places.app_checkouts_file("demo", Lane::ANDROID),
        "m1:app-1\nm2:app-2\n",
    )
    .unwrap();
    let held = take(&asking);
    assert_eq!(held.checkout, "m2:app-2", "m2 needs no password");
    held.release();
}

/// A command that keeps printing is stopped once the run's overrun watch names
/// an overrun, after the sample, and the watch says why.
#[test]
fn an_overrun_stops_a_command_that_keeps_printing_after_its_sample() {
    let mut start = Command::new("sh");
    start.args(["-c", "while true; do echo busy; sleep 0.1; done"]);
    let watch = OverrunWatch::new(Some(Arc::new(|| Some("a test ran long".to_string()))));
    let keep = Keep {
        overrun: Some(Arc::new(Overrun::new(&watch, || "sampled".to_string()))),
        ..Keep::default()
    };
    let within = run_in_group_keeping(start, "sh", Some(Duration::from_secs(60)), keep).unwrap();
    assert!(matches!(within, Within::TimedOut));
    assert_eq!(
        watch.stopped(),
        Some(Stopped::Overrun("a test ran long; sampled".to_string()))
    );
}

/// A command that goes quiet for its limit is sampled before it is stopped,
/// and the watch keeps the sample's words.
#[test]
fn a_quiet_command_is_sampled_before_it_is_stopped() {
    let mut start = Command::new("sh");
    start.args(["-c", "sleep 30"]);
    let watch = OverrunWatch::new(None);
    let keep = Keep {
        overrun: Some(Arc::new(Overrun::new(&watch, || "sampled".to_string()))),
        ..Keep::default()
    };
    let within = run_in_group_keeping(start, "sh", Some(Duration::from_millis(300)), keep).unwrap();
    assert!(matches!(within, Within::TimedOut));
    assert_eq!(watch.stopped(), Some(Stopped::Quiet("sampled".to_string())));
}

/// The use of the app build <pid>, which starts while the app builds gate is
/// open.
fn app_build_use(places: &Places, pid: u32) -> crate::install_gate::Use {
    match crate::install_gate::enter_app_build(
        places,
        pid,
        &format!("app-build demo {pid}"),
        "10:00:00",
    )
    .unwrap()
    {
        crate::install_gate::Entered::Start(crate::install_gate::StateEntry::Use(held)) => held,
        _ => panic!("the app builds gate is open and no process covers this one"),
    }
}

/// An install that changes the format waits for an app build that runs a
/// step and one that waits in the queue for the same checkout: the queued
/// one takes the checkout once the running one lets it go, so both end on
/// the builds they started with and neither starts again. An app build that
/// starts while the install waits runs on the earlier builds, and the install
/// waits for it too.
#[test]
fn an_install_that_changes_the_format_lets_running_and_queued_app_builds_finish() {
    let scratch = Scratch::new("lock-install-waits");
    let places = places(&scratch);
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    let running_use = app_build_use(&places, 61);
    let running = take(&places, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
    let queued_use = app_build_use(&places, 62);
    let queue = Queue::of(&places, "demo", Lane::MAC);
    // Before the queued build starts, so its ticket's change is seen.
    let joined =
        crate::lock_wake::Change::start(&places.root.join("demo").join(Lane::MAC.queue_dir_name()))
            .unwrap();
    let (said, heard) = channel();
    let queued = {
        let places = places.clone();
        std::thread::spawn(move || {
            let held = take(&places, &crate::testing::no_ssh(), "demo", Lane::MAC).unwrap();
            said.send(held.checkout.clone()).unwrap();
            held.release();
            drop(queued_use);
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while queue.order().unwrap().len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the queued app build never joined the line"
        );
        joined
            .wait(&[], "the queued app build", &|| false, Some(deadline))
            .unwrap();
    }
    let (told, install_said) = channel();
    let install = {
        let places = places.clone();
        std::thread::spawn(move || {
            let ended = crate::install_gate::wait_for_app_builds(&places, &|_| (), &mut |line| {
                told.send(line).unwrap()
            })
            .unwrap();
            told.send("ended".to_string()).unwrap();
            ended
        })
    };
    assert_eq!(
        install_said.recv_timeout(Duration::from_secs(10)).unwrap(),
        "waiting for process 61, builds app-build demo 61, since 10:00:00"
    );
    // An app build that starts while the install waits runs on the earlier
    // builds, and the install waits for it too.
    let later =
        match crate::install_gate::enter_app_build(&places, 63, "app-build demo 63", "10:01:00")
            .unwrap()
        {
            crate::install_gate::Entered::Start(crate::install_gate::StateEntry::Use(held)) => held,
            _ => panic!("the app builds gate is open and no process covers the app build"),
        };
    running.release();
    drop(running_use);
    assert_eq!(
        heard.recv_timeout(Duration::from_secs(10)).unwrap(),
        "app-1",
        "the queued app build took the checkout"
    );
    queued.join().unwrap();
    let mut lines = Vec::new();
    let last = "waiting for process 63, builds app-build demo 63, since 10:01:00";
    while lines.last().map(String::as_str) != Some(last) {
        lines.push(install_said.recv_timeout(Duration::from_secs(10)).unwrap());
    }
    assert!(
        lines[..lines.len() - 1]
            .iter()
            .all(|line| line == "waiting for process 62, builds app-build demo 62, since 10:00:00"),
        "{lines:?}"
    );
    drop(later);
    assert_eq!(
        install_said.recv_timeout(Duration::from_secs(10)).unwrap(),
        "ended"
    );
    drop(install.join().unwrap());
}
