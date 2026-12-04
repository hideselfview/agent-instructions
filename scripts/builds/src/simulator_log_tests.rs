use super::*;
use crate::testing::Scratch;

fn device(udid: &str, name: &str, booted: bool) -> Device {
    Device {
        udid: udid.to_string(),
        name: name.to_string(),
        device_type: "com.apple.CoreSimulator.SimDeviceType.iPhone-17".to_string(),
        runtime: "com.apple.CoreSimulator.SimRuntime.iOS-27-2".to_string(),
        booted,
    }
}

/// The lines of <host>'s log, each without its time.
fn lines(places: &Places, host: &str) -> Vec<String> {
    std::fs::read_to_string(places.app_simulator_log_file(host))
        .unwrap()
        .lines()
        .map(|line| {
            let (_day, rest) = line.split_once(' ').unwrap();
            let (_time, rest) = rest.split_once(' ').unwrap();
            rest.to_string()
        })
        .collect()
}

/// The time <seconds> after the first reading of a test.
fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000 + seconds)
}

#[test]
fn a_device_another_process_shut_down_is_logged_with_the_run_that_leased_it() {
    let scratch = Scratch::new("simulator-log-outside");
    let places = scratch.places();
    let log = Log::new(&places, "m1", "the builds daemon");
    log.saw(
        &[
            device("A1", "builds-1", true),
            device("A2", "builds-2", false),
            device("MINE", "iPhone 17", true),
        ],
        at(0),
    )
    .unwrap();
    let _lease = crate::simulator_lock::try_take(
        &places,
        "m1",
        "builds-1",
        "bae's ios-1, step shots",
        crate::host_lock::Descriptor::Inherited,
    )
    .unwrap()
    .unwrap();
    // xcodebuild shuts builds-1 down; the person's own device changes too,
    // and builds leaves it alone.
    log.saw(
        &[
            device("A1", "builds-1", false),
            device("A2", "builds-2", false),
            device("MINE", "iPhone 17", false),
        ],
        at(5),
    )
    .unwrap();
    let said = lines(&places, "m1");
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(
        said[0],
        "m1: builds began to watch its simulator devices: builds-1 (A1) booted, builds-2 (A2) shut down"
    );
    assert!(
        said[1].starts_with("m1 builds-1 (A1): another process, such as xcodebuild, shut it down: builds found it shut down at "),
        "{}",
        said[1]
    );
    assert!(
        said[1].ends_with("; bae's ios-1, step shots leased it"),
        "{}",
        said[1]
    );
    // The same states again write nothing.
    log.saw(
        &[
            device("A1", "builds-1", false),
            device("A2", "builds-2", false),
        ],
        at(10),
    )
    .unwrap();
    assert_eq!(lines(&places, "m1").len(), 2);
}

#[test]
fn builds_own_change_is_logged_with_its_reason_and_never_as_another_process() {
    let scratch = Scratch::new("simulator-log-own");
    let places = scratch.places();
    let daemon = Log::new(&places, "m1", "the builds daemon");
    daemon
        .saw(&[device("A1", "builds-1", false)], SystemTime::now())
        .unwrap();
    // The daemon reads the devices before the step boots builds-1, and
    // compares after the boot: the reading is older than the boot.
    let read_before = SystemTime::now();
    let step = Log::new(&places, "m1", "bae's ios-1, step shots");
    step.change(
        Change::Boot,
        ("builds-1", "A1"),
        "the run leased it and found it shut down",
        || Ok(()),
    )
    .unwrap();
    daemon
        .saw(&[device("A1", "builds-1", false)], read_before)
        .unwrap();
    // A step that marks a device it changes keeps the daemon off it.
    let during = std::cell::Cell::new(0);
    step.change(Change::ShutDown, ("builds-1", "A1"), "a test asks", || {
        daemon
            .saw(&[device("A1", "builds-1", false)], SystemTime::now())
            .unwrap();
        during.set(lines(&places, "m1").len());
        Ok(())
    })
    .unwrap();
    let error = step
        .change(Change::Boot, ("builds-1", "A1"), "a test asks", || {
            crate::fail!("simctl failed")
        })
        .unwrap_err();
    assert_eq!(error.text(), "simctl failed");
    let said = lines(&places, "m1");
    assert_eq!(during.get(), 2, "{said:?}");
    assert_eq!(said.len(), 4, "{said:?}");
    let pid = std::process::id();
    assert_eq!(
        said[1],
        format!(
            "m1 builds-1 (A1): builds booted it for bae's ios-1, step shots (process {pid}), because the run leased it and found it shut down"
        )
    );
    assert_eq!(
        said[2],
        format!(
            "m1 builds-1 (A1): builds shut it down for bae's ios-1, step shots (process {pid}), because a test asks"
        )
    );
    assert_eq!(
        said[3],
        format!(
            "m1 builds-1: builds tried to boot it for bae's ios-1, step shots (process {pid}), because a test asks, and failed: simctl failed"
        )
    );
}

#[test]
fn a_device_that_appears_or_goes_is_logged_as_created_or_deleted() {
    let scratch = Scratch::new("simulator-log-appear");
    let places = scratch.places();
    let log = Log::new(&places, "m1", "the builds daemon");
    log.saw(&[device("A1", "builds-1", true)], at(0)).unwrap();
    log.saw(&[device("B2", "builds-2", true)], at(5)).unwrap();
    let said = lines(&places, "m1");
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(
        said[1].starts_with("m1 builds-1 (A1): another process, such as xcodebuild, shut it down and deleted it: builds found it gone at "),
        "{}",
        said[1]
    );
    assert!(
        said[2].starts_with("m1 builds-2 (B2): another process, such as xcodebuild, created it and booted it: builds found it booted at "),
        "{}",
        said[2]
    );
    assert!(said[2].ends_with("; no run leased it"), "{}", said[2]);
}

#[test]
fn boots_and_shutdowns_are_read_from_a_log_and_nothing_else() {
    let text = "\
2026-12-04 02:49:59 m1: builds began to watch its simulator devices: builds-1 (A1) booted
2026-12-04 12:29:06 local builds-1 (A1): builds booted it for bae's ios-1, because the run found it shut down
2026-12-04 12:35:38 local builds-1 (A1): builds shut it down for the builds daemon (process 1), because x
2026-12-04 12:36:00 local builds-1 (A1): builds created it for bae's ios-1, because x
2026-12-04 12:37:00 local builds-2: builds tried to boot it for bae's ios-1, because x, and failed: no
2026-12-04 12:38:00 local builds-2 (A2): another process, such as xcodebuild, shut it down and booted it: builds found it booted at 2026-12-04 12:38:00
";
    let changes = state_changes(text);
    let at = |time: &str| crate::text::local_second_epoch(time).unwrap();
    assert_eq!(
        changes,
        vec![
            at("2026-12-04 12:29:06"),
            at("2026-12-04 12:35:38"),
            at("2026-12-04 12:38:00"),
            at("2026-12-04 12:38:00"),
        ]
    );
}
