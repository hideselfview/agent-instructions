use super::*;
use crate::testing::Scratch;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// How long a test waits to see that a waiting job stays asleep.
const SETTLE: Duration = Duration::from_millis(300);

fn capacity(host: &str, cores: u32) -> Capacity {
    Capacity {
        host: host.to_string(),
        cores,
    }
}

fn ask<'a>(job: Job, hosts: &'a [Capacity], preferred: Option<&'a str>) -> Ask<'a> {
    Ask {
        job,
        priority: Priority::Normal,
        what: "a test",
        hosts,
        preferred,
    }
}

fn take(places: &Places, ask: &Ask) -> Reservation {
    reserve(places, ask, &|_| {}, &|| false)
        .unwrap()
        .expect("nothing stopped the wait")
}

#[test]
fn two_jobs_that_fit_run_at_once_on_one_host() {
    let scratch = Scratch::new("cores-fit");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    let first = take(&places, &ask(Job::Cargo, &hosts, None));
    let second = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    assert_eq!((first.host.as_str(), first.cores), ("mac", 4));
    assert_eq!((second.host.as_str(), second.cores), ("mac", 4));
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 8);
}

#[test]
fn a_job_that_does_not_fit_waits_and_starts_when_a_reservation_ends() {
    let scratch = Scratch::new("cores-wait");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    let first = take(&places, &ask(Job::Cargo, &hosts, None));
    let _second = take(&places, &ask(Job::Cargo, &hosts, None));
    let (sender, received) = channel();
    let waiter = {
        let places = places.clone();
        let hosts = hosts.to_vec();
        std::thread::spawn(move || {
            let third = take(&places, &ask(Job::Cargo, &hosts, None));
            sender.send(third.cores).unwrap();
            third
        })
    };
    assert_eq!(
        received.recv_timeout(SETTLE),
        Err(RecvTimeoutError::Timeout),
        "the host has no unreserved cores"
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 1);
    drop(first);
    assert_eq!(received.recv_timeout(Duration::from_secs(10)), Ok(4));
    let third = waiter.join().unwrap();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 8);
    drop(third);
}

#[test]
fn the_preferred_host_is_taken_while_it_fits_and_the_one_with_most_room_otherwise() {
    let scratch = Scratch::new("cores-warm");
    let places = scratch.places();
    let hosts = [capacity("mac", 14), capacity("m1", 10)];
    // The preferred host has fewer unreserved cores and still comes first.
    let warm = take(&places, &ask(Job::Cargo, &hosts, Some("m1")));
    assert_eq!(warm.host, "m1");
    let more = take(&places, &ask(Job::Cargo, &hosts, Some("m1")));
    assert_eq!(more.host, "m1");
    // m1 has 2 cores left, which a cargo run's 4 do not fit: the host with the
    // most unreserved cores takes it.
    let other = take(&places, &ask(Job::Cargo, &hosts, Some("m1")));
    assert_eq!(other.host, "mac");
    // With no preference, the host with the most unreserved cores.
    let most = take(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(most.host, "mac");
    // A tie goes to the first host.
    let tied = [capacity("mac", 8), capacity("m1", 8)];
    let scratch = Scratch::new("cores-tie");
    let first = take(&scratch.places(), &ask(Job::Cargo, &tied, None));
    assert_eq!(first.host, "mac");
}

#[test]
fn a_job_asks_for_at_most_the_cores_of_the_host() {
    let scratch = Scratch::new("cores-small-host");
    let places = scratch.places();
    let hosts = [capacity("tiny", 2)];
    let reserved = take(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(reserved.cores, 2);
    assert_eq!(Job::Simulator.cores(), 2);
    assert_eq!(capacity("tiny", 1).request(Job::Simulator), 1);
}

#[test]
fn a_job_ahead_in_line_keeps_the_jobs_behind_it_off_its_host() {
    let scratch = Scratch::new("cores-order");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let holder = take(&places, &ask(Job::Cargo, &hosts, None));
    let (sender, received) = channel();
    let mut waiters = Vec::new();
    for (name, job) in [("first", Job::Cargo), ("second", Job::Simulator)] {
        let (asking, hosts, sender) = (places.clone(), hosts.to_vec(), sender.clone());
        waiters.push(std::thread::spawn(move || {
            let reserved = take(&asking, &ask(job, &hosts, None));
            sender.send(name).unwrap();
            reserved
        }));
        // The second job joins after the first has.
        while read(&places).unwrap().waiting.len() < waiters.len() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    drop(holder);
    assert_eq!(received.recv_timeout(Duration::from_secs(10)), Ok("first"));
    assert_eq!(
        received.recv_timeout(SETTLE),
        Err(RecvTimeoutError::Timeout),
        "the first job holds every core"
    );
    let first = waiters.remove(0).join().unwrap();
    drop(first);
    assert_eq!(received.recv_timeout(Duration::from_secs(10)), Ok("second"));
    waiters.remove(0).join().unwrap();
}

#[test]
fn a_job_for_another_host_does_not_wait_behind_a_job_that_waits_for_a_full_one() {
    let scratch = Scratch::new("cores-other-host");
    let places = scratch.places();
    let full = [capacity("mac", 4)];
    let free = [capacity("m1", 4)];
    let _holder = take(&places, &ask(Job::Cargo, &full, None));
    let (sender, received) = channel();
    let waits = {
        let (asking, full) = (places.clone(), full.to_vec());
        std::thread::spawn(move || {
            let reserved = take(&asking, &ask(Job::Cargo, &full, None));
            sender.send(()).unwrap();
            reserved
        })
    };
    while read(&places).unwrap().waiting.is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let elsewhere = take(&places, &ask(Job::Cargo, &free, None));
    assert_eq!(elsewhere.host, "m1");
    assert_eq!(
        received.recv_timeout(SETTLE),
        Err(RecvTimeoutError::Timeout)
    );
    drop(_holder);
    drop(waits);
}

#[test]
fn the_reserved_cores_of_a_host_never_pass_its_cores_under_concurrent_placements() {
    let scratch = Scratch::new("cores-concurrent");
    let places = scratch.places();
    let hosts = vec![capacity("mac", 8)];
    let threads: Vec<_> = (0..12)
        .map(|_| {
            let (places, hosts) = (places.clone(), hosts.clone());
            std::thread::spawn(move || {
                let reserved = take(&places, &ask(Job::Cargo, &hosts, None));
                let on = read(&places).unwrap().reserved_on()["mac"];
                std::thread::sleep(Duration::from_millis(10));
                drop(reserved);
                on
            })
        })
        .collect();
    for thread in threads {
        assert!(thread.join().unwrap() <= 8);
    }
    assert!(read(&places).unwrap().reserved.is_empty());
}

#[test]
fn a_reservation_of_a_process_that_ended_counts_for_nothing() {
    let scratch = Scratch::new("cores-dead");
    let places = scratch.places();
    let ended = std::process::Command::new("true").spawn().unwrap().wait();
    assert!(ended.is_ok());
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    let dir = dir_of(&places);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("reserved.{pid}.0"));
    std::fs::write(&file, "mac\t8\tcargo\ta run that ended\n").unwrap();
    assert!(read(&places).unwrap().reserved.is_empty());
    assert!(!file.exists(), "the read deletes the record");
    let hosts = [capacity("mac", 8)];
    assert_eq!(take(&places, &ask(Job::Cargo, &hosts, None)).cores, 4);
}

#[test]
fn the_lines_say_each_hosts_reserved_and_total_cores_and_who_waits() {
    let scratch = Scratch::new("cores-lines");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    assert_eq!(
        lines(&places, &hosts).unwrap(),
        ["mac has 0 of 8 cores reserved"]
    );
    let held = take(&places, &ask(Job::Cargo, &hosts, None));
    let said = lines(&places, &hosts).unwrap();
    assert_eq!(said, ["mac has 4 of 8 cores reserved (a test: 4)"]);
    drop(held);
}

/// Makes `waiter` ask at <priority> on <hosts>, and sends <name> when it has
/// its cores.
fn wait_as(
    places: &Places,
    hosts: &[Capacity],
    priority: Priority,
    name: &'static str,
    sender: std::sync::mpsc::Sender<&'static str>,
) -> std::thread::JoinHandle<Reservation> {
    let (places, hosts) = (places.clone(), hosts.to_vec());
    std::thread::spawn(move || {
        let mut asked = ask(Job::Cargo, &hosts, None);
        asked.priority = priority;
        let reserved = take(&places, &asked);
        sender.send(name).unwrap();
        reserved
    })
}

#[test]
fn waiting_jobs_take_freed_cores_by_priority_and_then_by_arrival() {
    let scratch = Scratch::new("cores-priority");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let holder = take(&places, &ask(Job::Cargo, &hosts, None));
    let (sender, received) = channel();
    let mut waiters = Vec::new();
    // They arrive in the order: normal, normal, first, person.
    for (name, priority) in [
        ("normal 1", Priority::Normal),
        ("normal 2", Priority::Normal),
        ("first", Priority::First),
        ("person", Priority::Person),
    ] {
        waiters.push(wait_as(&places, &hosts, priority, name, sender.clone()));
        while read(&places).unwrap().waiting.len() < waiters.len() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    // The running job keeps its cores however high the waiting priorities are.
    assert_eq!(read(&places).unwrap().reserved.len(), 1);
    drop(holder);
    let arrival = ["normal 1", "normal 2", "first", "person"];
    let mut handles: Vec<_> = arrival.iter().copied().zip(waiters).collect();
    for expected in ["person", "first", "normal 1", "normal 2"] {
        assert_eq!(received.recv_timeout(Duration::from_secs(10)), Ok(expected));
        let at = handles
            .iter()
            .position(|(name, _)| *name == expected)
            .expect("the job is waiting");
        drop(handles.remove(at).1.join().unwrap());
    }
}
