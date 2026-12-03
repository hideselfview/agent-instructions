use super::*;

/// Whether process <pid> is stopped, as `ps` reports it.
fn stopped(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().starts_with('T')
}

/// The variable that makes `waits_for_its_input_to_end` wait.
const WAITER: &str = "BUILDS_TEST_JOB_WAITER";

/// Waits for its input to end when a test starts it with `WAITER` set, as a
/// process whose environment the kernel shows, unlike Apple's own programs';
/// passes at once otherwise.
#[test]
fn waits_for_its_input_to_end() {
    if std::env::var_os(WAITER).is_none() {
        return;
    }
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
}

/// A process that runs `waits_for_its_input_to_end`, with <id> as its job.
fn job_process(id: Option<&str>) -> std::process::Child {
    let mut start = std::process::Command::new(std::env::current_exe().unwrap());
    start
        .args([
            "--exact",
            "job_signal::tests::waits_for_its_input_to_end",
            "--test-threads=1",
        ])
        .env(WAITER, "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null());
    if let Some(id) = id {
        start.env(VARIABLE, id);
    }
    start.spawn().unwrap()
}

/// A stop reaches the processes that carry the job's id and no other
/// process; a continue lets them run again.
#[test]
fn a_stop_reaches_the_jobs_processes_only() {
    let id = format!("{}.signal-test", std::process::id());
    let mut job = job_process(Some(&id));
    let mut other = job_process(Some("another.job"));
    let mut bystander = job_process(None);
    send(&id, Action::Stop).unwrap();
    assert!(stopped(job.id()));
    assert!(!stopped(other.id()) && !stopped(bystander.id()));
    send(&id, Action::Continue).unwrap();
    assert!(!stopped(job.id()));
    for child in [&mut job, &mut other, &mut bystander] {
        drop(child.stdin.take());
        child.wait().unwrap();
    }
}

/// The variable that makes `spawns_children_in_a_loop` run its loop.
const SPAWNER: &str = "BUILDS_TEST_JOB_SIGNAL_SPAWNER";

/// Starts a child and says so, in a tight loop, when a test starts it with
/// `SPAWNER` set; passes at once otherwise.
// The children are the job's tree, which the test that starts this process
// kills; this process is killed with them.
#[allow(clippy::zombie_processes)]
#[test]
fn spawns_children_in_a_loop() {
    if std::env::var_os(SPAWNER).is_none() {
        return;
    }
    for _ in 0..5000 {
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        println!("child");
    }
}

/// The states `ps` reports for <pids>, by pid.
fn states(pids: &[i32]) -> std::collections::HashMap<i32, String> {
    let list: Vec<String> = pids.iter().map(|pid| pid.to_string()).collect();
    let out = std::process::Command::new("ps")
        .args(["-o", "pid=,stat=", "-p", &list.join(",")])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, state) = line.trim().split_once(' ')?;
            Some((pid.parse().ok()?, state.trim().to_string()))
        })
        .collect()
}

/// A job whose process starts children in a tight loop stands still after one
/// stop, with no process of its tree running and none started after, and
/// goes on after a continue.
#[test]
fn a_job_that_spawns_children_in_a_loop_stops_with_none_running_and_none_after() {
    use std::io::BufRead;
    let id = format!("{}.spawner-test", std::process::id());
    let mut spawner = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "job_signal::tests::spawns_children_in_a_loop",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(SPAWNER, "1")
        .env(VARIABLE, &id)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(spawner.stdout.take().unwrap()).lines();
    let mut spawned = 0;
    while spawned < 5 {
        if lines.next().unwrap().unwrap() == "child" {
            spawned += 1;
        }
    }
    send(&id, Action::Stop).unwrap();
    let root = spawner.id() as i32;
    let tree = |processes: &Processes| -> Vec<i32> {
        let mut pids: Vec<i32> = processes
            .with_descendants([root].into_iter())
            .into_iter()
            .collect();
        pids.sort();
        pids
    };
    let before = tree(&Processes::read().unwrap());
    assert!(before.len() > 5, "{before:?}");
    // Every process of the tree stands still.
    let running: Vec<_> = states(&before)
        .into_iter()
        .filter(|(_, state)| !state.starts_with('T'))
        .collect();
    assert!(running.is_empty(), "{running:?}");
    // Its root stands still, so it starts no process, and the tree is as it was.
    assert_eq!(tree(&Processes::read().unwrap()), before);
    send(&id, Action::Continue).unwrap();
    // The loop goes on: it says it started another child.
    assert_eq!(lines.next().unwrap().unwrap(), "child");
    // Stopped again, the tree is whole to kill.
    send(&id, Action::Stop).unwrap();
    let all = tree(&Processes::read().unwrap());
    for pid in all.iter().rev() {
        // SAFETY: kill sends a signal to a process this test started.
        unsafe { libc::kill(*pid, libc::SIGKILL) };
    }
    spawner.wait().unwrap();
}

/// A host's job stops and continues through the connection builds uses to run
/// builds there: the host's builds is asked to signal the job's id.
#[test]
fn a_job_on_a_remote_host_is_signalled_through_that_host() {
    let scratch = crate::testing::Scratch::new("job-signal-remote");
    let places = scratch.places();
    let home = scratch.dir.join("remote-home");
    let ssh = crate::host::tests::fake_ssh(&scratch, &home);
    let calls = home.join("calls");
    crate::testing::host_builds(&home, &format!("echo \"$@\" >> '{}'", calls.display()));
    let host = Host {
        name: "m1".to_string(),
        target: Some("user@m1".to_string()),
        cores: 4,
    };
    let over = Over::on(&places, &ssh, &host);
    over.signal("7.0", Action::Stop).unwrap();
    over.signal("7.0", Action::Continue).unwrap();
    assert_eq!(
        std::fs::read_to_string(calls).unwrap(),
        "__job-signal stop 7.0\n__job-signal continue 7.0\n"
    );
}
