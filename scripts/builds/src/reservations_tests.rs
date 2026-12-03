use super::*;
use crate::host_memory::Reading;
use crate::job_signal::Recording;
use crate::testing::Scratch;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{Receiver, Sender, channel};

const GIB: u64 = 1024 * 1024;

/// The cores the jobs of these tests book.
const JOB_CORES: u32 = 4;

static BOOKING: std::sync::LazyLock<Booking> =
    std::sync::LazyLock::new(|| Booking::flagged(JOB_CORES).unwrap());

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
        booking: &BOOKING,
        standing: Standing::waits(Priority::Normal),
        what: "a test",
        hosts,
        preferred,
        simulators: 0,
        memory: &plenty,
        stopper: &|_| Recording::standing_by(),
    }
}

/// How often a test's job that waits for memory reads it again.
const POLL: std::time::Duration = std::time::Duration::from_millis(20);

fn take(places: &Places, ask: &Ask) -> Reservation {
    reserve_polling(places, ask, &|_| {}, &|| false, (POLL, STOP_WITHIN))
        .unwrap()
        .expect("nothing stopped the wait")
}

/// The reservation of <job>, which may boot <simulators> devices, on hosts
/// that give <reading>, taken without a wait: a wait fails the test.
fn take_at_once(
    places: &Places,
    hosts: &[Capacity],
    (job, simulators): (Job, usize),
    reading: Reading,
) -> Reservation {
    let reading = |_: &str| Ok(reading.clone());
    let mut asked = ask(job, hosts, None);
    asked.simulators = simulators;
    asked.memory = &reading;
    reserve_polling(
        places,
        &asked,
        &|said| panic!("{said}"),
        &|| false,
        (POLL, STOP_WITHIN),
    )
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
        asked.standing = Standing::waits(priority);
        asked.memory = &available;
        let reserved = reserve_polling(
            &places,
            &asked,
            &|_| {
                said.send(()).ok();
            },
            &|| false,
            (POLL, STOP_WITHIN),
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
    assert_eq!(capacity("tiny", 1).request(JOB_CORES), 1);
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
    std::fs::write(&file, "mac\t8\t0\ta run that ended\ta test\n").unwrap();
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
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    assert_eq!(
        lines(&places, &hosts).unwrap(),
        ["mac has 0 of 8 cores and 0M of memory reserved"]
    );
    let held = take(&places, &ask(Job::Cargo, &hosts, None));
    let said = lines(&places, &hosts).unwrap();
    assert_eq!(
        said,
        [format!(
            "mac has 4 of 8 cores and {memory} of memory reserved (a test: 4 cores from `--cores 4`, {memory})",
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
    assert_eq!(capacity("tiny", 1).least(JOB_CORES), 1);
    assert_eq!(capacity("mac", 8).least(JOB_CORES), 2);
    assert_eq!(capacity("mac", 8).least(JOB_CORES), 2);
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
    let said = reserve_polling(&places, &asked, &|_| {}, &|| false, (POLL, STOP_WITHIN))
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
            3 * JOB_CORES,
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
    let held = take_at_once(&places, &hosts, (Job::Simulator, 3), free(40 * GIB));
    assert_eq!(
        (held.cores, held.memory_kib, held.devices),
        (
            2 * JOB_CORES,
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
    let held = take_at_once(&places, &hosts, (Job::Simulator, 3), free(31 * GIB));
    assert_eq!((held.cores, held.devices), (JOB_CORES, 1));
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
        from: String::new(),
        priority: Priority::Normal,
        started: 0,
        suspension: None,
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
/// A host with 82% of its 48G free, as macOS counts it, and 25G reserved by
/// jobs that have yet to take it, has room for a cargo run's 5G.
#[test]
fn a_host_with_its_free_share_past_the_reserved_memory_takes_a_cargo_run() {
    let scratch = Scratch::new("memory-free-share");
    let places = scratch.places();
    let hosts = [capacity("mac", 40)];
    let _running: Vec<Reservation> = (0..5)
        .map(|_| take(&places, &ask(Job::Cargo, &hosts, None)))
        .collect();
    let held = take_at_once(&places, &hosts, (Job::Cargo, 0), free(48 * GIB * 82 / 100));
    assert_eq!(held.host, "mac");
}

/// A job books its number of cores, and a simulator job books it for each
/// device it boots.
#[test]
fn a_job_books_the_number_in_its_booking_for_itself_and_for_each_device() {
    let scratch = Scratch::new("cores-booking");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let one = Booking::flagged(1).unwrap();
    let mut asked = ask(Job::Cargo, &hosts, None);
    asked.booking = &one;
    assert_eq!(take(&places, &asked).cores, 1);
    let mut shots = ask(Job::Simulator, &hosts, None);
    shots.booking = &one;
    shots.simulators = 3;
    let held = take(&places, &shots);
    assert_eq!((held.cores, held.devices), (3, 3));
    let ledger = read(&places).unwrap();
    assert!(
        ledger
            .reserved
            .iter()
            .all(|held| held.from == "`--cores 1`")
    );
}

/// A job asked while builds is paused says so and books nothing; it books
/// once builds resumes, and a job that runs already keeps its cores.
#[test]
fn a_job_asked_while_builds_is_paused_waits_and_starts_after_resume() {
    let scratch = Scratch::new("cores-paused");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    let running = take(&places, &ask(Job::Cargo, &hosts, None));
    crate::pause::set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    assert_eq!(
        read(&places).unwrap().reserved.len(),
        1,
        "the pause stops no running job"
    );
    let (said, heard) = channel::<String>();
    let asking = {
        let places = places.clone();
        std::thread::spawn(move || {
            let hosts = [capacity("mac", 8)];
            let reserved = reserve_polling(
                &places,
                &ask(Job::Xcodebuild, &hosts, None),
                &|words| {
                    said.send(words).ok();
                },
                &|| false,
                (POLL, STOP_WITHIN),
            );
            reserved.unwrap().expect("nothing stopped the wait").cores
        })
    };
    let words = heard.recv().unwrap();
    assert!(
        words.contains("builds is paused by grid-coordinator") && words.contains("fix builds"),
        "{words}"
    );
    assert_eq!(
        read(&places).unwrap().reserved.len(),
        1,
        "the paused job books nothing"
    );
    crate::pause::clear(&places).unwrap();
    assert_eq!(asking.join().unwrap(), 4);
    drop(running);
}

/// A job that waits in line when builds is paused books nothing, though the
/// cores it waits for free up, and books once builds resumes.
#[test]
fn a_job_waiting_in_line_when_builds_is_paused_books_nothing_until_resume() {
    let scratch = Scratch::new("cores-paused-in-line");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let running = take(&places, &ask(Job::Cargo, &hosts, None));
    let (said, heard) = channel::<String>();
    let waiting = {
        let places = places.clone();
        std::thread::spawn(move || {
            let hosts = [capacity("mac", 4)];
            reserve_polling(
                &places,
                &ask(Job::Xcodebuild, &hosts, None),
                &|words| {
                    said.send(words).ok();
                },
                &|| false,
                (POLL, STOP_WITHIN),
            )
            .unwrap()
            .expect("nothing stopped the wait")
            .cores
        })
    };
    // The job waits in line for the cores of the running one.
    assert!(heard.recv().unwrap().contains("ahead in line"));
    crate::pause::set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    drop(running);
    assert!(heard.recv().unwrap().contains("builds is paused"));
    assert!(read(&places).unwrap().reserved.is_empty());
    crate::pause::clear(&places).unwrap();
    assert_eq!(waiting.join().unwrap(), 4);
}

/// The stopper that every job of a test shares, which records each signal.
fn recorder() -> Arc<Recording> {
    Arc::new(Recording::default())
}

/// <asked> as a job of <standing> that books <cores> cores and sends its
/// signals through <recorder>.
fn with_recorder<'a>(
    asked: Ask<'a>,
    booking: &'a Booking,
    standing: Standing,
    stopper: &'a (dyn Fn(&str) -> Arc<dyn crate::job_signal::Stopper> + Sync),
) -> Ask<'a> {
    Ask {
        booking,
        standing,
        stopper,
        ..asked
    }
}

/// The id of the reservation <held>, which its commands carry.
fn id_in(held: &Reservation) -> String {
    id_of(&held.path)
}

/// The cores a person's job needs come from the free cores first, and a host
/// with them free has no job suspended.
#[test]
fn a_person_job_takes_free_cores_and_suspends_nothing() {
    let scratch = Scratch::new("bump-free");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let two = Booking::flagged(2).unwrap();
    let _running = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &two,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    let four = Booking::flagged(4).unwrap();
    let person = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &four,
            Standing::of(Priority::Normal, true),
            &stopper,
        ),
    );
    assert_eq!(person.cores, 4);
    assert!(rec.sent().is_empty());
    assert!(
        read(&places)
            .unwrap()
            .reserved
            .iter()
            .all(|held| held.suspension.is_none())
    );
}

/// A person's job on a full host suspends one job, the newest of the lowest
/// priority, starts once it has stopped, and resumes it when the person's job
/// ends. The host's reserved cores never pass its own.
#[test]
fn a_person_job_on_a_full_host_suspends_the_newest_job_and_resumes_it_at_its_end() {
    let scratch = Scratch::new("bump-full");
    let places = scratch.places();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    let hosts = [capacity("mac", 8)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let four = Booking::flagged(4).unwrap();
    let older = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &four,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    let newer = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &four,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    let person = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &four,
            Standing::of(Priority::Normal, true),
            &stopper,
        ),
    );
    // The person's job started at once, on the cores of the newer job.
    let (me, victim, spared) = (id_in(&person), id_in(&newer), id_in(&older));
    let ledger = read(&places).unwrap();
    let suspended: Vec<_> = ledger
        .reserved
        .iter()
        .filter_map(|held| {
            held.suspension
                .as_ref()
                .map(|suspension| (held.id.clone(), suspension.clone()))
        })
        .collect();
    assert_eq!(
        suspended,
        [(victim.clone(), Suspension::Stopped { by: me.clone() })]
    );
    assert_eq!(ledger.reserved_on()["mac"].cores, 8);
    assert!(rec.sent().contains(&(victim.clone(), Action::Stop)));
    assert!(!rec.sent().iter().any(|(id, _)| *id == spared));
    // `host list` says what the suspended job waits for.
    let lines = lines(&places, &hosts).unwrap().join("\n");
    assert!(lines.contains("suspended until a test ends"), "{lines}");
    drop(person);
    assert!(rec.wait_for(&victim, Action::Continue));
    assert!(
        read(&places)
            .unwrap()
            .reserved
            .iter()
            .all(|held| held.suspension.is_none())
    );
    assert_eq!(read(&places).unwrap().reserved_on()["mac"].cores, 8);
}

/// The fewest jobs that free the cores go, even when the newest jobs are
/// small: the one large job, not the two small ones.
#[test]
fn a_person_job_suspends_the_fewest_jobs_that_free_its_cores() {
    let scratch = Scratch::new("bump-fewest");
    let places = scratch.places();
    let hosts = [capacity("mac", 6)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let (one, four) = (Booking::flagged(1).unwrap(), Booking::flagged(4).unwrap());
    let large = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &four,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    let _small = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &one,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    let _smaller = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &one,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    let person = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &four,
            Standing::of(Priority::Normal, true),
            &stopper,
        ),
    );
    assert_eq!(person.cores, 4);
    let stopped: Vec<String> = rec.sent().into_iter().map(|(id, _)| id).collect();
    assert_eq!(stopped, [id_in(&large)]);
}

/// Jobs of the first priority go after those of the normal one, and a job of
/// the person's priority never goes.
#[test]
fn a_person_job_suspends_the_lowest_priority_first_and_never_the_persons() {
    let scratch = Scratch::new("bump-priority");
    let places = scratch.places();
    let hosts = [capacity("mac", 6)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let two = Booking::flagged(2).unwrap();
    let normal = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &two,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    let _first = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &two,
            Standing::waits(Priority::First),
            &stopper,
        ),
    );
    let _theirs = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &two,
            Standing::waits(Priority::Person),
            &stopper,
        ),
    );
    let person = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &two,
            Standing::of(Priority::Normal, true),
            &stopper,
        ),
    );
    assert_eq!(person.cores, 2);
    let stopped: Vec<String> = rec.sent().into_iter().map(|(id, _)| id).collect();
    assert_eq!(stopped, [id_in(&normal)]);
}

/// A person's job books more than 4 cores, up to the host's, and a job that
/// is not the person's books 1, 2 or 4.
#[test]
fn only_a_person_job_books_other_numbers_of_cores() {
    assert!(Booking::flagged(8).is_err());
    let booking = Booking::flagged_for_person(std::num::NonZeroU32::new(8).unwrap());
    assert_eq!(booking.cores, 8);
    let scratch = Scratch::new("bump-many");
    let places = scratch.places();
    let hosts = [capacity("mac", 10)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let person = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &booking,
            Standing::of(Priority::Normal, true),
            &stopper,
        ),
    );
    assert_eq!(person.cores, 8);
    // A host with fewer cores gives its own.
    let small = [capacity("mac", 6)];
    let scratch = Scratch::new("bump-many-small");
    let places = scratch.places();
    let person = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &small, None),
            &booking,
            Standing::of(Priority::Normal, true),
            &stopper,
        ),
    );
    assert_eq!(person.cores, 6);
}

/// A person's simulator step books one core for each device.
#[test]
fn a_person_simulator_step_books_one_core_for_each_device() {
    let scratch = Scratch::new("bump-simulator");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let held = take_with(
        &places,
        &hosts,
        &stopper,
        Standing::of(Priority::Normal, true),
        2,
    );
    assert_eq!((held.cores, held.devices), (2, 2));
}

/// A simulator job of <simulators> devices at <standing>, with 31 GiB free.
fn take_with(
    places: &Places,
    hosts: &[Capacity],
    stopper: &(dyn Fn(&str) -> Arc<dyn crate::job_signal::Stopper> + Sync),
    standing: Standing,
    simulators: usize,
) -> Reservation {
    let reading = |_: &str| Ok(free(64 * GIB));
    let mut asked = ask(Job::Simulator, hosts, None);
    asked.simulators = simulators;
    asked.memory = &reading;
    asked.standing = standing;
    asked.stopper = stopper;
    reserve_polling(
        places,
        &asked,
        &|said| panic!("{said}"),
        &|| false,
        (POLL, STOP_WITHIN),
    )
    .unwrap()
    .expect("nothing stopped the wait")
}

/// A person's job runs while builds is paused, and a job of anyone else
/// waits.
#[test]
fn a_person_job_runs_while_builds_is_paused() {
    let scratch = Scratch::new("bump-paused");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    crate::pause::set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    let person = take(
        &places,
        &Ask {
            standing: Standing::of(Priority::Normal, true),
            ..ask(Job::Cargo, &hosts, None)
        },
    );
    assert_eq!(person.cores, JOB_CORES);
}

/// A suspended job whose processes do not stop leaves the person's job
/// unstarted: the person's job fails, and the reservation it made ends.
#[test]
fn a_person_job_fails_when_a_suspended_job_does_not_stop() {
    let scratch = Scratch::new("bump-stuck");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let four = Booking::flagged(4).unwrap();
    let running = take(
        &places,
        &with_recorder(
            ask(Job::Cargo, &hosts, None),
            &four,
            Standing::waits(Priority::Normal),
            &stopper,
        ),
    );
    rec.fails.store(true, Ordering::SeqCst);
    let asked = with_recorder(
        ask(Job::Cargo, &hosts, None),
        &four,
        Standing::of(Priority::Normal, true),
        &stopper,
    );
    let error = reserve_polling(
        &places,
        &asked,
        &|_| {},
        &|| false,
        (POLL, std::time::Duration::from_millis(300)),
    )
    .unwrap_err()
    .text();
    assert!(
        error.contains("a test could not be stopped") && error.contains("the host does not answer"),
        "{error}"
    );
    // Only the running job is in the ledger, and it is not suspended.
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved.len(), 1);
    assert!(ledger.reserved[0].suspension.is_none());
    drop(running);
}

/// The time a job stood still does not count as quiet time.
#[test]
fn the_time_a_job_stands_still_is_not_quiet_time() {
    let suspended = Suspended::default();
    let began = Instant::now();
    suspended.stop();
    std::thread::sleep(Duration::from_millis(60));
    suspended.go_on();
    let quiet = suspended.quiet_since(began);
    let all = began.elapsed();
    assert!(
        quiet + Duration::from_millis(60) <= all,
        "{quiet:?} of {all:?}"
    );
}

/// <words> as the arguments of `builds app-build`.
fn build_args(words: &[&str]) -> crate::args::Args {
    crate::args::Args::of(
        crate::command::Command::AppBuild(crate::command::app_build::Build),
        &words
            .iter()
            .map(|word| word.to_string())
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

/// `--person` marks the run, with the cores of `--cores` when it has them,
/// and `--cores` with no `--person` is refused.
#[test]
fn a_build_is_the_persons_only_with_person_and_may_name_cores_only_then() {
    let args = build_args(&["demo", "HEAD", "macos"]);
    assert_eq!(Person::of_args(&args).unwrap(), None);
    let args = build_args(&["demo", "HEAD", "macos", "--person"]);
    assert_eq!(
        Person::of_args(&args).unwrap(),
        Some(Person { cores: None })
    );
    let args = build_args(&["demo", "HEAD", "macos", "--person", "--cores", "9"]);
    assert_eq!(
        Person::of_args(&args).unwrap(),
        Some(Person {
            cores: std::num::NonZeroU32::new(9)
        })
    );
    let args = build_args(&["demo", "HEAD", "macos", "--cores", "2"]);
    let error = Person::of_args(&args).unwrap_err().text();
    assert!(error.contains("add --person"), "{error}");
}

/// A job that stands still starts no command: its gate stays shut until it
/// goes on.
#[test]
fn a_job_that_stands_still_starts_no_command_until_it_goes_on() {
    let suspended = Arc::new(Suspended::default());
    suspended.stop();
    let (ready, ready_heard) = channel::<()>();
    let (started, started_heard) = channel::<Instant>();
    let waiting = {
        let suspended = suspended.clone();
        std::thread::spawn(move || {
            ready.send(()).unwrap();
            suspended.wait_until_running().unwrap();
            started.send(Instant::now()).unwrap();
        })
    };
    ready_heard.recv().unwrap();
    let before = Instant::now();
    suspended.go_on();
    // The thread went past the gate only after the job went on.
    assert!(started_heard.recv().unwrap() >= before);
    waiting.join().unwrap();
}
