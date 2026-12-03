use super::*;
use crate::job_signal::Recording;
use crate::testing::Scratch;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender, channel};

/// The cores the jobs of these tests book.
const JOB_CORES: u32 = 4;

static BOOKING: std::sync::LazyLock<Booking> =
    std::sync::LazyLock::new(|| Booking::flagged(JOB_CORES).unwrap());

/// The memory pressure of a host at rest.
fn calm(_host: &str) -> Result<Pressure> {
    Ok(Pressure::Normal)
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
        worktree: None,
        hosts,
        preferred,
        simulators: 0,
        pressure: &calm,
        stopper: &|_| Recording::standing_by(),
    }
}

/// How often a test's job that waits for memory pressure reads it again.
const POLL: std::time::Duration = std::time::Duration::from_millis(20);

fn take(places: &Places, ask: &Ask) -> Reservation {
    reserve_polling(places, ask, &|_| {}, &|| false, (POLL, STOP_WITHIN))
        .unwrap()
        .expect("nothing stopped the wait")
}

/// The reservation of <job>, which may boot <simulators> devices, on hosts
/// under <pressure>, taken without a wait: a wait fails the test.
fn take_at_once(
    places: &Places,
    hosts: &[Capacity],
    (job, simulators): (Job, usize),
    pressure: Pressure,
) -> Reservation {
    let pressure = |_: &str| Ok(pressure);
    let mut asked = ask(job, hosts, None);
    asked.simulators = simulators;
    asked.pressure = &pressure;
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
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 8);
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
    let pressed = Arc::new(AtomicBool::new(false));
    start_waiter_with(places, hosts, (job, priority, &pressed), name, got)
}

/// `start_waiter` for hosts whose memory pressure is warning while <pressed>
/// is set and normal otherwise, read each time the job looks for room.
fn start_waiter_with(
    places: &Places,
    hosts: &[Capacity],
    (job, priority, pressed): (Job, Priority, &Arc<AtomicBool>),
    name: &'static str,
    got: &Sender<&'static str>,
) -> std::thread::JoinHandle<Reservation> {
    let (places, hosts, got, pressed) = (
        places.clone(),
        hosts.to_vec(),
        got.clone(),
        Arc::clone(pressed),
    );
    let (said, waits): (Sender<()>, Receiver<()>) = channel();
    let handle = std::thread::spawn(move || {
        let pressure = |_: &str| {
            Ok(if pressed.load(Ordering::SeqCst) {
                Pressure::Warning
            } else {
                Pressure::Normal
            })
        };
        let mut asked = ask(job, &hosts, None);
        asked.standing = Standing::waits(priority);
        asked.pressure = &pressure;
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
                let on = read(&places).unwrap().reserved_on()["mac"];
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
    std::fs::write(&file, "mac\t8\ta run that ended\ta test\n").unwrap();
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
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    assert_eq!(
        lines(&places, &hosts).unwrap(),
        ["mac has 0 of 8 cores reserved"]
    );
    let held = take(&places, &ask(Job::Cargo, &hosts, None));
    let said = lines(&places, &hosts).unwrap();
    assert_eq!(
        said,
        ["mac has 4 of 8 cores reserved (a test: 4 cores from `--cores 4`)"]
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
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 14);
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
    assert!(read(&places).unwrap().reserved_on()["mac"] <= 9);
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
fn a_host_under_pressure_holds_a_job_until_the_pressure_falls_with_no_change_to_the_ledger() {
    let scratch = Scratch::new("pressure-frees");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let _holder = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let pressed = Arc::new(AtomicBool::new(true));
    let (got, received) = channel();
    let waiter = start_waiter_with(
        &places,
        &hosts,
        (Job::Gradle, Priority::Normal, &pressed),
        "gradle",
        &got,
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 1);
    pressed.store(false, Ordering::SeqCst);
    assert_eq!(received.recv(), Ok("gradle"));
    drop(waiter.join().unwrap());
}

#[test]
fn a_person_job_runs_on_a_host_under_pressure() {
    let scratch = Scratch::new("pressure-person");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let _holder = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let held = take_with(
        &places,
        &hosts,
        &|_| Recording::standing_by(),
        Standing::of(Priority::Normal, true),
        0,
        Pressure::Critical,
    );
    assert_eq!(held.host, "mac");
}

/// A host admits a job while its pressure is normal, and a host with no
/// reservation admits at any pressure.
#[test]
fn a_host_admits_a_job_only_at_normal_pressure() {
    let hosts = [capacity("mac", 14)];
    let asked = ask(Job::Cargo, &hosts, None);
    let held = Held {
        pid: 1,
        id: "1.0".to_string(),
        host: "mac".to_string(),
        cores: 4,
        what: "a test".to_string(),
        worktree: None,
        from: String::new(),
        priority: Priority::Normal,
        started: 100,
        suspension: None,
    };
    let running = Ledger {
        reserved: vec![held],
        waiting: Vec::new(),
    };
    let admits = |ledger: &Ledger, pressure: Pressure| {
        let pressures = HashMap::from([("mac".to_string(), pressure)]);
        rooms(&asked, ledger, &pressures, (&[], &[]))[0].admits
    };
    assert!(admits(&running, Pressure::Normal));
    assert!(!admits(&running, Pressure::Warning));
    assert!(!admits(&running, Pressure::Critical));
    assert!(admits(&Ledger::default(), Pressure::Critical));
}

/// A host at normal pressure starts each job that its free cores cover with
/// no wait between starts.
#[test]
fn a_host_at_normal_pressure_starts_every_job_its_cores_cover_at_once() {
    let scratch = Scratch::new("pressure-no-gap");
    let places = scratch.places();
    let hosts = [capacity("mac", 12)];
    let held: Vec<Reservation> = (0..3)
        .map(|_| take_at_once(&places, &hosts, (Job::Cargo, 0), Pressure::Normal))
        .collect();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 12);
    drop(held);
}

#[test]
fn a_job_behind_one_that_waits_for_a_host_keeps_off_it() {
    let scratch = Scratch::new("pressure-order");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let pressed = Arc::new(AtomicBool::new(true));
    let holder = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let (got, received) = channel();
    let first = start_waiter_with(
        &places,
        &hosts,
        (Job::Gradle, Priority::Normal, &pressed),
        "gradle",
        &got,
    );
    let second = start_waiter_with(
        &places,
        &hosts,
        (Job::Simulator, Priority::Normal, &pressed),
        "simulator",
        &got,
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 2);
    drop(holder);
    pressed.store(false, Ordering::SeqCst);
    assert_eq!(received.recv(), Ok("gradle"));
    assert_eq!(received.recv(), Ok("simulator"));
    drop((first.join().unwrap(), second.join().unwrap()));
}

#[test]
fn a_host_whose_memory_cannot_be_read_fails_the_wait() {
    let scratch = Scratch::new("memory-unread");
    let places = scratch.places();
    let hosts = [capacity("m1", 10)];
    let unread = |_: &str| -> Result<Pressure> { fail!("m1 did not answer") };
    let mut asked = ask(Job::Cargo, &hosts, None);
    asked.pressure = &unread;
    let said = reserve_polling(&places, &asked, &|_| {}, &|| false, (POLL, STOP_WITHIN))
        .unwrap_err()
        .text();
    assert!(said.contains("m1 did not answer"), "{said}");
    assert!(read(&places).unwrap().waiting.is_empty());
}

#[test]
fn a_step_reserves_the_cores_of_each_simulator_device_it_may_boot() {
    let scratch = Scratch::new("cores-devices");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let held = take_at_once(&places, &hosts, (Job::Simulator, 3), Pressure::Normal);
    assert_eq!((held.cores, held.devices), (3 * JOB_CORES, 3));
}

/// A cargo run that waits behind every job placed now: its record in the
/// ledger, which a test wrote.
fn queue_cargo(places: &Places, host: &str) {
    let dir = dir_of(places);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!(
            "waiting.{:040}.{}.0",
            u128::MAX,
            std::process::id()
        )),
        format!("normal\tcargo\t4\ta test\t\t{host}\n"),
    )
    .unwrap();
}

/// The devices that a shots step of three takes on a host of <cores> cores
/// that <held> cargo runs hold, with a cargo run queued when <queued> is set.
fn shots_devices(name: &str, cores: u32, held: usize, queued: bool) -> usize {
    let scratch = Scratch::new(name);
    let places = scratch.places();
    let hosts = [capacity("mac", cores)];
    let _running: Vec<_> = (0..held)
        .map(|_| take(&places, &ask(Job::Cargo, &hosts, None)))
        .collect();
    if queued {
        queue_cargo(&places, "mac");
    }
    take_at_once(&places, &hosts, (Job::Simulator, 3), Pressure::Normal).devices
}

/// A shots step takes extra devices only from cores that no waiting job can
/// use: an idle host with nothing queued gives all three, a queued cargo run
/// keeps its cores, and a host with two cargo runs gives the one device its
/// free cores hold.
macro_rules! shots_devices_are {
    ($($name:ident: ($held:expr, $queued:expr) => $devices:expr,)*) => {
        $(
            #[test]
            fn $name() {
                assert_eq!(shots_devices(stringify!($name), 14, $held, $queued), $devices);
            }
        )*
    };
}

shots_devices_are! {
    an_idle_host_gives_a_shots_step_three_devices: (0, false) => 3,
    a_queued_cargo_run_keeps_its_cores_from_a_shots_step: (0, true) => 2,
    two_cargo_runs_leave_a_shots_step_the_one_device_its_cores_hold: (2, false) => 1,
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
    // The 10 cores left start a cargo run that arrives later at once.
    let later = take_at_once(&places, &hosts, (Job::Cargo, 0), Pressure::Normal);
    assert_eq!(later.cores, JOB_CORES);
}

/// The devices and cores that a shots step of <scenes> scenes books with
/// `cores shots ios 1` on this Mac, which has 14 cores and keeps 3 devices.
fn shots_step_books(scenes: usize) -> (usize, u32) {
    let scratch = Scratch::new("cores-scenes");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let one = Booking::listed("shots", "ios", 1).unwrap();
    let mut shots = ask(Job::Simulator, &hosts, None);
    shots.booking = &one;
    shots.simulators = simulators_asked(scenes, || Ok(3)).unwrap();
    let held = take(&places, &shots);
    (held.devices, held.cores)
}

/// A shots step books the cores of the devices its host keeps, not of its
/// scenes.
#[test]
fn a_shots_step_of_14_scenes_books_the_3_devices_its_host_keeps() {
    assert_eq!(shots_step_books(14), (3, 3));
}

#[test]
fn a_shots_step_of_2_scenes_books_2_devices() {
    assert_eq!(shots_step_books(2), (2, 2));
}

#[test]
fn a_step_that_takes_no_pictures_does_not_read_its_hosts_devices() {
    assert_eq!(simulators_asked(0, || panic!("read")).unwrap(), 0);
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
    assert_eq!(ledger.reserved_on()["mac"], 8);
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
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 8);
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
        Pressure::Normal,
    );
    assert_eq!((held.cores, held.devices), (2, 2));
}

/// A simulator job of <simulators> devices at <standing>, on hosts under
/// <pressure>.
fn take_with(
    places: &Places,
    hosts: &[Capacity],
    stopper: &(dyn Fn(&str) -> Arc<dyn crate::job_signal::Stopper> + Sync),
    standing: Standing,
    simulators: usize,
    pressure: Pressure,
) -> Reservation {
    let pressure = |_: &str| Ok(pressure);
    let mut asked = ask(Job::Simulator, hosts, None);
    asked.simulators = simulators;
    asked.pressure = &pressure;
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

/// A job's process runs 5 nice values below the process that started it once
/// it holds its reservation, whatever that process runs at, and the words that
/// start its host commands say so; the person's job is not lowered. A test
/// runs in a process of its own, so lowering it hurts no other test, and the
/// test starts from nice 5, where an agent's session runs.
#[test]
fn a_job_runs_5_below_its_starter_and_the_persons_job_is_left_as_it_is() {
    let nice = || unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
    if nice() < 5 {
        assert_eq!(unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 5) }, 0);
    }
    let scratch = Scratch::new("nice-person");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let person = Ask {
        standing: Standing::of(Priority::Normal, true),
        ..ask(Job::Cargo, &hosts, None)
    };
    let before = nice();
    let first = take(&places, &person);
    assert_eq!(
        (nice(), first.niced(vec!["x".into()])),
        (before, vec!["x".into()])
    );
    let second = take(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(nice(), before + NICE);
    assert_eq!(second.niced(vec!["x".into()]), ["nice", "-n", "5", "x"]);
}
