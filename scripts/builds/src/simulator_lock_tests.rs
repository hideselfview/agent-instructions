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
