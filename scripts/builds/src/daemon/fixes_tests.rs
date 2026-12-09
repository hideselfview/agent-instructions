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

/// A daemon that restarts inside the 5 minutes after a run waits out the
/// rest of them, and one that restarts after them, or finds no run, runs
/// at once.
#[test]
fn a_restart_inside_the_5_minutes_waits_for_the_rest() {
    let scratch = crate::testing::Scratch::new("fixes-restart");
    let home = scratch.places().home.clone();
    assert_eq!(crate::fix_ran::read(&home).unwrap(), None);
    assert_eq!(first_wait(None, 1_000), Duration::ZERO);

    crate::fix_ran::write(&home, 1_000).unwrap();
    let ran = crate::fix_ran::read(&home).unwrap();
    assert_eq!(ran, Some(1_000));
    assert_eq!(first_wait(ran, 1_060), Duration::from_secs(240));
    assert_eq!(first_wait(ran, 1_300), Duration::ZERO);
    assert_eq!(first_wait(ran, 5_000), Duration::ZERO);
    // A clock that went back never waits past one `EVERY`.
    assert_eq!(first_wait(ran, 0), EVERY);
}
