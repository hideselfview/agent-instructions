use super::*;
use crate::testing::Scratch;
use std::sync::mpsc::channel;
use std::time::Duration;

#[test]
fn two_runs_at_once_on_one_host_lease_two_devices() {
    let scratch = Scratch::new("simulator-two-runs");
    let places = scratch.places();
    let first = take(
        &places,
        "m1",
        (2, &[]),
        "demo's ios-1, step test",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    let second = take(
        &places,
        "m1",
        (2, &[]),
        "other's ios-2, step shots",
        &|_| panic!("the second run waited with a device free"),
        &|| false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (first.device(), second.device()),
        ("builds-1".to_string(), "builds-2".to_string())
    );
}

#[test]
fn a_run_that_splits_leases_every_free_device_up_to_the_ones_it_wants() {
    let scratch = Scratch::new("simulator-split");
    let places = scratch.places();
    let other = take(
        &places,
        "m1",
        (3, &[]),
        "other's ios-2, step test",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(other.device(), "builds-1");
    let split = take_up_to(
        &places,
        "m1",
        (3, &[]),
        3,
        "demo's ios-1, step shots",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    let devices: Vec<String> = split.iter().map(Lease::device).collect();
    assert_eq!(devices, ["builds-2", "builds-3"]);
    drop(other);
    let again = take_up_to(
        &places,
        "m1",
        (3, &[]),
        1,
        "third's ios-3, step shots",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].device(), "builds-1");
}

#[test]
fn a_run_that_splits_waits_for_one_device_and_takes_no_more_than_it_wants() {
    let scratch = Scratch::new("simulator-split-two");
    let places = scratch.places();
    let split = take_up_to(
        &places,
        "m1",
        (3, &[]),
        2,
        "demo's ios-1, step shots",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    let devices: Vec<String> = split.iter().map(Lease::device).collect();
    assert_eq!(devices, ["builds-1", "builds-2"]);
    let rest = take(
        &places,
        "m1",
        (3, &[]),
        "other's ios-2, step test",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(rest.device(), "builds-3");
}

#[test]
fn a_run_waits_while_every_device_is_leased_and_names_their_runs() {
    let scratch = Scratch::new("simulator-all-leased");
    let places = scratch.places();
    let first = take(
        &places,
        "m1",
        (2, &[]),
        "demo's ios-1, step test",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    let second = take(
        &places,
        "m1",
        (2, &[]),
        "other's ios-2, step shots",
        &|_| (),
        &|| false,
    )
    .unwrap()
    .unwrap();
    let (announced, waiting) = channel();
    let (took, taken) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let third = take(
                &places,
                "m1",
                (2, &[]),
                "demo's ios-3, step shots",
                &|words| announced.send(words.to_string()).unwrap(),
                &|| false,
            )
            .unwrap()
            .unwrap();
            took.send(third.device()).unwrap();
        });
        let words = waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            words,
            "waiting for demo's ios-1, step test and other's ios-2, step shots to release m1's simulator devices"
        );
        assert!(
            taken.recv_timeout(Duration::from_millis(300)).is_err(),
            "the third run took a device while both were leased"
        );
        drop(second);
        assert_eq!(
            taken.recv_timeout(Duration::from_secs(10)).unwrap(),
            "builds-2"
        );
    });
    drop(first);
}

#[test]
fn runs_on_two_hosts_lease_their_own_devices() {
    let scratch = Scratch::new("simulator-two-hosts");
    let places = scratch.places();
    let m1 = take(&places, "m1", (1, &[]), "a", &|_| (), &|| false)
        .unwrap()
        .unwrap();
    let local = take(
        &places,
        "local",
        (1, &[]),
        "b",
        &|_| panic!("waited"),
        &|| false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (m1.device(), local.device()),
        ("builds-1".into(), "builds-1".into())
    );
}

#[test]
fn a_dead_runs_device_is_free_for_the_next_run() {
    let scratch = Scratch::new("simulator-dead-holder");
    let places = scratch.places();
    let file = device_file(&places, "m1", 1);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // A run in another process leases the host's one device, and dies
    // with it leased.
    let mut holder = std::process::Command::new("python3")
        .args([
            "-I",
            "-c",
            "import fcntl, sys\n\
             held = open(sys.argv[1], 'a')\n\
             fcntl.flock(held, fcntl.LOCK_EX)\n\
             print('held', flush=True)\n\
             sys.stdin.read()",
        ])
        .arg(&file)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(holder.stdout.as_mut().unwrap()),
        &mut said,
    )
    .unwrap();
    assert_eq!(said, "held\n");
    let (announced, waiting) = channel();
    let (took, taken) = channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let lease = take(
                &places,
                "m1",
                (1, &[]),
                "next",
                &|words| announced.send(words.to_string()).unwrap(),
                &|| false,
            )
            .unwrap()
            .unwrap();
            took.send(lease.device()).unwrap();
        });
        // The run found the device leased and waits for it.
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        holder.kill().unwrap();
        holder.wait().unwrap();
        assert_eq!(
            taken.recv_timeout(Duration::from_secs(10)).unwrap(),
            "builds-1"
        );
    });
}

#[test]
fn a_run_leases_a_booted_free_device_before_any_other() {
    let scratch = Scratch::new("simulator-booted-first");
    let places = scratch.places();
    let booted = ["builds-3".to_string()];
    let lease = take(&places, "m1", (4, &booted), "a", &|_| (), &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(lease.device(), "builds-3");
    // While it is leased, the next run takes the first free device.
    let next = take(&places, "m1", (4, &booted), "b", &|_| (), &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(next.device(), "builds-1");
    let split = take_up_to(&places, "m1", (4, &booted), 3, "c", &|_| (), &|| false)
        .unwrap()
        .unwrap();
    assert_eq!(
        split.iter().map(Lease::device).collect::<Vec<_>>(),
        ["builds-2", "builds-4"]
    );
}

/// A lease records its end in its lock file, and a lock is idle once it has
/// stayed unused for the idle time.
#[test]
fn a_lock_is_idle_after_the_idle_time_since_its_last_release() {
    let scratch = Scratch::new("simulator-lock-idle");
    let places = scratch.places();
    let file = places.app_simulator_lock_file("m1", "builds-1");
    let lease = try_take(&places, "m1", "builds-1", "a step")
        .unwrap()
        .unwrap();
    assert!(crate::host_lock::free_since(&file).unwrap().is_none());
    let before = std::time::SystemTime::now();
    drop(lease);
    let since = crate::host_lock::free_since(&file).unwrap().unwrap().0;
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
    let scratch = Scratch::new("simulator-lock-script");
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
