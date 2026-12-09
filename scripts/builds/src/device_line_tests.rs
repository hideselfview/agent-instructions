use super::*;

const SECOND: u128 = 1_000_000_000;

fn rule() -> Rule {
    Rule::named("devices-2+device-wait-60s+device-idle-600s").unwrap()
}

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

#[test]
fn an_empty_line_waits_zero() {
    assert_eq!(total_wait([], 100 * SECOND), Duration::ZERO);
}

#[test]
fn the_waits_of_several_jobs_add_up() {
    let now = 100 * SECOND;
    assert_eq!(total_wait([now - 40 * SECOND], now), seconds(40));
    assert_eq!(
        total_wait([now - 40 * SECOND, now - 25 * SECOND, now], now),
        seconds(65)
    );
}

#[test]
fn a_job_that_joined_after_now_waited_zero() {
    assert_eq!(total_wait([200 * SECOND], 100 * SECOND), Duration::ZERO);
}

#[test]
fn several_waiters_boot_a_second_device_that_one_waiter_would_not() {
    let rule = rule();
    let now = 1000 * SECOND;
    let one = total_wait([now - 40 * SECOND], now);
    let three = total_wait([now - 40 * SECOND; 3], now);
    assert!(!another_boots(1, one, &rule), "one waiter, 40 s of 60");
    assert!(another_boots(1, three, &rule), "three waiters, 120 s");
}

#[test]
fn the_threshold_boots_a_second_device_when_it_is_reached_exactly() {
    let rule = rule();
    assert!(!another_boots(1, seconds(59), &rule));
    assert!(another_boots(1, seconds(60), &rule));
}

#[test]
fn an_empty_line_boots_no_second_device() {
    assert!(!another_boots(1, Duration::ZERO, &rule()));
}

#[test]
fn a_host_with_no_device_booted_boots_one_for_the_first_waiter() {
    assert!(another_boots(0, Duration::ZERO, &rule()));
}

#[test]
fn no_device_boots_past_the_rules_maximum() {
    let rule = rule();
    assert!(!another_boots(2, seconds(10_000), &rule));
    let one = Rule::named("devices-1").unwrap();
    assert!(!another_boots(1, seconds(10_000), &one));
}

#[test]
fn the_wait_for_the_threshold_shrinks_as_more_jobs_wait() {
    let rule = rule();
    assert_eq!(
        threshold_in(1, (1, seconds(40)), &rule).map(|left| left.as_secs()),
        Some(20)
    );
    assert_eq!(
        threshold_in(1, (4, seconds(40)), &rule).map(|left| left.as_secs()),
        Some(5)
    );
    assert_eq!(threshold_in(1, (0, Duration::ZERO), &rule), None);
    assert_eq!(threshold_in(2, (3, seconds(1)), &rule), None);
}

#[test]
fn a_second_device_shuts_down_once_it_has_idled_for_the_rules_time() {
    let rule = rule();
    let idle = [(1, Some(seconds(100))), (2, Some(seconds(599)))];
    assert_eq!(
        idle_to_shut_down(2, &idle, (1, rule.device_idle)),
        Vec::<usize>::new()
    );
    let idle = [(1, Some(seconds(100))), (2, Some(seconds(600)))];
    assert_eq!(idle_to_shut_down(2, &idle, (1, rule.device_idle)), [2]);
}

#[test]
fn the_last_booted_device_never_shuts_down() {
    let rule = rule();
    assert_eq!(
        idle_to_shut_down(1, &[(1, Some(seconds(100_000)))], (1, rule.device_idle)),
        Vec::<usize>::new()
    );
    assert_eq!(
        idle_to_shut_down(2, &[(1, None), (2, None)], (1, rule.device_idle)),
        [2],
        "two idle devices leave the lowest booted"
    );
    assert_eq!(
        idle_to_shut_down(2, &[(2, Some(seconds(100_000)))], (1, rule.device_idle)),
        [2],
        "builds-1 is leased, so only builds-2 is a candidate, and one stays"
    );
}

#[test]
fn a_leased_device_counts_as_booted_for_the_one_that_stays() {
    // builds-1 is leased and not a candidate; builds-2 is idle: one stays.
    let rule = rule();
    assert_eq!(
        idle_to_shut_down(2, &[(2, Some(seconds(900)))], (1, rule.device_idle)),
        [2]
    );
    // Only one device booted, and it is idle: it stays.
    assert_eq!(
        idle_to_shut_down(1, &[(2, Some(seconds(900)))], (1, rule.device_idle)),
        Vec::<usize>::new()
    );
}

#[test]
fn a_host_that_keeps_no_device_shuts_every_free_one_down_at_once() {
    let idle = [(1, Some(Duration::ZERO)), (2, None)];
    assert_eq!(idle_to_shut_down(2, &idle, (0, Duration::ZERO)), [2, 1]);
}
