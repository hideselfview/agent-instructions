use super::*;
use crate::fail::Fail;
use crate::health::Holder;
use crate::holder_run::{RunTimes, StepTime};
use crate::host::Host;
use crate::host_scan::Scan;
use crate::lane::Lane;
use crate::testing::Scratch;
use std::cell::{Cell, RefCell};

/// What `lsappinfo info -only name,pid "$(lsappinfo front)"` printed on m1
/// while macOS's notification alert held the focus, with the script's
/// newlines turned into spaces.
const ALERT: &str = r#""UserNotificationCenter" ASN:0x0-0x1a01a: (in front)      bundleID=[ NULL ]      bundle path=[ NULL ]      executable path=[ NULL ]      pid = 812 !cgsConnection !signalled type=[ NULL ]  flavor=[ NULL ]  Version=[ NULL ]  Arch=!!none  "#;

/// A reading of a Mac with its lid open, its screen unlocked and Terminal in
/// front, with <change> written over it.
fn reading(change: &[(&str, &str)]) -> String {
    let mut lines = vec![
        ("lid", "open".to_string()),
        ("screen_locked", r#""IOConsoleLocked" = No "#.to_string()),
        (
            "front_app",
            r#""LSDisplayName"="Terminal" "pid"=43839 "#.to_string(),
        ),
        ("login_dialogs", String::new()),
        (
            "ui_automation",
            "This device DOES NOT REQUIRE user authentication to enable Automation Mode. "
                .to_string(),
        ),
        ("alerts", String::new()),
    ];
    for (key, value) in change {
        match lines.iter_mut().find(|(known, _)| known == key) {
            Some(line) => line.1 = value.to_string(),
            None => lines.push((key, value.to_string())),
        }
    }
    lines
        .iter()
        .map(|(key, value)| format!("{key}={value}\n"))
        .collect()
}

fn alert(name: &str, pid: i32) -> Alert {
    Alert {
        name: name.to_string(),
        pid,
    }
}

/// The script's alerts line is the one `ALERTS_SCRIPT` runs alone, and it
/// names the apps of `SYSTEM_ALERTS`.
#[test]
fn the_display_script_ends_with_the_alerts_script() {
    assert!(SCRIPT.ends_with(ALERTS_SCRIPT));
    for app in SYSTEM_ALERTS {
        assert!(ALERTS_SCRIPT.contains(app), "{app}");
    }
}

fn display(change: &[(&str, &str)]) -> Display {
    parse(&reading(change)).unwrap().unwrap()
}

fn host(name: &str) -> Host {
    Host {
        name: name.to_string(),
        target: Some(format!("u@{name}")),
        cores: 10,
    }
}

fn scan(display: std::result::Result<Option<Display>, String>) -> Scan {
    Scan {
        uid: 501,
        active: Default::default(),
        at: 0,
        rows: Vec::new(),
        detached: Default::default(),
        jobs: Vec::new(),
        sccache: Ok(None),
        display,
        here: Default::default(),
    }
}

/// Each reason's finding says what builds does about it: a reason the person
/// fixes at the Mac holds the step, and a reason in the host's Xcode moves
/// the lane to another host.
#[test]
fn each_reason_says_what_builds_does_about_it() {
    let effect = |reason: Reason| finding("m1", &reason, "", "", None).line();
    for reason in [
        WaitReason::ScreenLocked,
        WaitReason::SystemAlert {
            front: alert("SecurityAgent", 90),
            behind: vec![],
        },
        WaitReason::LidClosed,
        WaitReason::ChromeCannotStart {
            why: "no address in 120 seconds".to_string(),
        },
    ] {
        let line = effect(Reason::Waits(reason));
        assert!(
            line.contains("builds holds each step that needs windows on host m1 until it ends, unless another host that can show windows has room for it."),
            "{line}"
        );
    }
    for reason in [
        MoveReason::XcodeCannotStart,
        MoveReason::UiAutomationTimesOut,
    ] {
        let line = effect(Reason::MovesLane(reason));
        assert!(
            line.contains("Mac and iOS app builds skip its app checkouts"),
            "{line}"
        );
    }
}

/// A reading gives a reason for a locked screen and for a system alert in
/// front, and for a closed lid with no display only to a step that draws
/// window scenes.
#[test]
fn a_reading_gives_each_reason_it_finds() {
    assert_eq!(
        display(&[]).reasons(Windows {
            draws: true,
            ..Windows::default()
        }),
        []
    );
    assert_eq!(
        display(&[("screen_locked", r#""IOConsoleLocked" = Yes"#)]).reasons(Windows::default()),
        [WaitReason::ScreenLocked]
    );
    assert_eq!(
        display(&[("front_app", ALERT)]).reasons(Windows::default()),
        [WaitReason::SystemAlert {
            front: alert("UserNotificationCenter", 812),
            behind: vec![]
        }]
    );
    assert_eq!(
        display(&[
            ("front_app", ALERT),
            (
                "alerts",
                "SecurityAgent:90 UserNotificationCenter:812 CoreServicesUIAgent:7"
            ),
        ])
        .reasons(Windows::default()),
        [WaitReason::SystemAlert {
            front: alert("UserNotificationCenter", 812),
            behind: vec![alert("SecurityAgent", 90), alert("CoreServicesUIAgent", 7)],
        }],
        "the one in front first, then each other that runs"
    );
    assert_eq!(
        display(&[("alerts", "SecurityAgent:90")]).reasons(Windows::default()),
        [],
        "an alert process that is not in front holds nothing"
    );
    assert_eq!(
        display(&[("login_dialogs", "392x458+261+433")]).reasons(Windows::default()),
        [WaitReason::LoginWindowDialog {
            dialog: LoginDialog {
                width: 392,
                height: 458,
                x: 261,
                y: 433
            }
        }],
        "a window of loginwindow on an unlocked screen"
    );
    assert_eq!(
        display(&[
            ("screen_locked", r#""IOConsoleLocked" = Yes"#),
            ("login_dialogs", "1512x982+0+0"),
        ])
        .reasons(Windows::default()),
        [WaitReason::ScreenLocked],
        "the lock screen is loginwindow's window, which the lock names"
    );
    let closed = display(&[("lid", "closed"), ("screens", "0")]);
    assert_eq!(
        closed.reasons(Windows {
            draws: true,
            ..Windows::default()
        }),
        [WaitReason::LidClosed]
    );
    assert_eq!(
        closed.reasons(Windows::default()),
        [],
        "a step that draws no scene"
    );
    for (lid, screens) in [("closed", "1"), ("none", ""), ("open", "")] {
        let lines: &[(&str, &str)] = &[("lid", lid), ("screens", screens)];
        assert_eq!(
            display(lines).reasons(Windows {
                draws: true,
                ..Windows::default()
            }),
            [],
            "{lid} {screens}"
        );
    }
}

/// ioreg prints the console's lock as `"IOConsoleLocked" = Yes` and the
/// session's as `"CGSSessionScreenIsLocked"=Yes`; lsappinfo names the front
/// app one of two ways; a host that printed no display line is no Mac, and a
/// line that cannot be read is an error that quotes it.
#[test]
fn reads_the_lid_the_lock_and_the_front_app() {
    assert!(
        display(&[(
            "screen_locked",
            r#""IOConsoleLocked" = No  "CGSSessionScreenIsLocked"=Yes "#
        )])
        .locked
    );
    assert_eq!(
        display(&[("front_app", ALERT)]).front,
        FrontApp {
            name: Some("UserNotificationCenter".to_string()),
            pid: 812
        }
    );
    assert_eq!(
        display(&[(
            "front_app",
            "[ NULL ]  [ NULL ]       bundleID=[ NULL ]      pid = 43839 !cgsConnection "
        )])
        .front,
        FrontApp {
            name: None,
            pid: 43839
        }
    );
    assert_eq!(parse("uid=501\n"), Ok(None));
    for (key, unreadable) in [
        ("screen_locked", "failed: ioreg: no such tool"),
        ("front_app", "lsappinfo: no such app"),
        ("lid", "ajar"),
        ("lid", "failed: ioreg: no such tool"),
    ] {
        let error = parse(&reading(&[(key, unreadable)])).unwrap_err();
        assert!(error.contains(unreadable), "{error}");
    }
    let error = parse(&reading(&[("lid", "closed")])).unwrap_err();
    assert!(error.contains("no screens count"), "{error}");
    let error = parse("lid=open\n").unwrap_err();
    assert!(error.contains("no screen_locked line"), "{error}");
}

/// The script reads the lid from the system's ioreg, the displays from its
/// system_profiler, the front app from its lsappinfo and each running alert
/// from its pgrep.
#[test]
fn the_script_reads_the_display_with_the_systems_programs() {
    let scratch = Scratch::new("display-script");
    scratch.stand_in(
        "ioreg",
        r#"case "$*" in *AppleClamshellState*) echo '"AppleClamshellState" = Yes';; *) echo '"IOConsoleLocked" = Yes,"other" = 1';; esac"#,
    );
    scratch.stand_in(
        "system_profiler",
        "echo 'Resolution: 1920 x 1080'; echo 'Resolution: 3024 x 1964'",
    );
    scratch.stand_in(
        "lsappinfo",
        r#"case "$1" in front) echo ASN:0x0-0x1a01a;; *) echo '"LSDisplayName"="bae"'; echo '"pid"=93913';; esac"#,
    );
    scratch.stand_in(
        "automationmodetool",
        "echo 'This device DOES NOT REQUIRE user authentication to enable Automation Mode.'",
    );
    scratch.stand_in(
        "osascript",
        r#"case "$*" in *loginwindow*) echo '392x458+261+433';; *) exit 1;; esac"#,
    );
    scratch.stand_in(
        "pgrep",
        r#"case "$2" in SecurityAgent) echo 90;; UserNotificationCenter) printf '%s\n' 812 813;; *) exit 1;; esac"#,
    );
    let read = read(&scratch.ssh(), &Host::local()).unwrap();
    assert_eq!(
        read.display,
        Display {
            lid: Lid::Closed { screens: 2 },
            locked: true,
            front: FrontApp {
                name: Some("bae".to_string()),
                pid: 93913
            },
            login_dialogs: vec![LoginDialog {
                width: 392,
                height: 458,
                x: 261,
                y: 433
            }],
            automation: true,
            alerts: vec![
                alert("UserNotificationCenter", 812),
                alert("UserNotificationCenter", 813),
                alert("SecurityAgent", 90),
            ],
        }
    );
}

/// A pgrep that fails, as opposed to one that finds no process, fails the
/// reading instead of reporting no alert.
#[test]
fn a_pgrep_that_fails_fails_the_reading() {
    let scratch = Scratch::new("display-pgrep-fails");
    scratch.stand_in("ioreg", r#"echo '"IOConsoleLocked" = No'"#);
    scratch.stand_in("automationmodetool", "exit 0");
    scratch.stand_in("lsappinfo", r#"echo '"LSDisplayName"="bae" "pid"=1'"#);
    scratch.stand_in("osascript", "exit 0");
    scratch.stand_in("pgrep", "echo 'pgrep: sysctl error' >&2; exit 3");
    let error = read(&scratch.ssh(), &Host::local()).unwrap_err();
    assert!(error.contains("pgrep said"), "{error}");
}

/// Each reason a host's reading gives gets a line in the one shape, with
/// what builds does and how to fix it, and a host whose display health could
/// not read gets a line that says why. A closed lid gets none, and neither
/// does a host that is no Mac or whose scan failed.
#[test]
fn each_reason_in_a_hosts_reading_needs_action() {
    let here = Host::local();
    let found = findings(
        &[
            (
                host("m1"),
                Ok(scan(Ok(Some(display(&[("front_app", ALERT)]))))),
            ),
            (
                here,
                Ok(scan(Ok(Some(display(&[(
                    "screen_locked",
                    r#""IOConsoleLocked" = Yes"#,
                )]))))),
            ),
            (
                host("m2"),
                Ok(scan(Ok(Some(display(&[
                    ("lid", "closed"),
                    ("screens", "0"),
                ]))))),
            ),
            (host("m3"), Ok(scan(Ok(None)))),
            (host("m4"), Err("ssh failed".to_string())),
            (
                host("m5"),
                Ok(scan(Err("ioreg named no console lock state".to_string()))),
            ),
        ],
        &[],
    );
    let lines: Vec<String> = found.iter().map(|advice| advice.line()).collect();
    assert_eq!(
        lines,
        [
            "host m1 cannot run steps that open windows: the system alert UserNotificationCenter (pid 812) is in front of every app. builds holds each step that needs windows on host m1 until it ends, unless another host that can show windows has room for it. Answer or close the alerts on host m1, or end every one, and any that follow, with `builds host alerts end m1`",
            "this Mac cannot run steps that open windows: its screen is locked. builds holds each step that needs windows on this Mac until it ends, unless another host that can show windows has room for it. Unlock the screen on this Mac.",
            "health could not read the display of host m5: ioreg named no console lock state",
        ]
    );
}

/// The lock of <lane>'s <checkout> in repo bae, whose build has waited 7
/// minutes for <wait> to let step <step> start.
fn held_lock(lane: Lane, checkout: &str, step: &str, wait: Option<Wait>) -> LockHealth {
    LockHealth {
        repo: "bae".to_string(),
        lane,
        checkout: checkout.to_string(),
        path: String::new(),
        in_set: true,
        holder: Some(Holder {
            pid: 4,
            minutes: 12,
            command: "builds app-build".to_string(),
            running: Vec::new(),
            started_from: None,
            app_head: None,
            driver_running: true,
            run: Some(RunTimes {
                moved_at: 0,
                waited_minutes: 0,
                building_minutes: 12,
                step: Some(StepTime {
                    name: step.to_string(),
                    minutes: 7,
                    waits: wait,
                }),
            }),
        }),
    }
}

/// Each reason that holds a step gets a line in the one shape, naming the
/// host, the build, its step and how long the step has waited, the closed
/// lid and Chrome's reason among them, and a step that runs gets none. A
/// reason a held step names gets no second line from the host's scan.
#[test]
fn each_reason_that_holds_a_step_needs_action_with_how_long_it_waited() {
    let alert = WaitReason::SystemAlert {
        front: alert("UserNotificationCenter", 812),
        behind: vec![alert("UserNotificationCenter", 900)],
    };
    let locks = [
        held_lock(
            Lane::MAC,
            "m2:mac-1",
            "shots",
            Some(Wait::on(&host("m2"), vec![WaitReason::LidClosed])),
        ),
        held_lock(
            Lane::ANDROID,
            "m1:app-2",
            crate::host_chrome::STEP,
            Some(Wait::on(
                &host("m1"),
                vec![WaitReason::ChromeCannotStart {
                    why: "no address in 120 seconds".to_string(),
                }],
            )),
        ),
        held_lock(
            Lane::MAC,
            "m1:mac-2",
            "test UITests",
            Some(Wait::on(&host("m1"), vec![alert])),
        ),
        held_lock(Lane::MAC, "m3:mac-3", "macos", None),
    ];
    let scans = [(
        host("m1"),
        Ok(scan(Ok(Some(display(&[("front_app", ALERT)]))))),
    )];
    assert!(
        findings(&scans, &locks).is_empty(),
        "the alert of m1's scan is the one that holds its step"
    );
    let found = held_findings(&locks);
    let lines: Vec<String> = found.iter().map(|advice| advice.line()).collect();
    assert_eq!(
        lines,
        [
            "host m2 cannot run steps that open windows: its lid is closed and it lists no other display; the mac app build of bae has waited 7 minutes on checkout m2:mac-1 to run step shots. builds holds each step that needs windows on host m2 until it ends, unless another host that can show windows has room for it. Open the lid of host m2, or attach a display to it.",
            "host m1 cannot run steps that open windows: Chrome cannot start there, since the window server does not answer: no address in 120 seconds; the android app build of bae has waited 7 minutes on checkout m1:app-2 to run step start Chrome. builds holds each step that needs windows on host m1 until it ends, unless another host that can show windows has room for it. The build goes on once the window server on host m1 answers.",
            "host m1 cannot run steps that open windows: the system alert UserNotificationCenter (pid 812) is in front of every app, and these run behind it: UserNotificationCenter (pid 900); the mac app build of bae has waited 7 minutes on checkout m1:mac-2 to run step test UITests. builds holds each step that needs windows on host m1 until it ends, unless another host that can show windows has room for it. Answer or close the alerts on host m1, or end every one, and any that follow, with `builds host alerts end m1`",
        ]
    );
}

/// The lane holds the step while the host gives a reason, names each new
/// reason once, blocks on the host between readings, and goes on once the
/// host gives none.
#[test]
fn the_lane_holds_a_step_while_the_host_gives_a_reason_the_person_fixes() {
    let alert = WaitReason::SystemAlert {
        front: alert("SecurityAgent", 90),
        behind: vec![],
    };
    let readings = RefCell::new(
        vec![
            Ok(vec![WaitReason::ScreenLocked]),
            Ok(vec![WaitReason::ScreenLocked]),
            Ok(vec![alert.clone()]),
            Ok(vec![WaitReason::LidClosed]),
            Ok(vec![]),
        ]
        .into_iter(),
    );
    let said = RefCell::new(Vec::new());
    let recorded = RefCell::new(Vec::new());
    let waits = Cell::new(0);
    let ready = wait_until_ready_or_leave(
        &host("m1"),
        &|| readings.borrow_mut().next().unwrap(),
        &|| Ok(None),
        &|_| Ok(()),
        &|words| said.borrow_mut().push(words.to_string()),
        &|holds| {
            recorded.borrow_mut().push(holds);
            Ok(())
        },
        &|| {
            waits.set(waits.get() + 1);
            Ok(Ran::Finished)
        },
    )
    .unwrap();
    assert_eq!(ready, Outcome::Shows);
    assert_eq!(waits.get(), 4);
    let recorded = recorded.into_inner();
    let since = recorded[0].as_ref().unwrap().since;
    assert_eq!(
        recorded,
        [
            Some(Hold {
                what: Wait::on(&host("m1"), vec![WaitReason::ScreenLocked]),
                since
            }),
            Some(Hold {
                what: Wait::on(&host("m1"), vec![alert.clone()]),
                since
            }),
            Some(Hold {
                what: Wait::on(&host("m1"), vec![WaitReason::LidClosed]),
                since
            }),
            None,
        ],
        "each new reason replaces the hold's record, which keeps when it began"
    );
    assert_eq!(
        said.into_inner(),
        [
            "waiting for host m1 to show windows, since its screen is locked; fix it on that Mac",
            "waiting for host m1 to show windows, since the system alert SecurityAgent (pid 90) is in front of every app; fix it on that Mac",
            "waiting for host m1 to show windows, since its lid is closed and it lists no other display; fix it on that Mac",
            "host m1 shows windows again",
        ]
    );
}

#[test]
fn a_host_that_can_show_windows_holds_nothing() {
    let said = RefCell::new(Vec::new());
    let ready = wait_until_ready_or_leave(
        &host("m1"),
        &|| Ok(Vec::new()),
        &|| Ok(None),
        &|_| Ok(()),
        &|words| said.borrow_mut().push(words.to_string()),
        &|_| panic!("no hold"),
        &|| panic!("no wait"),
    )
    .unwrap();
    assert_eq!(ready, Outcome::Shows);
    assert!(said.borrow().is_empty());
}

/// A takeover that stops the build ends the hold, and a host that cannot say
/// fails it.
#[test]
fn a_takeover_ends_the_hold_and_a_failed_reading_fails_it() {
    let locked = || Ok(vec![WaitReason::ScreenLocked]);
    let m1 = host("m1");
    assert_eq!(
        wait_until_ready_or_leave(
            &m1,
            &locked,
            &|| Ok(None),
            &|_| Ok(()),
            &|_| {},
            &|_| Ok(()),
            &|| Ok(Ran::Stopped)
        )
        .unwrap(),
        Outcome::Stopped
    );
    let error = wait_until_ready_or_leave(
        &m1,
        &|| Err("ssh failed".to_string()),
        &|| Ok(None),
        &|_| Ok(()),
        &|_| {},
        &|_| Ok(()),
        &|| Ok(Ran::Finished),
    )
    .unwrap_err();
    assert!(error.text().contains("ssh failed"));
}

/// A waiter that a signal ended exits 143. That is no failure of the build:
/// the lane reads the display again, as after a normal return. Any other exit
/// of the waiter fails the build.
#[test]
fn a_waiter_that_a_signal_ended_makes_the_lane_read_the_display_again() {
    let readings = RefCell::new(
        vec![
            Ok(vec![WaitReason::ScreenLocked]),
            Ok(vec![WaitReason::ScreenLocked]),
            Ok(vec![]),
        ]
        .into_iter(),
    );
    let waits = RefCell::new(vec![Err(Fail::Exit(143)), Ok(Ran::Finished)].into_iter());
    let said = RefCell::new(Vec::new());
    let ready = wait_until_ready_or_leave(
        &host("m1"),
        &|| readings.borrow_mut().next().unwrap(),
        &|| Ok(None),
        &|_| Ok(()),
        &|words| said.borrow_mut().push(words.to_string()),
        &|_| Ok(()),
        &|| waits.borrow_mut().next().unwrap(),
    )
    .unwrap();
    assert_eq!(ready, Outcome::Shows);
    assert_eq!(waits.borrow().len(), 0);
    assert!(
        said.borrow()
            .iter()
            .any(|words| words.contains("host m1") && words.contains("exit 143")),
        "{said:?}"
    );

    let locked = || Ok(vec![WaitReason::ScreenLocked]);
    let error = wait_until_ready_or_leave(
        &host("m1"),
        &locked,
        &|| Ok(None),
        &|_| Ok(()),
        &|_| {},
        &|_| Ok(()),
        &|| Err(Fail::Exit(255)),
    )
    .unwrap_err();
    assert!(matches!(error, Fail::Exit(255)));
}

/// A scratch with stand-ins for the programs the wait script runs: `sleep`,
/// on PATH, writes the pid of its first run to the FIFO `sleep.pid` and then
/// sleeps; the stand-in system's `ioreg` reports the screen locked for its
/// first <locked_readings> calls and unlocked after, and its lsappinfo names
/// Terminal.
fn host_programs(scratch: &Scratch, locked_readings: u32) {
    let dir = scratch.dir.as_path();
    crate::testing::fifo(&dir.join("sleep.pid"));
    scratch.script(
        "sleep",
        &format!(
            "[ -e {d}/slept ] || {{ touch {d}/slept; echo $$ > {d}/sleep.pid; }}\nexec /bin/sleep \"$@\"",
            d = dir.display()
        ),
    );
    scratch.stand_in(
        "automationmodetool",
        "echo 'This device DOES NOT REQUIRE user authentication to enable Automation Mode.'",
    );
    scratch.stand_in(
        "ioreg",
        &format!(
            "case \"$*\" in *AppleClamshellState*) echo '\"AppleClamshellState\" = No'; exit;; esac\nn=$(cat {d}/readings 2>/dev/null || echo 0)\necho $((n + 1)) > {d}/readings\nif [ \"$n\" -lt {locked_readings} ]; then echo '\"IOConsoleLocked\" = Yes'; else echo '\"IOConsoleLocked\" = No'; fi",
            d = dir.display()
        ),
    );
    scratch.stand_in("lsappinfo", r#"echo '"LSDisplayName"="Terminal" "pid"=1'"#);
    scratch.stand_in("osascript", "exit 0");
    scratch.stand_in("pgrep", "exit 1");
}

/// The lane's reading of the scratch's stand-in host (`host_programs`),
/// which says the screen is locked.
fn locked_reading(scratch: &Scratch) -> Reading {
    let reading = read(&scratch.ssh(), &Host::local()).unwrap();
    assert!(reading.display.locked);
    reading
}

/// <script> run by the scratch's stand-in system's `sh`, with the scratch's
/// `sleep` first on its path.
fn run_script(scratch: &Scratch, script: &str) -> std::process::Child {
    let path = format!("{}:/usr/bin:/bin", scratch.dir.display());
    scratch
        .system()
        .sh(script)
        .env("PATH", path)
        .spawn()
        .unwrap()
}

/// Waits for the kernel to report that <pid> exited; fails after ten seconds.
#[cfg(target_os = "macos")]
fn exits(pid: i32) -> std::io::Result<()> {
    crate::procs::exit_after(pid, || Ok(()))
}

/// The pid that the file <name> of <dir> holds.
fn pid_in(dir: &std::path::Path, name: &str) -> i32 {
    std::fs::read_to_string(dir.join(name))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// The wait reads the display while it waits, so it returns once the
/// reading differs from the lane's, with no notification of any kind.
#[test]
fn the_wait_ends_once_the_reading_changes() {
    let scratch = Scratch::new("display-wait");
    let dir = scratch.dir.as_path();
    host_programs(&scratch, 3);
    let mut waiter = run_script(&scratch, &wait_script(1, &locked_reading(&scratch)));
    pid_in(dir, "sleep.pid");
    let status =
        wait_timeout::ChildExt::wait_timeout(&mut waiter, std::time::Duration::from_secs(30))
            .unwrap();
    let Some(status) = status else {
        waiter.kill().unwrap();
        panic!("the wait never ended");
    };
    assert!(status.success());
}

/// A signal to the script ends it with exit 143 and takes its sleep with it.
#[cfg(target_os = "macos")]
#[test]
fn a_signal_to_the_wait_stops_its_sleep() {
    let scratch = Scratch::new("display-wait");
    let dir = scratch.dir.as_path();
    host_programs(&scratch, u32::MAX);
    let mut waiter = run_script(&scratch, &wait_script(1000, &locked_reading(&scratch)));
    let sleeper = pid_in(dir, "sleep.pid");
    unsafe { libc::kill(waiter.id() as i32, libc::SIGTERM) };
    assert_eq!(waiter.wait().unwrap().code(), Some(143));
    exits(sleeper).unwrap();
}

/// A wait whose connection ended, so its parent is gone, ends with its sleep
/// instead of waiting for the display for days.
#[cfg(target_os = "macos")]
#[test]
fn a_wait_whose_parent_is_gone_ends_with_its_sleep() {
    let scratch = Scratch::new("display-wait");
    let dir = scratch.dir.as_path();
    host_programs(&scratch, u32::MAX);
    let script_file = dir.join("wait.sh");
    std::fs::write(
        &script_file,
        scratch
            .system()
            .script(&wait_script(3, &locked_reading(&scratch))),
    )
    .unwrap();
    // The outer shell starts the wait, learns from the FIFO that its sleep
    // runs, and exits.
    let outer = format!(
        "sh {f} & echo $! > {d}/waiter.pid; cat {d}/sleep.pid > {d}/sleep.txt",
        f = script_file.display(),
        d = dir.display()
    );
    run_script(&scratch, &outer).wait().unwrap();
    exits(pid_in(dir, "waiter.pid")).unwrap();
    exits(pid_in(dir, "sleep.txt")).unwrap();
}

/// The login_dialogs line names each window with its size and place; an
/// osascript that fails fails the reading instead of reporting no dialog.
#[test]
fn the_login_dialogs_line_reads_windows_and_a_failed_osascript_fails_it() {
    assert_eq!(parse_login_dialogs("").unwrap(), []);
    assert_eq!(
        parse_login_dialogs("392x458+261+433 10x20+-5+0").unwrap(),
        [
            LoginDialog {
                width: 392,
                height: 458,
                x: 261,
                y: 433
            },
            LoginDialog {
                width: 10,
                height: 20,
                x: -5,
                y: 0
            },
        ]
    );
    assert!(
        parse_login_dialogs("392x458")
            .unwrap_err()
            .contains("392x458")
    );
    assert!(
        parse_login_dialogs("failed: no osascript")
            .unwrap_err()
            .contains("osascript said")
    );
    assert_eq!(
        WaitReason::LoginWindowDialog {
            dialog: LoginDialog {
                width: 392,
                height: 458,
                x: 261,
                y: 433
            }
        }
        .words(),
        "a dialog of loginwindow (392 x 458 points at 261, 433) covers the apps"
    );
}

/// A host whose Automation Mode asks for a password gives a reason only to a
/// step that drives the UI, and a reading that says nothing of Automation
/// Mode is no reading.
#[test]
fn a_reading_gives_a_reason_for_a_password_only_to_a_step_that_drives_the_ui() {
    let asks = display(&[(
        "ui_automation",
        "This device REQUIRES user authentication. ",
    )]);
    assert!(!asks.automation);
    assert_eq!(asks.reasons(Windows::default()), []);
    assert_eq!(
        asks.reasons(Windows {
            drives_ui: true,
            ..Windows::default()
        }),
        [WaitReason::AutomationNeedsPassword]
    );
    let text = reading(&[]).replace("ui_automation", "ui_other");
    assert!(parse(&text).unwrap_err().contains("no ui_automation line"));
    let failed = reading(&[("ui_automation", "failed: sh: automationmodetool: not found")]);
    assert!(
        parse(&failed)
            .unwrap_err()
            .contains("automationmodetool said")
    );
}

/// A hold ends when another host can run the step: the build says where it
/// goes, records no hold, and gives the dialog's notification no reading of
/// the host it leaves.
#[test]
fn a_hold_ends_when_another_host_can_run_the_step() {
    let said = RefCell::new(Vec::new());
    let recorded = RefCell::new(Vec::new());
    let watched = Cell::new(0);
    let leaves = Cell::new(false);
    let ended = wait_until_ready_or_leave(
        &host("m1"),
        &|| Ok(vec![WaitReason::ScreenLocked]),
        &|| Ok(leaves.replace(true).then(|| "going to m2".to_string())),
        &|_| {
            watched.set(watched.get() + 1);
            Ok(())
        },
        &|words| said.borrow_mut().push(words.to_string()),
        &|holds| {
            recorded.borrow_mut().push(holds);
            Ok(())
        },
        &|| Ok(Ran::Finished),
    )
    .unwrap();
    assert_eq!(ended, Outcome::Leaves("going to m2".to_string()));
    assert_eq!(watched.get(), 1, "only the reading the build stayed for");
    let recorded = recorded.into_inner();
    assert_eq!(recorded.len(), 2);
    assert!(recorded[0].is_some() && recorded[1].is_none());
    assert_eq!(
        said.into_inner(),
        [
            "waiting for host m1 to show windows, since its screen is locked; fix it on that Mac",
            "going to m2"
        ],
        "a hold that ends in a move does not say the host shows windows again"
    );
}
