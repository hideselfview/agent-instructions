use super::*;
use crate::host_memory::Reading;
use crate::testing::Scratch;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{Receiver, Sender, channel};

const GIB: u64 = 1024 * 1024;

/// A host whose kernel can give <kib> without swapping, where no job's
/// processes take any memory.
fn free(kib: u64) -> Reading {
    Reading {
        available_kib: kib,
        taken_kib: HashMap::new(),
    }
}

/// The memory of a host that has room for every job's.
fn plenty(_host: &str) -> Result<Reading> {
    Ok(free(64 * GIB))
}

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
        simulators: 0,
        memory: &plenty,
        gate: None,
    }
}

/// How often a test's job that waits for memory reads it again.
const POLL: std::time::Duration = std::time::Duration::from_millis(20);

fn take(places: &Places, ask: &Ask) -> Reservation {
    reserve_polling(places, ask, &|_| {}, &|| false, POLL)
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
    assert_eq!(read(&places).unwrap().reserved_on()["mac"].cores, 8);
}

/// A job that asks on its own thread: the handle returns its reservation,
/// `got` receives <name> once it has the cores, and this function returns
/// once the job has said that it waits, so its record is in the ledger.
fn start_waiter(
    places: &Places,
    hosts: &[Capacity],
    (job, priority): (Job, Priority),
    name: &'static str,
    got: &Sender<&'static str>,
) -> std::thread::JoinHandle<Reservation> {
    let memory = Arc::new(AtomicU64::new(64 * GIB));
    start_waiter_with(places, hosts, (job, priority, &memory), name, got)
}

/// `start_waiter` for hosts that can give the memory <memory> says, read
/// each time the job looks for room.
fn start_waiter_with(
    places: &Places,
    hosts: &[Capacity],
    (job, priority, memory): (Job, Priority, &Arc<AtomicU64>),
    name: &'static str,
    got: &Sender<&'static str>,
) -> std::thread::JoinHandle<Reservation> {
    let (places, hosts, got, memory) = (
        places.clone(),
        hosts.to_vec(),
        got.clone(),
        Arc::clone(memory),
    );
    let (said, waits): (Sender<()>, Receiver<()>) = channel();
    let handle = std::thread::spawn(move || {
        let available = |_: &str| Ok(free(memory.load(Ordering::SeqCst)));
        let mut asked = ask(job, &hosts, None);
        asked.priority = priority;
        asked.memory = &available;
        let reserved = reserve_polling(
            &places,
            &asked,
            &|_| {
                said.send(()).ok();
            },
            &|| false,
            POLL,
        )
        .unwrap()
        .expect("nothing stopped the wait");
        got.send(name).unwrap();
        reserved
    });
    // A job that fits at once never says it waits, and its `got` comes.
    waits.recv().ok();
    handle
}

#[test]
fn a_job_that_does_not_fit_waits_and_starts_when_a_reservation_ends() {
    let scratch = Scratch::new("cores-wait");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    let first = take(&places, &ask(Job::Cargo, &hosts, None));
    let _second = take(&places, &ask(Job::Cargo, &hosts, None));
    let (got, received) = channel();
    let waiter = start_waiter(
        &places,
        &hosts,
        (Job::Cargo, Priority::Normal),
        "third",
        &got,
    );
    // The job says it waits while the host has no unreserved core, and it
    // holds none.
    let ledger = read(&places).unwrap();
    assert_eq!((ledger.waiting.len(), ledger.reserved.len()), (1, 2));
    drop(first);
    assert_eq!(received.recv(), Ok("third"));
    let third = waiter.join().unwrap();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"].cores, 8);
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
    assert_eq!(capacity("tiny", 1).request(Job::Simulator.cores()), 1);
}

#[test]
fn a_job_ahead_in_line_keeps_the_jobs_behind_it_off_its_host() {
    let scratch = Scratch::new("cores-order");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let holder = take(&places, &ask(Job::Cargo, &hosts, None));
    let (got, received) = channel();
    let first = start_waiter(
        &places,
        &hosts,
        (Job::Cargo, Priority::Normal),
        "first",
        &got,
    );
    let second = start_waiter(
        &places,
        &hosts,
        (Job::Simulator, Priority::Normal),
        "second",
        &got,
    );
    drop(holder);
    assert_eq!(received.recv(), Ok("first"));
    // The first job holds every core, so the second still waits.
    let ledger = read(&places).unwrap();
    assert_eq!((ledger.reserved.len(), ledger.waiting.len()), (1, 1));
    drop(first.join().unwrap());
    assert_eq!(received.recv(), Ok("second"));
    drop(second.join().unwrap());
}

#[test]
fn a_job_for_another_host_does_not_wait_behind_a_job_that_waits_for_a_full_one() {
    let scratch = Scratch::new("cores-other-host");
    let places = scratch.places();
    let full = [capacity("mac", 4)];
    let free = [capacity("m1", 4)];
    let holder = take(&places, &ask(Job::Cargo, &full, None));
    let (got, received) = channel();
    let waits = start_waiter(
        &places,
        &full,
        (Job::Cargo, Priority::Normal),
        "waits",
        &got,
    );
    let elsewhere = take(&places, &ask(Job::Cargo, &free, None));
    assert_eq!(elsewhere.host, "m1");
    assert_eq!(read(&places).unwrap().waiting.len(), 1);
    drop(holder);
    assert_eq!(received.recv(), Ok("waits"));
    drop(waits.join().unwrap());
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
                let on = read(&places).unwrap().reserved_on()["mac"].cores;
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
    std::fs::write(&file, "mac\t8\t0\ta run that ended\n").unwrap();
    assert!(read(&places).unwrap().reserved.is_empty());
    assert!(!file.exists(), "the read deletes the record");
    let hosts = [capacity("mac", 8)];
    assert_eq!(take(&places, &ask(Job::Cargo, &hosts, None)).cores, 4);
}

#[test]
fn the_lines_say_each_hosts_reserved_and_total_cores_its_reserved_memory_and_who_waits() {
    let scratch = Scratch::new("cores-lines");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    assert_eq!(
        lines(&places, &hosts).unwrap(),
        ["mac has 0 of 8 cores and 0M of memory reserved"]
    );
    let held = take(&places, &ask(Job::Cargo, &hosts, None));
    let said = lines(&places, &hosts).unwrap();
    assert_eq!(
        said,
        [format!(
            "mac has 4 of 8 cores and {memory} of memory reserved (a test: 4 cores, {memory})",
            memory = crate::text::human(Job::Cargo.memory_kib())
        )]
    );
    drop(held);
}

#[test]
fn waiting_jobs_take_freed_cores_by_priority_and_then_by_arrival() {
    let scratch = Scratch::new("cores-priority");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let holder = take(&places, &ask(Job::Cargo, &hosts, None));
    let (got, received) = channel();
    // They arrive in the order: normal, normal, first, person.
    let arrival = [
        ("normal 1", Priority::Normal),
        ("normal 2", Priority::Normal),
        ("first", Priority::First),
        ("person", Priority::Person),
    ];
    let mut handles: Vec<_> = arrival
        .into_iter()
        .map(|(name, priority)| {
            (
                name,
                start_waiter(&places, &hosts, (Job::Cargo, priority), name, &got),
            )
        })
        .collect();
    // The running job keeps its cores however high the waiting priorities are.
    let ledger = read(&places).unwrap();
    assert_eq!((ledger.reserved.len(), ledger.waiting.len()), (1, 4));
    drop(holder);
    for expected in ["person", "first", "normal 1", "normal 2"] {
        assert_eq!(received.recv(), Ok(expected));
        let at = handles
            .iter()
            .position(|(name, _)| *name == expected)
            .expect("the job is waiting");
        drop(handles.remove(at).1.join().unwrap());
    }
}

#[test]
fn a_job_first_in_line_starts_with_the_cores_that_are_free_when_they_are_at_least_two() {
    let scratch = Scratch::new("cores-partial");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let held: Vec<_> = (0..3)
        .map(|_| take(&places, &ask(Job::Cargo, &hosts, None)))
        .collect();
    let fourth = take(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(fourth.cores, 2);
    assert_eq!(read(&places).unwrap().reserved_on()["mac"].cores, 14);
    drop(held);
    drop(fourth);
}

#[test]
fn a_job_waits_while_fewer_than_two_cores_are_free_and_takes_what_frees_up() {
    let scratch = Scratch::new("cores-one-free");
    let places = scratch.places();
    let hosts = [capacity("mac", 9)];
    let first = take(&places, &ask(Job::Cargo, &hosts, None));
    let second = take(&places, &ask(Job::Cargo, &hosts, None));
    let (got, received) = channel();
    // One core is free, which is below the least a job starts with.
    let waiter = start_waiter(
        &places,
        &hosts,
        (Job::Cargo, Priority::Normal),
        "third",
        &got,
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 1);
    drop(first);
    assert_eq!(received.recv(), Ok("third"));
    let third = waiter.join().unwrap();
    assert_eq!(third.cores, 4);
    assert!(read(&places).unwrap().reserved_on()["mac"].cores <= 9);
    drop((second, third));
}

#[test]
fn a_host_with_one_core_gives_its_core_and_a_two_core_job_takes_two() {
    assert_eq!(capacity("tiny", 1).least(Job::Cargo.cores()), 1);
    assert_eq!(capacity("mac", 8).least(Job::Simulator.cores()), 2);
    assert_eq!(capacity("mac", 8).least(Job::Cargo.cores()), 2);
}

#[test]
fn a_job_prefers_a_host_that_gives_its_full_request_over_a_preferred_host_with_two_free() {
    let scratch = Scratch::new("cores-prefer-full");
    let places = scratch.places();
    let hosts = [capacity("mac", 14), capacity("m1", 10)];
    let _fill = take(&places, &ask(Job::Cargo, &[capacity("m1", 10)], None));
    let _more = take(&places, &ask(Job::Cargo, &[capacity("m1", 10)], None));
    // m1 has 2 free, mac 14: the preferred m1 would give 2 of the 4.
    let chosen = take(&places, &ask(Job::Cargo, &hosts, Some("m1")));
    assert_eq!((chosen.host.as_str(), chosen.cores), ("mac", 4));
    // With mac full too, the 2 free cores of m1 start the job.
    let _rest = take(&places, &ask(Job::Cargo, &[capacity("mac", 14)], None));
    let _rest2 = take(&places, &ask(Job::Cargo, &[capacity("mac", 14)], None));
    let last = take(&places, &ask(Job::Cargo, &hosts, Some("m1")));
    assert_eq!(last.cores, 2);
}

#[test]
fn a_job_waits_for_the_memory_a_running_job_reserved_and_starts_when_it_ends() {
    let scratch = Scratch::new("memory-wait");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let memory = Arc::new(AtomicU64::new(10 * GIB));
    let available = |_: &str| Ok(free(memory.load(Ordering::SeqCst)));
    let mut asked = ask(Job::Xcodebuild, &hosts, None);
    asked.memory = &available;
    let first = take(&places, &asked);
    assert_eq!(first.memory_kib, Job::Xcodebuild.memory_kib());
    // 10G less the 8G the first job reserved leaves less than a Gradle
    // step's memory, though 10 cores are free.
    let (got, received) = channel();
    let waiter = start_waiter_with(
        &places,
        &hosts,
        (Job::Gradle, Priority::Normal, &memory),
        "gradle",
        &got,
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 1);
    drop(first);
    assert_eq!(received.recv(), Ok("gradle"));
    let used = read(&places).unwrap().reserved_on()["mac"];
    assert_eq!(used.memory_kib, Job::Gradle.memory_kib());
    drop(waiter.join().unwrap());
}

#[test]
fn a_host_with_no_reservation_takes_a_job_whatever_its_free_memory() {
    let scratch = Scratch::new("memory-empty-host");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let available = |_: &str| Ok(free(GIB));
    let mut asked = ask(Job::Xcodebuild, &hosts, None);
    asked.memory = &available;
    assert_eq!(take(&places, &asked).host, "mac");
}

#[test]
fn a_job_that_waits_for_memory_starts_once_memory_no_job_reserved_frees() {
    let scratch = Scratch::new("memory-frees");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let _holder = take(&places, &ask(Job::Simulator, &hosts, None));
    // The kernel can give 8G, of which the running job reserved 6G.
    let memory = Arc::new(AtomicU64::new(8 * GIB));
    let (got, received) = channel();
    let waiter = start_waiter_with(
        &places,
        &hosts,
        (Job::Gradle, Priority::Normal, &memory),
        "gradle",
        &got,
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 1);
    // Memory no job reserved frees, and the ledger does not change.
    memory.store(20 * GIB, Ordering::SeqCst);
    assert_eq!(received.recv(), Ok("gradle"));
    drop(waiter.join().unwrap());
}

#[test]
fn a_job_behind_one_that_waits_for_memory_takes_none_of_that_hosts_memory() {
    let scratch = Scratch::new("memory-order");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let memory = Arc::new(AtomicU64::new(14 * GIB));
    let holder = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let (got, received) = channel();
    // 14G less the holder's 8G is too little for the Gradle step, and enough
    // for the simulator step behind it, which still waits.
    let first = start_waiter_with(
        &places,
        &hosts,
        (Job::Gradle, Priority::Normal, &memory),
        "gradle",
        &got,
    );
    let second = start_waiter_with(
        &places,
        &hosts,
        (Job::Simulator, Priority::Normal, &memory),
        "simulator",
        &got,
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 2);
    drop(holder);
    assert_eq!(received.recv(), Ok("gradle"));
    assert_eq!(received.recv(), Ok("simulator"));
    drop((first.join().unwrap(), second.join().unwrap()));
}

#[test]
fn a_host_whose_memory_cannot_be_read_fails_the_wait() {
    let scratch = Scratch::new("memory-unread");
    let places = scratch.places();
    let hosts = [capacity("m1", 10)];
    let unread = |_: &str| -> Result<Reading> { fail!("m1 did not answer") };
    let mut asked = ask(Job::Cargo, &hosts, None);
    asked.memory = &unread;
    let said = reserve_polling(&places, &asked, &|_| {}, &|| false, POLL)
        .unwrap_err()
        .text();
    assert!(said.contains("m1 did not answer"), "{said}");
    assert!(read(&places).unwrap().waiting.is_empty());
}

#[test]
fn a_step_reserves_the_memory_and_cores_of_each_simulator_device_it_may_boot() {
    let scratch = Scratch::new("memory-devices");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let mut asked = ask(Job::Simulator, &hosts, None);
    asked.simulators = 3;
    let held = take(&places, &asked);
    assert_eq!(
        (held.cores, held.memory_kib, held.devices),
        (
            3 * DEVICE_CORES,
            Job::Simulator.memory_kib() + 3 * DEVICE_MIB * 1024,
            3
        )
    );
}

/// A shots step that may boot three devices, on a host that can give 40G
/// beside a cargo run's 5G, starts with the two whose memory is free, and
/// holds the cores and memory of those two.
#[test]
fn a_simulator_step_starts_with_the_devices_whose_memory_is_free() {
    let scratch = Scratch::new("memory-some-devices");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let _cargo = take(&places, &ask(Job::Cargo, &hosts, None));
    let reading = |_: &str| Ok(free(40 * GIB));
    let mut asked = ask(Job::Simulator, &hosts, None);
    asked.simulators = 3;
    asked.memory = &reading;
    let held = reserve_polling(&places, &asked, &|said| panic!("{said}"), &|| false, POLL)
        .unwrap()
        .expect("nothing stopped the wait");
    assert_eq!(
        (held.cores, held.memory_kib, held.devices),
        (
            2 * DEVICE_CORES,
            Job::Simulator.memory_kib() + 2 * DEVICE_MIB * 1024,
            2
        )
    );
}

/// A shots step that may boot three devices, on a host that can give 31G
/// beside a cargo run's 5G, starts with the one device whose memory is free
/// rather than wait for the others'.
#[test]
fn a_simulator_step_with_memory_for_one_device_starts_with_it() {
    let scratch = Scratch::new("memory-one-device");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let _cargo = take(&places, &ask(Job::Cargo, &hosts, None));
    let reading = |_: &str| Ok(free(31 * GIB));
    let mut asked = ask(Job::Simulator, &hosts, None);
    asked.simulators = 3;
    asked.memory = &reading;
    let held = reserve_polling(&places, &asked, &|said| panic!("{said}"), &|| false, POLL)
        .unwrap()
        .expect("nothing stopped the wait");
    assert_eq!((held.cores, held.devices), (DEVICE_CORES, 1));
}

/// A running xcodebuild step whose processes took all of its 8G, which the
/// kernel's reading already leaves out, leaves room for a second one.
#[test]
fn a_host_whose_reading_leaves_out_a_running_jobs_memory_takes_a_second_job_that_fits() {
    let scratch = Scratch::new("memory-taken");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let running = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let reading = |_: &str| {
        Ok(Reading {
            available_kib: 11 * GIB + GIB / 10,
            taken_kib: HashMap::from([(running.id(), 8 * GIB)]),
        })
    };
    let mut asked = ask(Job::Xcodebuild, &hosts, None);
    asked.memory = &reading;
    let second = reserve_polling(&places, &asked, &|said| panic!("{said}"), &|| false, POLL)
        .unwrap()
        .expect("nothing stopped the wait");
    assert_eq!((second.host.as_str(), second.cores), ("mac", 4));
}

/// A running job counts against a host's free memory for the part of its
/// reservation its processes have yet to take, and a job past its
/// reservation counts for none.
#[test]
fn a_running_job_counts_for_the_memory_it_has_yet_to_take() {
    let held = |id: &str, memory_kib: u64| Held {
        pid: 1,
        id: id.to_string(),
        host: "mac".to_string(),
        cores: 4,
        memory_kib,
        what: "a test".to_string(),
    };
    let reserved = [
        held("1.0", 8 * GIB),
        held("1.1", 5 * GIB),
        held("1.2", 6 * GIB),
    ];
    let reading = Reading {
        available_kib: 20 * GIB,
        taken_kib: HashMap::from([("1.0".to_string(), 3 * GIB), ("1.1".to_string(), 7 * GIB)]),
    };
    // 5G of the first and all 6G of the third, which has taken none.
    assert_eq!(free_kib(reserved.iter(), &reading), 9 * GIB);
}

/// A ledger that another format stamped is no ledger this program reads: the
/// read fails and says to run the command again, so no program reads the
/// records of another format.
#[test]
fn a_ledger_of_another_format_is_not_read() {
    let scratch = Scratch::new("cores-format");
    let places = scratch.places();
    let dir = dir_of(&places);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(has_this_format(&places).unwrap(), "no stamp means format 1");
    read(&places).unwrap();
    std::fs::write(dir.join("format"), "0\n").unwrap();
    assert!(!has_this_format(&places).unwrap());
    let said = read(&places).unwrap_err().text();
    assert!(
        said.contains("is in format 0, and this builds writes format 1")
            && said.contains("run the command again"),
        "{said}"
    );
    let hosts = [capacity("mac", 8)];
    let ask = ask(Job::Cargo, &hosts, None);
    assert!(reserve_polling(&places, &ask, &|_| {}, &|| false, POLL).is_err());
    assert!(
        std::fs::read_dir(&dir).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("waiting.")),
        "a failed job leaves no waiting record"
    );
}

/// Moving the ledger waits for each process that has a record, then stamps the
/// folder with this program's format.
#[test]
fn moving_the_ledger_waits_for_the_processes_with_a_record_and_stamps_it() {
    let scratch = Scratch::new("cores-move");
    let places = scratch.places();
    let dir = dir_of(&places);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("format"), "0\n").unwrap();
    let mut holder = std::process::Command::new("sleep")
        .arg("600")
        .spawn()
        .unwrap();
    std::fs::write(
        dir.join(format!("reserved.{}.0", holder.id())),
        "mac\t4\ta test\n",
    )
    .unwrap();
    let (said, lines) = channel();
    let moved = {
        let places = places.clone();
        std::thread::spawn(move || {
            move_to_this_format(&places, &mut |line| {
                let _ = said.send(line);
            })
        })
    };
    let line = lines
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap();
    assert!(
        line.starts_with(&format!("waiting for process {}", holder.id())),
        "{line}"
    );
    assert!(
        !has_this_format(&places).unwrap(),
        "the ledger keeps its stamp while a process has a record"
    );
    holder.kill().unwrap();
    holder.wait().unwrap();
    moved.join().unwrap().unwrap();
    assert!(has_this_format(&places).unwrap());
    assert_eq!(read(&places).unwrap(), Ledger::default());
}

/// A job holds a use of the install gate from before it joins the line until
/// its reservation ends, so an install that moves the ledger waits for it.
#[test]
fn a_job_holds_a_use_of_the_install_gate_until_its_reservation_ends() {
    let scratch = Scratch::new("cores-gate");
    let places = scratch.places();
    let gate =
        crate::install_gate::PerConnection::new(places.clone(), 21, "cargo test", "10:00:00")
            .unwrap();
    let hosts = [capacity("mac", 8)];
    let mut asking = ask(Job::Cargo, &hosts, None);
    asking.gate = Some(&gate);
    let uses = places.install_dir().join("commands");
    let count = || std::fs::read_dir(&uses).map_or(0, |entries| entries.count());
    let held = take(&places, &asking);
    assert_eq!(count(), 1, "the reservation holds a use");
    drop(held);
    assert_eq!(count(), 0, "the use ends with the reservation");
}
