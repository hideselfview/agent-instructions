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
