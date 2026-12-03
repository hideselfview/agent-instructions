use super::*;
use crate::host::tests::fake_ssh;
use crate::testing::Scratch;

#[test]
fn a_host_row_says_the_hosts_load_and_a_host_that_does_not_answer_says_why() {
    let scratch = Scratch::new("daemon-hosts");
    let places = scratch.places();
    std::fs::create_dir_all(&places.home).unwrap();
    let file = host::hosts_file(&places);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "m1 user@m1 10\ngone unreachable 4\n").unwrap();
    let ssh = fake_ssh(&scratch, &scratch.dir.join("remote-home"));

    let rows = read(&places, &ssh).unwrap();
    let names: Vec<&str> = rows.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["m1", "gone"], "this Mac has its own card");
    assert!(rows[0].load.is_some() && rows[0].unreachable.is_none());
    assert!(rows[1].load.is_none());
    assert!(
        rows[1]
            .unreachable
            .as_deref()
            .is_some_and(|said| said.contains("Connection refused")),
        "{:?}",
        rows[1].unreachable
    );
}

#[test]
fn no_remote_host_means_no_rows() {
    let scratch = Scratch::new("daemon-hosts-empty");
    let places = scratch.places();
    let ssh = fake_ssh(&scratch, &scratch.dir.join("remote-home"));
    assert!(read(&places, &ssh).unwrap().is_empty());
}

/// A lease and a Gradle step record their end in their lock file, and a lock
/// is idle once it has stayed unused for the idle time.
#[test]
fn a_lock_is_idle_after_the_idle_time_since_its_last_release() {
    let scratch = Scratch::new("daemon-idle");
    let places = scratch.places();
    let lease = crate::simulator_lock::try_take(&places, "m1", "builds-1", "a step")
        .unwrap()
        .unwrap();
    assert!(
        crate::simulator_lock::free_since(&places, "m1", "builds-1")
            .unwrap()
            .is_none()
    );
    let before = std::time::SystemTime::now();
    drop(lease);
    let since = crate::simulator_lock::free_since(&places, "m1", "builds-1")
        .unwrap()
        .unwrap();
    assert!(since >= before - std::time::Duration::from_secs(1));
    assert!(!is_idle(
        since,
        since + IDLE - std::time::Duration::from_secs(1)
    ));
    assert!(is_idle(since, since + IDLE));
}

/// The stop script kills the daemons that carry a job's reservation id, not
/// the person's, and fails when `ps` fails.
#[test]
fn the_stop_script_kills_the_daemons_of_builds_and_fails_when_ps_fails() {
    let scratch = Scratch::new("daemon-idle-script");
    let run = |listing: &str, code: i32| {
        std::fs::create_dir_all(scratch.dir.join("bin")).unwrap();
        scratch.script("bin/ps", &format!("echo '{listing}'\nexit {code}"));
        std::process::Command::new("sh")
            .args(["-c", &stop_daemons_script()])
            .env(
                "PATH",
                format!("{}:/bin:/usr/bin", scratch.dir.join("bin").display()),
            )
            .status()
            .unwrap()
            .success()
    };
    let sleeper = || {
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap()
    };
    let (mut ours, mut theirs) = (sleeper(), sleeper());
    let listing = format!(
        "{} java GradleDaemon BUILDS_RESERVATION=7.1\n{} java GradleDaemon HOME=/x",
        ours.id(),
        theirs.id()
    );
    assert!(run(&listing, 0));
    assert!(ours.wait().unwrap().code().is_none());
    assert!(theirs.try_wait().unwrap().is_none());
    theirs.kill().unwrap();
    assert!(!run("", 1));
}
