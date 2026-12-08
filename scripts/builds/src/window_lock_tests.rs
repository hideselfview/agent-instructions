use super::*;
use crate::host::Ssh;
use crate::lane::Lane;
use crate::lock::{Waiter, Where, take_where};
use crate::places::Places;
use crate::reservations::{Job, Reservation, Things};
use crate::testing::Scratch;
use std::sync::mpsc::channel;
use std::time::Duration;

const SETTLE: Duration = Duration::from_millis(300);

/// A program in place of ssh that answers a host probe with no load.
fn idle_ssh(dir: &std::path::Path) -> Ssh {
    crate::testing::ssh_program(dir, &crate::testing::probe_answer("0.00"))
}

/// Places whose android lane has <entries> as app checkouts, with the hosts
/// m1 and m2.
fn places_with(scratch: &Scratch, entries: &str) -> (Places, Ssh) {
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::ANDROID), entries).unwrap();
    let ssh = idle_ssh(&scratch.dir.join("ssh"));
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    crate::host::add(&places, &ssh, "m2", "user@m2").unwrap();
    (places, ssh)
}

fn held_on(places: &Places, ssh: &Ssh) -> crate::lock::Held {
    take_where(places, ssh, "demo", Lane::ANDROID, Where::Anywhere, 0).unwrap()
}

/// What runs with <host>'s window lock alone, as its holder record says.
fn window_holder(places: &Places, host: &str) -> Option<String> {
    crate::host_lock::HostLock {
        file: places.app_window_lock_file(host),
        host,
        resource: "display",
        descriptor: crate::host_lock::Descriptor::Inherited,
    }
    .holder()
    .unwrap()
}

/// The reservation of a job <what> that uses <host>'s windows with
/// <access> and books no cores, waiting in line while it lacks them:
/// <announce> hears each line that says it waits. None when <stopped> says a
/// takeover stopped it.
fn window(
    places: &Places,
    host: &str,
    (what, access): (&str, Access),
    announce: &dyn Fn(String),
    stopped: &dyn Fn() -> bool,
) -> Option<Reservation> {
    crate::reservations::reserve(
        places,
        &crate::reservations::Ask {
            request: crate::reservations::Request {
                job: Job::Xcodebuild,
                booking: &crate::reservations::Booking::none("a test"),
                busy_at_most: None,
                memory: 0,
                things: Things {
                    window: Some(crate::reservations::WindowUse {
                        access,
                        draws: Some(false),
                    }),
                    ..Things::default()
                },
                standing: crate::reservations::Standing::waits(
                    crate::reservations::Priority::Normal,
                ),
                hosts: &[crate::reservations::Capacity {
                    host: host.to_string(),
                    cores: 4,
                }],
                preferred: None,
            },
            what,
            worktree: None,
            shows_windows_alone: None,
            memory_of: &|_| {
                Ok(crate::reservations::HostMemory {
                    measured: crate::host_room::Measured {
                        total: 64 << 30,
                        reserve: 0,
                        gradle_running: false,
                        devices: Default::default(),
                    },
                    warm: crate::bookings::Warm::default(),
                })
            },
            stopper: &|_| crate::job_signal::Recording::standing_by(),
            shut_down: &|shut| crate::fail!("the test shuts down no device: {shut:?}"),
        },
        announce,
        stopped,
    )
    .unwrap()
}

/// The step <step> of <held>'s build, which uses the windows alone.
fn window_step(held: &crate::lock::Held, step: &str) -> Reservation {
    held.take(crate::lock::StepAsk {
        step,
        work: "step a-test",
        job: Job::Xcodebuild,
        booking: &crate::testing::booking(),
        things: Things {
            window: Some(crate::reservations::WindowUse {
                access: Access::Exclusive,
                draws: Some(false),
            }),
            ..Things::default()
        },
    })
    .unwrap()
    .unwrap()
}

#[test]
fn a_second_window_run_on_one_host_waits_for_the_first_and_names_it() {
    let scratch = Scratch::new("window-one-host");
    let (places, ssh) = places_with(&scratch, "m1:app-1\nm1:app-2\n");
    let first_held = held_on(&places, &ssh);
    let second_held = held_on(&places, &ssh);
    assert_eq!(host_of_checkout(&first_held), "m1");
    assert_eq!(host_of_checkout(&second_held), "m1");
    let first = window_step(&first_held, "test one");
    assert_eq!(
        window_holder(&places, "m1").unwrap(),
        format!("demo's {}, step test one", first_held.checkout)
    );

    let (said, heard) = channel();
    let (announced, waiting) = channel();
    let host = host_of_checkout(&second_held).to_string();
    let waiter_places = places.clone();
    let waiter = std::thread::spawn(move || {
        let taken = window(
            &waiter_places,
            &host,
            ("demo's second, step test two", Access::Exclusive),
            &|words| announced.send(words).unwrap(),
            &|| false,
        )
        .unwrap();
        said.send(()).unwrap();
        drop(taken);
        second_held.release();
    });
    let words = waiting
        .recv_timeout(Duration::from_secs(10))
        .expect("the second run never found the display held");
    assert!(
        words.contains(&format!("demo's {}, step test one", first_held.checkout)),
        "{words}"
    );
    assert!(
        heard.recv_timeout(SETTLE).is_err(),
        "the second run took the display while the first held it"
    );
    drop(first);
    heard.recv_timeout(Duration::from_secs(10)).unwrap();
    waiter.join().unwrap();
    assert_eq!(window_holder(&places, "m1"), None);
    first_held.release();
}

#[test]
fn two_shot_captures_share_a_host_and_a_focus_run_waits_for_both() {
    let scratch = Scratch::new("window-shared-display");
    let places = scratch.places();
    let shared = || {
        window(
            &places,
            "m1",
            ("window shots", Access::Shared),
            &|said| panic!("{said}"),
            &|| false,
        )
        .expect("window shots can join another capture on the shared display")
    };
    let first = shared();
    let second = shared();
    let (waiting, announced) = channel();
    let (acquired, held) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _focus = window(
                &places,
                "m1",
                ("focus shots", Access::Exclusive),
                &|_| waiting.send(()).unwrap(),
                &|| false,
            )
            .unwrap();
            acquired.send(()).unwrap();
        });
        announced.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(first);
        assert!(
            crate::flock::try_lock_creating(&places.app_window_lock_file("m1"), libc::LOCK_EX)
                .unwrap()
                .is_none(),
            "an exclusive run cannot take the display while a shared capture holds it"
        );
        assert!(held.try_recv().is_err(), "the focus run still waits");
        drop(second);
        held.recv_timeout(Duration::from_secs(10)).unwrap();
    });
}

/// Runs the case both tests below name on <host>.
fn runs_take_the_display_in_the_order_they_began_to_wait(host: &str) {
    let scratch = Scratch::new("window-order");
    let places = scratch.places();
    let first = window(&places, host, ("shots", Access::Shared), &|_| (), &|| false).unwrap();
    let (taken, order) = channel();
    std::thread::scope(|scope| {
        for (name, access) in [("ui tests", Access::Exclusive), ("shots", Access::Shared)] {
            let (announced, waiting) = channel();
            let taken = taken.clone();
            let places = &places;
            scope.spawn(move || {
                let held = window(
                    places,
                    host,
                    (name, access),
                    &|_| announced.send(()).unwrap(),
                    &|| false,
                )
                .unwrap();
                taken.send(name).unwrap();
                drop(held);
            });
            // The run joined the line and found the display held before the
            // next one begins to wait.
            waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        assert!(
            order.recv_timeout(SETTLE).is_err(),
            "a run took the display while the first capture held it"
        );
        drop(first);
        let names: Vec<&str> = (0..2)
            .map(|_| order.recv_timeout(Duration::from_secs(10)).unwrap())
            .collect();
        assert_eq!(names, ["ui tests", "shots"], "on {host}");
    });
}

/// A shared capture holds the display, an exclusive run begins to wait, and
/// then a second shared capture begins to wait: the second takes the display
/// only after the exclusive run has had it, on a remote host.
#[test]
fn runs_take_a_remote_hosts_display_in_the_order_they_began_to_wait() {
    runs_take_the_display_in_the_order_they_began_to_wait("m1");
}

/// The same order on this Mac.
#[test]
fn runs_take_this_macs_display_in_the_order_they_began_to_wait() {
    runs_take_the_display_in_the_order_they_began_to_wait(crate::host::LOCAL);
}

#[test]
fn window_runs_on_two_hosts_run_at_once() {
    let scratch = Scratch::new("window-two-hosts");
    let (places, ssh) = places_with(&scratch, "m1:app-1\nm2:app-1\n");
    let one = held_on(&places, &ssh);
    let two = held_on(&places, &ssh);
    assert_ne!(host_of_checkout(&one), host_of_checkout(&two));
    let first = window_step(&one, "test one");
    let (said, heard) = channel();
    let other = std::thread::spawn(move || {
        let taken = window_step(&two, "test two");
        said.send(()).unwrap();
        drop(taken);
        two.release();
    });
    heard
        .recv_timeout(Duration::from_secs(10))
        .expect("the run on the other host waited");
    other.join().unwrap();
    drop(first);
    one.release();
}

#[test]
fn a_takeover_ends_the_wait_for_the_display() {
    let scratch = Scratch::new("window-takeover");
    let places = scratch.places();
    let held = window(
        &places,
        "m1",
        ("test one", Access::Exclusive),
        &|_| (),
        &|| false,
    )
    .unwrap();
    // The signal reaches the wait's kqueue even when the process ignores it.
    unsafe { libc::signal(libc::SIGUSR2, libc::SIG_IGN) };
    let (announced, waiting) = channel();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let waiter_stop = stop.clone();
    let waiter_places = places.clone();
    let waiter = std::thread::spawn(move || {
        window(
            &waiter_places,
            "m1",
            ("test two", Access::Exclusive),
            &|_| announced.send(()).unwrap(),
            &|| waiter_stop.load(std::sync::atomic::Ordering::SeqCst),
        )
        .is_none()
    });
    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    // What a takeover does: it sets the flag and signals the process. The
    // wait sees it whether it has started to sleep yet or not.
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    unsafe { libc::kill(libc::getpid(), libc::SIGUSR2) };
    assert!(
        waiter.join().unwrap(),
        "the wait went on after the takeover"
    );
    drop(held);
}

fn host_of_checkout(held: &crate::lock::Held) -> &str {
    held.checkout.split_once(':').unwrap().0
}

/// A program in place of ssh that answers a host probe with no load and, to
/// a reading of the display, says the screen is locked for the first
/// <locked> readings and unlocked after them, counting the readings in a
/// file beside it, with the lid open and Terminal in front.
fn locked_ssh(dir: &std::path::Path, locked: u32) -> Ssh {
    let count = dir.join("readings");
    crate::testing::ssh_program(
        dir,
        &format!(
            "case \"$*\" in\n*PPID*) echo x >> '{count}.waits' ;;\n*IOConsoleLocked*)\n  n=$(cat '{count}' 2>/dev/null || echo 0)\n  echo $((n + 1)) > '{count}'\n  echo lid=open\n  echo login_dialogs=\n  echo \"ui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode.\"\n  echo alerts=\n  echo 'front_app=\"LSDisplayName\"=\"Terminal\" \"pid\"=1'\n  if [ \"$n\" -lt {locked} ]; then echo 'screen_locked=\"IOConsoleLocked\" = Yes'; else echo 'screen_locked=\"IOConsoleLocked\" = No'; fi ;;\n*) {probe} ;;\nesac\n",
            count = count.display(),
            probe = crate::testing::probe_answer("0.00")
        ),
    )
}

#[test]
fn the_mac_lane_holds_a_window_step_while_the_hosts_screen_is_locked() {
    let scratch = Scratch::new("window-locked-screen");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), "m1:mac-1\n").unwrap();
    let ssh = locked_ssh(&scratch.dir.join("ssh"), 2);
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    let held = take_where(&places, &ssh, "demo", Lane::MAC, Where::Anywhere, 0).unwrap();
    assert_eq!(
        held.hold_display("shots").unwrap(),
        crate::host_display::Outcome::Shows,
        "the step went on once the screen unlocked"
    );
    let readings: u32 = std::fs::read_to_string(scratch.dir.join("ssh/readings"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(readings, 3, "the lane read the screen until it unlocked");
    let waits = std::fs::read_to_string(scratch.dir.join("ssh/readings.waits")).unwrap();
    assert_eq!(
        waits.lines().count(),
        2,
        "the lane waited on the host's unlock between readings"
    );
    held.release();
}

/// A program in place of ssh that answers a host probe with no load and, to
/// a reading of the display, says the lid is closed with no display until
/// the file <open> exists, with the screen unlocked and Terminal in front.
/// The wait for the display to change writes a line to the FIFO <waiting>,
/// which the lane starts only once it has recorded its hold, and returns
/// once <open> exists, reading it as the real wait reads the display.
fn closed_lid_ssh(dir: &std::path::Path, open: &std::path::Path, waiting: &std::path::Path) -> Ssh {
    crate::testing::ssh_program(
        dir,
        &format!(
            "case \"$*\" in\n*PPID*) echo held > '{waiting}'; while [ ! -e '{open}' ]; do sleep 0.05; done ;;\n*AppleClamshellState*)\n  if [ -e '{open}' ]; then echo lid=open; else echo lid=closed; echo screens=0; fi\n  echo 'screen_locked=\"IOConsoleLocked\" = No'\n  echo 'front_app=\"LSDisplayName\"=\"Terminal\" \"pid\"=1'\n  echo login_dialogs=\n  echo \"ui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode.\"\n  echo alerts= ;;\n*) {probe} ;;\nesac\n",
            open = open.display(),
            waiting = waiting.display(),
            probe = crate::testing::probe_answer("0.00")
        ),
    )
}

/// A build that draws window scenes on a host whose lid is closed, when no
/// other host can draw, holds its window step there, and `builds health`
/// names the host, the reason and the held step from the record the build
/// keeps beside its lock. The step goes on once the lid opens.
#[test]
fn health_names_a_window_step_that_a_closed_lid_holds() {
    use std::os::unix::fs::OpenOptionsExt;
    let scratch = Scratch::new("window-closed-lid");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), "m1:mac-1\n").unwrap();
    let open = scratch.dir.join("open");
    let waiting = scratch.dir.join("waiting");
    let fifo = std::ffi::CString::new(waiting.display().to_string()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let ssh = closed_lid_ssh(&scratch.dir.join("ssh"), &open, &waiting);
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    let held = crate::lock::take_windows_owning(
        &places,
        &ssh,
        "demo",
        Lane::MAC,
        Where::Anywhere,
        0,
        (
            Waiter::default(),
            crate::reservations::Need::default(),
            crate::host_display::Windows {
                draws: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    assert_eq!(held.checkout, "m1:mac-1", "no host left can draw");
    let run_file = places.app_lock_run_file("demo", Lane::MAC, &held.checkout);
    let holds = || {
        crate::holder_run::HolderRun::read(&run_file)
            .unwrap()
            .and_then(|run| run.step)
            .and_then(|step| step.waits)
            .is_some()
    };
    /// Opens the lid when dropped, so that a failed assertion ends the
    /// held step's thread too.
    struct OpensTheLid<'a>(&'a std::path::Path);
    impl Drop for OpensTheLid<'_> {
        fn drop(&mut self) {
            std::fs::write(self.0, "").unwrap();
        }
    }
    std::thread::scope(|scope| {
        let opens = OpensTheLid(&open);
        let step = scope.spawn(|| {
            let taken = held.hold_display("shots");
            // A lane that ended before its wait leaves the test reading
            // the FIFO: a writer that opens it without blocking ends that
            // read, and finds no reader once the test has read.
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&waiting);
            taken.unwrap()
        });
        let said = std::fs::read_to_string(&waiting).unwrap();
        assert_eq!(said, "held\n", "the lane reached its wait for the display");
        assert!(holds(), "the lane recorded the hold before it waited");
        let run = crate::holder_run::HolderRun::read(&run_file)
            .unwrap()
            .unwrap();
        let lock = crate::health::LockHealth {
            repo: "demo".to_string(),
            lane: Lane::MAC,
            checkout: held.checkout.clone(),
            path: String::new(),
            in_set: true,
            holder: Some(crate::health::Holder {
                pid: run.pid,
                minutes: 0,
                command: "builds app-build".to_string(),
                running: Vec::new(),
                started_from: None,
                app_head: None,
                driver_running: true,
                run: Some(run.times(crate::app_timing::now())),
            }),
        };
        let lines: Vec<String> = crate::host_display::held_findings(&[lock])
            .iter()
            .map(|advice| advice.line())
            .collect();
        assert_eq!(
            lines,
            [
                "host m1 cannot run steps that open windows: its lid is closed and it lists no other display; the mac app build of demo has waited 0 minutes on checkout m1:mac-1 to run step shots. builds holds each step that needs windows on host m1 until it ends, unless another host that can show windows has room for it. Open the lid of host m1, or attach a display to it."
            ]
        );
        drop(opens);
        assert_eq!(
            step.join().unwrap(),
            crate::host_display::Outcome::Shows,
            "the step went on once the lid opened"
        );
    });
    assert!(!holds(), "the hold's end cleared it from the record");
    held.release();
}

/// This Mac is a host like any other: the mac lane waits while its own screen
/// is locked.
#[test]
fn the_mac_lane_holds_a_window_step_while_this_macs_screen_is_locked() {
    let scratch = Scratch::new("window-locked-here");
    let places = scratch.places();
    // Locked at the lane's first reading, and unlocked from then on, with
    // the lid open and Terminal in front.
    scratch.stand_in("lsappinfo", r#"echo '"LSDisplayName"="Terminal" "pid"=1'"#);
    scratch.stand_in("osascript", "exit 0");
    scratch.stand_in("pgrep", "exit 1");
    scratch.stand_in(
        "automationmodetool",
        "echo 'This device DOES NOT REQUIRE user authentication to enable Automation Mode.'",
    );
    scratch.stand_in(
        "ioreg",
        &format!(
            "case \"$*\" in *AppleClamshellState*) echo '\"AppleClamshellState\" = No'; exit;; esac\nif [ -e {read} ]; then echo '\"IOConsoleLocked\" = No'; else echo '\"IOConsoleLocked\" = Yes'; fi\necho x >> {read}",
            read = scratch.dir.join("readings").display()
        ),
    );
    places
        .write_app_checkouts(
            "demo",
            Lane::MAC,
            &[crate::lane::AppCheckout::by_person("app-1").unwrap()],
        )
        .unwrap();
    let held = crate::lock::take(&places, &scratch.ssh(), "demo", Lane::MAC, None).unwrap();
    assert_eq!(
        held.hold_display("shots").unwrap(),
        crate::host_display::Outcome::Shows,
        "the step went on once the screen unlocked"
    );
    let readings = std::fs::read_to_string(scratch.dir.join("readings")).unwrap();
    assert_eq!(
        readings.lines().count(),
        3,
        "the lane's reading, the wait's and the lane's next one"
    );
    held.release();
}

/// A program in place of ssh that answers a host probe with no load and, to
/// a reading of the display, says the screen of m2 is locked, and the screen
/// of m1 is locked for its first <locked> readings and unlocked after them,
/// counting the readings of m1 in a file beside it, with the lid open and
/// Terminal in front. Its wait for the display to change returns at once.
fn two_hosts_ssh(dir: &std::path::Path, locked: u32, m2_locked: bool) -> Ssh {
    let count = dir.join("readings");
    let m2 = if m2_locked { "Yes" } else { "No" };
    crate::testing::ssh_program(
        dir,
        &format!(
            "case \"$*\" in\n*PPID*) ;;\n*IOConsoleLocked*)\n  echo lid=open\n  echo login_dialogs=\n  echo \"ui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode.\"\n  echo alerts=\n  echo 'front_app=\"LSDisplayName\"=\"Terminal\" \"pid\"=1'\n  case \" $* \" in\n  *' user@m1 '*)\n    n=$(cat '{count}' 2>/dev/null || echo 0)\n    echo $((n + 1)) > '{count}'\n    if [ \"$n\" -lt {locked} ]; then echo 'screen_locked=\"IOConsoleLocked\" = Yes'; else echo 'screen_locked=\"IOConsoleLocked\" = No'; fi ;;\n  *) echo 'screen_locked=\"IOConsoleLocked\" = {m2}' ;;\n  esac ;;\n*) {probe} ;;\nesac\n",
            count = count.display(),
            probe = crate::testing::probe_answer("0.00")
        ),
    )
}

/// The mac lane's window step leaves a host whose screen a dialog or a lock
/// covers for a host that can show windows, instead of waiting for someone to
/// fix the first.
#[test]
fn a_window_step_leaves_a_host_that_cannot_show_windows_for_one_that_can() {
    let scratch = Scratch::new("window-leaves");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), "m1:mac-1\n").unwrap();
    let ssh = two_hosts_ssh(&scratch.dir.join("ssh"), 100, false);
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    crate::host::add(&places, &ssh, "m2", "user@m2").unwrap();
    let held = crate::lock::take_windows_owning(
        &places,
        &ssh,
        "demo",
        Lane::MAC,
        Where::Anywhere,
        0,
        (
            Waiter::default(),
            crate::reservations::Need::default(),
            crate::host_display::Windows {
                drives_ui: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    assert_eq!(held.checkout, "m1:mac-1");
    std::fs::write(
        places.app_checkouts_file("demo", Lane::MAC),
        "m1:mac-1\nm2:mac-2\n",
    )
    .unwrap();
    match held.hold_display("shots").unwrap() {
        crate::host_display::Outcome::Leaves(words) => {
            assert!(words.contains("m1") && words.contains("m2"), "{words}")
        }
        other => panic!("the step stayed: {other:?}"),
    }
    let moved = held.requeue(None).unwrap();
    assert_eq!(
        moved.checkout, "m2:mac-2",
        "the build runs on the host that can"
    );
    moved.release();
}

/// With no other host that can show windows, the step waits on its host.
#[test]
fn a_window_step_stays_when_no_other_host_can_show_windows() {
    let scratch = Scratch::new("window-stays");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), "m1:mac-1\n").unwrap();
    let ssh = two_hosts_ssh(&scratch.dir.join("ssh"), 2, true);
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    crate::host::add(&places, &ssh, "m2", "user@m2").unwrap();
    let held = crate::lock::take_windows_owning(
        &places,
        &ssh,
        "demo",
        Lane::MAC,
        Where::Anywhere,
        0,
        (
            Waiter::default(),
            crate::reservations::Need::default(),
            crate::host_display::Windows {
                drives_ui: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    std::fs::write(
        places.app_checkouts_file("demo", Lane::MAC),
        "m1:mac-1\nm2:mac-2\n",
    )
    .unwrap();
    assert_eq!(
        held.hold_display("shots").unwrap(),
        crate::host_display::Outcome::Shows,
        "the step waited on m1 until its screen unlocked"
    );
    held.release();
}

/// A host that can show windows but has no free checkout of the lane is no
/// place to leave for: the build would wait there for another build to end.
#[test]
fn a_window_step_stays_when_the_other_host_has_no_free_checkout() {
    let scratch = Scratch::new("window-stays-busy");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), "m1:mac-1\n").unwrap();
    let ssh = two_hosts_ssh(&scratch.dir.join("ssh"), 2, false);
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    crate::host::add(&places, &ssh, "m2", "user@m2").unwrap();
    let held = crate::lock::take_windows_owning(
        &places,
        &ssh,
        "demo",
        Lane::MAC,
        Where::Anywhere,
        0,
        (
            Waiter::default(),
            crate::reservations::Need::default(),
            crate::host_display::Windows {
                drives_ui: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    std::fs::write(
        places.app_checkouts_file("demo", Lane::MAC),
        "m1:mac-1\nm2:mac-2\n",
    )
    .unwrap();
    let _busy = crate::flock::try_lock_creating(
        &places.app_lock_file("demo", Lane::MAC, "m2:mac-2"),
        libc::LOCK_EX,
    )
    .unwrap()
    .expect("m2's checkout is free to lock");
    assert_eq!(
        held.hold_display("shots").unwrap(),
        crate::host_display::Outcome::Shows,
        "the step waited on m1 until its screen unlocked"
    );
    held.release();
}

/// A program in place of ssh that answers a host probe with no load and, to
/// a reading of the display, says the lid is closed with no display, with the
/// screen unlocked and Terminal in front. Its wait for the display to change
/// writes a line to the FIFO <waiting>, which the lane starts only once it has
/// recorded its hold, then waits for ten minutes, longer than the real wait,
/// so that only a wake ends it before the test's time runs out.
fn lid_stays_closed_ssh(dir: &std::path::Path, waiting: &std::path::Path) -> Ssh {
    crate::testing::ssh_program(
        dir,
        &format!(
            "case \"$*\" in\n*PPID*) echo held > '{waiting}'; sleep 600 ;;\n*AppleClamshellState*)\n  echo lid=closed; echo screens=0\n  echo 'screen_locked=\"IOConsoleLocked\" = No'\n  echo 'front_app=\"LSDisplayName\"=\"Terminal\" \"pid\"=1'\n  echo login_dialogs=\n  echo \"ui_automation=This device DOES NOT REQUIRE user authentication to enable Automation Mode.\"\n  echo alerts= ;;\n*) {probe} ;;\nesac\n",
            waiting = waiting.display(),
            probe = crate::testing::probe_answer("0.00")
        ),
    )
}

/// An install that changes the format waits for no lane that holds a window
/// step for a person: it wakes the lane, which ends its wait for the display
/// and lets its checkout go, the install moves the state while the lane waits
/// at the gate with no checkout, and the lane then takes a checkout again.
#[test]
fn an_install_that_changes_the_format_goes_on_while_a_build_waits_for_windows() {
    let scratch = Scratch::new("window-install");
    let places = scratch.places();
    std::fs::create_dir_all(places.root.join("demo")).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), "m1:mac-1\n").unwrap();
    let waiting = scratch.dir.join("waiting");
    let fifo = std::ffi::CString::new(waiting.display().to_string()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let ssh = lid_stays_closed_ssh(&scratch.dir.join("ssh"), &waiting);
    crate::host::add(&places, &ssh, "m1", "user@m1").unwrap();
    // The install wakes the lane by its pid: this process's.
    let pid = std::process::id();
    let lane = match crate::install_gate::enter_lane(
        places.clone(),
        pid,
        "app-build demo --lane mac",
        "10:00:00",
    )
    .unwrap()
    {
        crate::install_gate::StateEntry::Use(lane) => lane,
        crate::install_gate::StateEntry::Covered(holder) => {
            panic!("process {holder} covers the lane")
        }
    };
    let held = crate::lock::take_windows_owning(
        &places,
        &ssh,
        "demo",
        Lane::MAC,
        Where::Anywhere,
        0,
        (
            Waiter {
                owner: None,
                lane: Some(&lane),
            },
            crate::reservations::Need::default(),
            crate::host_display::Windows {
                draws: true,
                ..Default::default()
            },
        ),
    )
    .unwrap();
    std::thread::scope(|scope| {
        let step = scope.spawn(|| {
            let outcome = held.hold_display("shots").unwrap();
            let again = held.requeue(Some(&lane)).unwrap();
            let checkout = again.checkout.clone();
            again.release();
            (outcome, checkout)
        });
        let said = std::fs::read_to_string(&waiting).unwrap();
        assert_eq!(said, "held\n", "the lane reached its wait for the display");
        let (told, heard) = channel();
        let (open, opens) = channel::<()>();
        let install_places = places.clone();
        scope.spawn(move || {
            let installing = crate::install_gate::begin(&install_places, &mut |_| ()).unwrap();
            let closed = installing
                .close(true, &crate::install_gate::wake_lane, &mut |line| {
                    told.send(line).unwrap()
                })
                .unwrap();
            told.send("closed".to_string()).unwrap();
            opens.recv().unwrap();
            drop(closed);
        });
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(10)).unwrap(),
            format!("waiting for process {pid}, builds app-build demo --lane mac, since 10:00:00")
        );
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(10)).unwrap(),
            "closed",
            "the install closed every gate while the build waited for windows"
        );
        assert!(
            !step.is_finished(),
            "the lane waits at the gate while the install holds it closed"
        );
        open.send(()).unwrap();
        let (outcome, checkout) = step.join().unwrap();
        assert_eq!(
            outcome,
            crate::host_display::Outcome::Leaves(
                "builds install waits for the app build lanes to move the stored state, and this build waits for host m1 to show windows, so it lets m1:mac-1 go and waits for the install"
                    .to_string()
            )
        );
        assert_eq!(checkout, "m1:mac-1", "the lane took a checkout again");
    });
}
