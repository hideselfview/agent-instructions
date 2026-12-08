use super::*;

#[test]
fn the_stop_leaves_a_booted_device_for_each_build_that_will_use_one() {
    let warm = ["builds-1", "builds-2", "builds-3"].map(str::to_string);
    assert_eq!(to_stop(&warm, 0, 1), ["builds-2", "builds-3"]);
    assert_eq!(to_stop(&warm, 0, 3), Vec::<&str>::new());
}

#[test]
fn a_leased_device_serves_a_build_that_will_use_one() {
    let warm = ["builds-2", "builds-3"].map(str::to_string);
    assert_eq!(to_stop(&warm, 1, 2), ["builds-3"]);
}

#[test]
fn with_no_build_to_use_them_every_free_device_stops() {
    let warm = ["builds-1"].map(str::to_string);
    assert_eq!(to_stop(&warm, 2, 0), ["builds-1"]);
}

#[test]
fn this_mac_keeps_its_devices_booted_and_another_host_stops_its_idle_ones() {
    assert!(!stops_idle_devices(crate::host::LOCAL));
    assert!(stops_idle_devices("m1"));
}

/// A run's lease marks the device's last use as it starts and as it ends,
/// and a look leaves that mark as it was.
#[test]
fn a_runs_lease_marks_the_devices_last_use_and_a_look_does_not() {
    let scratch = crate::testing::Scratch::new("simulator-idle-since");
    let places = scratch.places();
    let since = |places: &Places| idle_since(places, "local", "builds-1").unwrap();
    assert_eq!(since(&places), None, "no run has leased it");
    let take = |lease_for| {
        try_take(&places, "local", "builds-1", "a test", lease_for)
            .unwrap()
            .unwrap()
    };
    let before = std::time::SystemTime::now();
    let run = take(LeaseFor::Run);
    let started = since(&places).unwrap();
    assert!(started >= before, "the run's start marks it");
    drop(run);
    let ended = since(&places).unwrap();
    assert!(ended >= started, "the run's end marks it");
    drop(take(LeaseFor::Look));
    assert_eq!(since(&places), Some(ended), "a look leaves the mark");
}

/// What a host answers a stop: its devices, builds-1 booted and builds-2
/// booted or not, and no daemon of builds. Records each command it ran.
fn host(second_booted: bool, ran: &mut Vec<String>) -> impl FnMut(&str, &str) -> Result<String> {
    let second = if second_booted { "Booted" } else { "Shutdown" };
    let devices = format!(
        r#"{{"devices": {{"rt": [
            {{"udid": "A1", "name": "builds-1", "deviceTypeIdentifier": "phone", "state": "Booted"}},
            {{"udid": "A2", "name": "builds-2", "deviceTypeIdentifier": "phone", "state": "{second}"}}]}}}}"#
    );
    move |script: &str, what: &str| {
        ran.push(script.to_string());
        Ok(if what.contains("simulator devices") {
            devices.clone()
        } else {
            String::new()
        })
    }
}

/// With no more of builds' devices booted than builds will use, and no
/// daemon of builds running, the stop holds nothing: a hold changes the
/// ledger, which wakes every job that waits.
#[test]
fn a_stop_with_nothing_to_stop_holds_nothing() {
    let scratch = crate::testing::Scratch::new("simulator-stop-nothing");
    let places = scratch.places();
    let mut ran = Vec::new();
    let mut run = host(false, &mut ran);
    stop_unused_devices(&places, "m1", (1, 0), true, &mut run).unwrap();
    stop_unused_daemons(&places, "m1", &mut run).unwrap();
    drop(run);
    assert!(
        !crate::reservations::dir_of(&places).exists(),
        "the stop wrote to the ledger"
    );
    assert!(
        !ran.iter().any(|script| script.contains("shutdown")),
        "{ran:?}"
    );
}

/// This Mac keeps the first devices its rule names booted: the round boots a
/// shut down one among them, shuts none down, and boots none past them.
#[test]
fn a_device_found_shut_down_among_the_kept_ones_boots_and_none_shuts_down() {
    let scratch = crate::testing::Scratch::new("simulator-keep-booted");
    let places = scratch.places();
    let mut ran = Vec::new();
    stop_unused_devices(&places, "local", (0, 2), false, &mut host(false, &mut ran)).unwrap();
    assert!(
        ran.iter().any(|script| script.contains("bootstatus 'A2'")),
        "builds-2 is among the 2 kept: {ran:?}"
    );
    assert!(
        !ran.iter().any(|script| script.contains("shutdown")),
        "{ran:?}"
    );
    let mut ran = Vec::new();
    stop_unused_devices(&places, "local", (0, 1), false, &mut host(false, &mut ran)).unwrap();
    assert!(
        !ran.iter().any(|script| script.contains("bootstatus")),
        "builds-2 is past the 1 kept: {ran:?}"
    );
    let mut ran = Vec::new();
    stop_unused_devices(&places, "local", (0, 3), false, &mut host(true, &mut ran)).unwrap();
    assert!(
        !ran.iter().any(|script| script.contains("bootstatus")),
        "both devices are booted: {ran:?}"
    );
}

/// A device booted past the ones builds will use is held and shut down.
#[test]
fn a_stop_holds_and_shuts_down_a_device_past_the_ones_builds_will_use() {
    let scratch = crate::testing::Scratch::new("simulator-stop-one");
    let places = scratch.places();
    let mut ran = Vec::new();
    stop_unused_devices(&places, "m1", (1, 0), true, &mut host(true, &mut ran)).unwrap();
    assert!(crate::reservations::dir_of(&places).exists());
    assert!(
        ran.iter()
            .any(|script| script == "xcrun simctl shutdown 'A2'"),
        "{ran:?}"
    );
}
