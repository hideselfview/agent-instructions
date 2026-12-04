use super::*;
use crate::testing::Scratch;

/// A run's lease records its end in its lock file, and a lock is idle once
/// it has stayed unused for the idle time; a lease that only looked at the
/// device keeps the time of its last use.
#[test]
fn a_lock_is_idle_after_the_idle_time_since_its_last_use() {
    let scratch = Scratch::new("simulator-lock-idle");
    let places = scratch.places();
    let run = (
        crate::host_lock::Descriptor::Inherited,
        crate::host_lock::Release::Used,
    );
    let lease = try_take(&places, "m1", "builds-1", "a step", run)
        .unwrap()
        .unwrap();
    assert!(
        try_take(&places, "m1", "builds-1", "another", run)
            .unwrap()
            .is_err()
    );
    let before = std::time::SystemTime::now();
    drop(lease);
    let looked = (
        crate::host_lock::Descriptor::Closed,
        crate::host_lock::Release::Looked,
    );
    let look = try_take(&places, "m1", "builds-1", "the stop", looked)
        .unwrap()
        .unwrap();
    let since = look.last_used().unwrap();
    assert!(since >= before - std::time::Duration::from_secs(1));
    drop(look);
    let again = try_take(&places, "m1", "builds-1", "the stop", looked)
        .unwrap()
        .unwrap();
    assert_eq!(again.last_used().unwrap(), since);
    let idle = crate::host_lock::IDLE;
    assert!(!crate::host_lock::is_idle(
        since,
        since + idle - std::time::Duration::from_secs(1),
        idle
    ));
    assert!(crate::host_lock::is_idle(since, since + idle, idle));
}

/// Of two booted devices unleased for 11 minutes, the one released last
/// stays until an hour has passed since its release; with a booted device
/// leased, neither stays.
#[test]
fn the_last_booted_device_stays_for_an_hour_and_the_others_do_not() {
    let minutes = |count: u64| std::time::Duration::from_secs(count * 60);
    let start = std::time::SystemTime::UNIX_EPOCH + minutes(10_000);
    let warm = [
        ("builds-1".to_string(), start),
        ("builds-2".to_string(), start + minutes(1)),
    ];
    assert_eq!(
        kept_for_the_hour(&warm, false, start + minutes(12)),
        Some("builds-2")
    );
    assert_eq!(
        kept_for_the_hour(&warm, false, start + minutes(1 + 59)),
        Some("builds-2")
    );
    assert_eq!(
        kept_for_the_hour(&warm, false, start + minutes(1 + 60)),
        None
    );
    assert_eq!(kept_for_the_hour(&warm, true, start + minutes(12)), None);
}

/// The stop shuts down each device unleased for the idle time but the one
/// kept for the hour, and leaves as many booted devices as simulator steps
/// wait for, counting the devices that stay anyway, then the idle ones
/// released last.
#[test]
fn the_stop_leaves_a_booted_device_for_each_step_that_waits() {
    let minutes = |count: u64| std::time::Duration::from_secs(count * 60);
    let start = std::time::SystemTime::UNIX_EPOCH + minutes(10_000);
    let warm = [
        ("builds-1".to_string(), start),
        ("builds-2".to_string(), start + minutes(1)),
        ("builds-3".to_string(), start + minutes(2)),
        ("builds-4".to_string(), start + minutes(20)),
    ];
    let now = start + minutes(25);
    assert_eq!(
        to_stop(&warm, true, 0, now),
        ["builds-3", "builds-2", "builds-1"]
    );
    assert_eq!(
        to_stop(&warm, true, 1, now),
        ["builds-3", "builds-2", "builds-1"],
        "builds-4, not idle yet, takes the waiting step"
    );
    assert_eq!(to_stop(&warm, true, 3, now), ["builds-1"]);
    let later = start + minutes(35);
    assert_eq!(
        to_stop(&warm, false, 0, later),
        ["builds-3", "builds-2", "builds-1"],
        "builds-4, released last, stays for the hour"
    );
}
