use super::*;

fn shell(script: &str) -> Child {
    Command::new("/bin/sh")
        .args(["-c", script])
        .stdin(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn a_run_that_fails_or_runs_past_its_limit_fails() {
    finish(shell("exit 0"), Duration::from_secs(5)).unwrap();
    let failed = finish(shell("exit 3"), Duration::from_secs(5))
        .unwrap_err()
        .text();
    assert!(failed.contains("exit status: 3"), "{failed}");
    let past = finish(shell("exec sleep 5"), Duration::from_millis(50))
        .unwrap_err()
        .text();
    assert!(past.contains("ran past"), "{past}");
}

/// A daemon that restarts inside the 5 minutes after a report waits out the
/// rest of them, and one that restarts after them, or finds no report, runs
/// at once.
#[test]
fn a_restart_inside_the_5_minutes_waits_for_the_rest() {
    let scratch = crate::testing::Scratch::new("coordinators-restart");
    let home = scratch.places().home.clone();
    assert_eq!(crate::health_new::newest_sent_at(&home).unwrap(), None);
    assert_eq!(first_wait(None, 1_000), Duration::ZERO);

    crate::health_new::write_sent_at(&home, "older", 900).unwrap();
    crate::health_new::write_sent_at(&home, "newer", 1_000).unwrap();
    let sent = crate::health_new::newest_sent_at(&home).unwrap();
    assert_eq!(sent, Some(1_000));
    assert_eq!(first_wait(sent, 1_060), Duration::from_secs(240));
    assert_eq!(first_wait(sent, 1_300), Duration::ZERO);
    assert_eq!(first_wait(sent, 5_000), Duration::ZERO);
    // A clock that went back never waits past one `EVERY`.
    assert_eq!(first_wait(sent, 0), EVERY);
}
