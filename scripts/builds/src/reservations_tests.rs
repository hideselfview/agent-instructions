use super::*;
use crate::job_signal::Recording;
use crate::testing::Scratch;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// The cores the jobs of these tests book.
const JOB_CORES: u32 = 4;

static BOOKING: std::sync::LazyLock<Booking> =
    std::sync::LazyLock::new(|| Booking::flagged(JOB_CORES).unwrap());

static TWO: std::sync::LazyLock<Booking> =
    std::sync::LazyLock::new(|| Booking::flagged(2).unwrap());

const GB: u64 = 1 << 30;

/// The memory of a host that builds can book <bookable> GB of, with no
/// Gradle daemon, whose warm things book the sizes measured by hand.
fn host_memory(bookable: u64) -> HostMemory {
    HostMemory {
        measured: Measured {
            total: bookable * GB,
            reserve: 0,
            gradle_running: false,
            devices: Default::default(),
            pressure: crate::host_memory::Pressure::Normal,
        },
        warm: crate::bookings::Warm::default(),
        keeps_simulators: true,
    }
}

/// A host with more memory than the jobs of a test book.
fn roomy(_host: &str) -> Result<HostMemory> {
    Ok(host_memory(64))
}

/// A host that builds can book 10 GB of.
fn tight(_host: &str) -> Result<HostMemory> {
    Ok(host_memory(10))
}

fn capacity(host: &str, cores: u32) -> Capacity {
    Capacity {
        host: host.to_string(),
        cores,
    }
}

/// A job of <job> that books 1 GB and uses no thing.
fn ask<'a>(job: Job, hosts: &'a [Capacity], preferred: Option<&'a str>) -> Ask<'a> {
    Ask {
        request: Request {
            job,
            booking: &BOOKING,
            busy_at_most: None,
            memory: GB,
            things: Things::default(),
            standing: Standing::waits(Priority::Normal),
            hosts,
            preferred,
            steps: &[],
        },
        what: "a test",
        worktree: None,
        shows_windows_alone: None,
        memory_of: &roomy,
        rule: Rule::named(&format!("{}+mem-100+job-max-none", Rule::DEFAULT_NAME)).unwrap(),
        stopper: &|_| Recording::standing_by(),
        shut_down: &|shut| crate::fail!("the test shuts down no device: {shut:?}"),
    }
}

fn take(places: &Places, ask: &Ask) -> Reservation {
    // The live rule is read from <places>, where a test may have written one.
    let ask = Ask {
        rule: Rule::live(places).unwrap(),
        ..*ask
    };
    reserve(places, &ask, &|_| {}, &|| false)
        .unwrap()
        .expect("nothing stopped the wait")
}

/// The reservation of <ask>, taken without a wait: a wait fails the test.
fn take_at_once(places: &Places, ask: &Ask) -> Reservation {
    let ask = Ask {
        rule: Rule::live(places).unwrap(),
        ..*ask
    };
    reserve(places, &ask, &|said| panic!("{said}"), &|| false)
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
    assert_eq!((first.host.as_str(), first.cores()), ("mac", 4));
    assert_eq!((second.host.as_str(), second.cores()), ("mac", 4));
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
    start_waiter_with(places, hosts, (job, priority, GB), name, got)
}

/// Starts a thread that takes the reservation <asked> makes of <hosts>,
/// and returns once the job says it waits: the thread, which ends with the
/// reservation, and the receiver that hears when the job got it.
fn start_waiting(
    places: &Places,
    hosts: &[Capacity],
    asked: fn(&[Capacity]) -> Ask<'_>,
) -> (std::thread::JoinHandle<Reservation>, Receiver<()>) {
    let (places, hosts) = (places.clone(), hosts.to_vec());
    let (said, waits) = channel();
    let (got, started) = channel();
    let handle = std::thread::spawn(move || {
        let held = reserve(
            &places,
            &asked(&hosts),
            &|_| {
                said.send(()).ok();
            },
            &|| false,
        )
        .unwrap()
        .expect("nothing stopped the wait");
        got.send(()).unwrap();
        held
    });
    waits.recv().expect("the job says it waits");
    (handle, started)
}

/// `start_waiter` for a job that books <memory> on hosts that builds can
/// book 10 GB of (`tight`).
fn start_waiter_with(
    places: &Places,
    hosts: &[Capacity],
    (job, priority, memory): (Job, Priority, u64),
    name: &'static str,
    got: &Sender<&'static str>,
) -> std::thread::JoinHandle<Reservation> {
    let (places, hosts, got) = (places.clone(), hosts.to_vec(), got.clone());
    let (said, waits): (Sender<()>, Receiver<()>) = channel();
    let handle = std::thread::spawn(move || {
        let mut asked = ask(job, &hosts, None);
        asked.request.standing = Standing::waits(priority);
        asked.request.memory = memory;
        asked.memory_of = &tight;
        let reserved = reserve(
            &places,
            &asked,
            &|_| {
                said.send(()).ok();
            },
            &|| false,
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

/// Writes `before-2026-12-08`, the rule before 2026-12-08, as the live rule of
/// <places>, for a test of what that rule does.
fn before_2026_12_08(places: &Places) {
    std::fs::write(places.live_rule_file(), "before-2026-12-08\n").unwrap();
}

#[test]
fn the_preferred_host_is_taken_while_it_fits_and_the_one_with_most_room_otherwise() {
    let scratch = Scratch::new("cores-warm");
    let places = scratch.places();
    before_2026_12_08(&places);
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

/// Under the live rule's `cargo-m1`, a cargo run goes to m1 while m1 has the
/// cores it starts with and the memory it books, whichever host is warm, and
/// to this Mac when m1 has not; a step of an app build keeps going to its
/// preferred host.
#[test]
fn a_cargo_run_goes_to_m1_while_it_has_room_and_here_when_it_has_not() {
    let scratch = Scratch::new("cores-cargo-m1");
    let places = scratch.places();
    let hosts = [capacity(crate::host::LOCAL, 14), capacity("m1", 10)];
    let warm_here = Some(crate::host::LOCAL);
    let first = take(&places, &ask(Job::Cargo, &hosts, warm_here));
    let second = take(&places, &ask(Job::Cargo, &hosts, warm_here));
    assert_eq!([first.host.as_str(), second.host.as_str()], ["m1", "m1"]);
    // m1 has 2 cores left, and a run whose tools take a core count starts
    // on 2 free cores, so a third fits.
    let third = take(&places, &ask(Job::Cargo, &hosts, warm_here));
    assert_eq!(third.host, "m1");
    let fourth = take(&places, &ask(Job::Cargo, &hosts, warm_here));
    assert_eq!(fourth.host, crate::host::LOCAL, "m1 has no cores left");
    let step = take(&places, &ask(Job::Xcodebuild, &hosts, warm_here));
    assert_eq!(
        step.host,
        crate::host::LOCAL,
        "a step goes to its warm host"
    );
}

#[test]
fn a_job_asks_for_at_most_the_cores_of_the_host() {
    let scratch = Scratch::new("cores-small-host");
    let places = scratch.places();
    let hosts = [capacity("tiny", 2)];
    let reserved = take(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(reserved.cores(), 2);
    assert_eq!(capacity("tiny", 1).request(JOB_CORES), 1);
}

/// A later job starts on a host with room for it while a job ahead of it
/// in line waits for more of that host's cores.
#[test]
fn a_later_job_takes_the_room_a_job_ahead_of_it_waits_for() {
    let scratch = Scratch::new("cores-pass");
    let places = scratch.places();
    let hosts = [capacity("mac", 6)];
    let holder = take(&places, &ask(Job::Cargo, &hosts, None));
    let (got, received) = channel();
    let first = start_waiter(
        &places,
        &hosts,
        (Job::Simulator, Priority::Normal),
        "first",
        &got,
    );
    // 2 cores are free, fewer than the 4 the step in the simulator waits
    // for; the later job asks for at most 2.
    let mut later = ask(Job::Cargo, &hosts, None);
    later.request.booking = &*TWO;
    let passed = take_at_once(&places, &later);
    assert_eq!(passed.cores(), 2);
    drop((holder, passed));
    assert_eq!(received.recv(), Ok("first"));
    drop(first.join().unwrap());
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

/// A job that waits while each of its hosts is full looks at every one of
/// them each time the ledger changes: it starts on whichever frees first,
/// not on the host that had the most room when it asked.
#[test]
fn a_waiting_job_starts_on_whichever_of_its_hosts_frees_first() {
    let scratch = Scratch::new("cores-any-host");
    let places = scratch.places();
    let hosts = [capacity("mac", 8), capacity("m1", 4)];
    let mac = [
        take(&places, &ask(Job::Cargo, &hosts, Some("mac"))),
        take(&places, &ask(Job::Cargo, &hosts, Some("mac"))),
    ];
    let m1 = take(&places, &ask(Job::Cargo, &hosts, Some("m1")));
    assert_eq!(
        [mac[0].host.as_str(), mac[1].host.as_str(), m1.host.as_str()],
        ["mac", "mac", "m1"]
    );
    let (got, received) = channel();
    let waits = start_waiter(
        &places,
        &hosts,
        (Job::Cargo, Priority::Normal),
        "waits",
        &got,
    );
    drop(m1);
    assert_eq!(received.recv(), Ok("waits"));
    let started = waits.join().unwrap();
    assert_eq!(started.host, "m1");
    drop(mac);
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
    assert_eq!(take(&places, &ask(Job::Cargo, &hosts, None)).cores(), 4);
}

#[test]
fn the_lines_say_each_hosts_reserved_and_total_cores_and_who_waits() {
    let scratch = Scratch::new("cores-lines");
    let places = scratch.places();
    let hosts = [capacity("mac", 8), capacity("m2", 4)];
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    let memory_of = |host: &str| match host {
        "mac" => roomy(host),
        _ => crate::fail!("m2 does not answer"),
    };
    assert_eq!(
        lines(&places, &hosts, &memory_of).unwrap(),
        [
            "mac has 0 of 8 cores reserved and 0M of its 64.0G of bookable memory booked",
            "m2 has 0 of 4 cores reserved, and its memory did not read: m2 does not answer"
        ]
    );
    let held = take(&places, &ask(Job::Cargo, &hosts[..1], None));
    assert_eq!(
        lines(&places, &hosts[..1], &memory_of).unwrap(),
        [
            "mac has 4 of 8 cores reserved and 512M of its 64.0G of bookable memory booked (a test: 4 cores from `--cores 4`, 512M)"
        ]
    );
    drop(held);
}

/// Rule 2 of the person's decision 1219: a booted device no job runs in
/// books what its processes use now, and the host's line names it with
/// that memory.
#[test]
fn an_idle_device_books_what_its_processes_use_now() {
    let scratch = Scratch::new("cores-lines-idle");
    let places = scratch.places();
    before_2026_12_08(&places);
    let hosts = [capacity("mac", 8)];
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    saw(&places, &[("builds-1", true), ("builds-2", false)]);
    let memory_of = |_: &str| {
        let mut memory = host_memory(64);
        memory.measured.devices =
            std::collections::BTreeMap::from([("UDID-builds-1".to_string(), 11 * GB)]);
        Ok(memory)
    };
    assert_eq!(
        lines(&places, &hosts, &memory_of).unwrap(),
        [
            "mac has 0 of 8 cores reserved and 11.0G of its 64.0G of bookable memory booked (builds-1: idle, 11.0G; builds-2: shut down)"
        ]
    );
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

/// A step in the simulator waits while fewer cores than it books are free,
/// and starts with all of them once they are.
#[test]
fn a_job_waits_while_fewer_cores_than_it_books_are_free() {
    let scratch = Scratch::new("cores-two-free");
    let places = scratch.places();
    let hosts = [capacity("mac", 10)];
    let first = take(&places, &ask(Job::Cargo, &hosts, None));
    let second = take(&places, &ask(Job::Cargo, &hosts, None));
    let (got, received) = channel();
    // Two cores are free, fewer than the job's 4.
    let waiter = start_waiter(
        &places,
        &hosts,
        (Job::Simulator, Priority::Normal),
        "third",
        &got,
    );
    assert_eq!(read(&places).unwrap().waiting.len(), 1);
    drop(first);
    assert_eq!(received.recv(), Ok("third"));
    let third = waiter.join().unwrap();
    assert_eq!(third.cores(), 4);
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 8);
    drop((second, third));
}

#[test]
fn a_job_passes_over_a_preferred_host_without_the_cores_it_books() {
    let scratch = Scratch::new("cores-prefer-full");
    let places = scratch.places();
    let hosts = [capacity("mac", 14), capacity("m1", 10)];
    let _fill = take(&places, &ask(Job::Cargo, &[capacity("m1", 10)], None));
    let _more = take(&places, &ask(Job::Cargo, &[capacity("m1", 10)], None));
    // m1 has 2 free, fewer than the job's 4, and mac 14.
    let chosen = take(&places, &ask(Job::Cargo, &hosts, Some("m1")));
    assert_eq!((chosen.host.as_str(), chosen.cores()), ("mac", 4));
}

/// A job that books more memory than the host has unbooked waits, holding
/// nothing, and starts when the reservation that books the memory ends.
#[test]
fn a_host_without_the_memory_holds_a_job_until_a_reservation_ends() {
    let scratch = Scratch::new("memory-wait");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let holder = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let (got, received) = channel();
    let waiter = start_waiter_with(
        &places,
        &hosts,
        (Job::Gradle, Priority::Normal, 10 * GB),
        "gradle",
        &got,
    );
    let ledger = read(&places).unwrap();
    assert_eq!((ledger.waiting.len(), ledger.reserved.len()), (1, 1));
    drop(holder);
    assert_eq!(received.recv(), Ok("gradle"));
    drop(waiter.join().unwrap());
}

/// A job that a host's memory keeps out says so in its record: it waits
/// there for memory, would add its 10 GB, and finds 9 GB left to book.
#[test]
fn a_job_kept_out_by_memory_records_memory_with_its_figures() {
    let scratch = Scratch::new("memory-look");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let holder = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let (got, received) = channel();
    let waiter = start_waiter_with(
        &places,
        &hosts,
        (Job::Gradle, Priority::Normal, 10 * GB),
        "gradle",
        &got,
    );
    assert_eq!(
        read(&places).unwrap().waiting[0].looks,
        [Look {
            host: "mac".to_string(),
            reason: WaitReason::Memory,
            adds: 10 * GB,
            left: 9 * GB,
        }]
    );
    drop(holder);
    assert_eq!(received.recv(), Ok("gradle"));
    drop(waiter.join().unwrap());
}

/// A job that a host's cores keep out says so in its record.
#[test]
fn a_job_kept_out_by_cores_records_cores() {
    let scratch = Scratch::new("cores-look");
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
    assert_eq!(
        read(&places).unwrap().waiting[0].looks,
        [Look {
            host: "mac".to_string(),
            reason: WaitReason::Cores,
            adds: GB,
            left: 8 * GB,
        }]
    );
    drop(first);
    assert_eq!(received.recv(), Ok("third"));
    drop(waiter.join().unwrap());
}

/// A look at a host finds cores while its reservations hold them, and
/// memory once one ends and the cores it frees cannot take the job's memory.
#[test]
fn a_look_finds_memory_in_place_of_cores_once_a_job_frees_its_cores() {
    let host = capacity("mac", 8);
    let need = needing(4, 9, Things::default());
    let full = Ledger {
        reserved: vec![held(4, 1, &[], false), held(4, 1, &[], false)],
        waiting: Vec::new(),
    };
    let freed = Ledger {
        reserved: vec![held(4, 1, &[], false)],
        waiting: Vec::new(),
    };
    let looks: Vec<Look> = [&full, &freed]
        .into_iter()
        .map(|ledger| {
            let now = now_of(&host, ledger, 9, &[]);
            now.look(need, now.why_waits(need, false, false))
        })
        .collect();
    assert_eq!(
        looks,
        [
            Look {
                host: "mac".to_string(),
                reason: WaitReason::Cores,
                adds: 9 * GB,
                left: 7 * GB,
            },
            Look {
                host: "mac".to_string(),
                reason: WaitReason::Memory,
                adds: 9 * GB,
                left: 8 * GB,
            },
        ]
    );
}

/// A waiting job's record lists the looks it is given, rewritten in place so
/// that no entry of the ledger's folder changes, and a look that changes
/// nothing writes nothing: the record, made read-only, takes it.
#[test]
fn a_waiting_record_is_rewritten_in_place_only_when_its_looks_change() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let scratch = Scratch::new("waiting-rewrite");
    let dir = dir_of(&scratch.places());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("waiting.1.1.0");
    let mut waiting = Waiting::write(path.clone(), "head\t".to_string()).unwrap();
    let inode = std::fs::metadata(&path).unwrap().ino();
    let looks = vec![Look {
        host: "m1".to_string(),
        reason: WaitReason::Memory,
        adds: 6 * GB,
        left: GB,
    }];
    waiting.rewrite(looks.clone()).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("head\tm1:memory:{}:{GB}\n", 6 * GB)
    );
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    waiting.rewrite(looks).unwrap();
    assert!(waiting.rewrite(Vec::new()).is_err());
}

/// A person's job starts whatever the host's memory.
#[test]
fn a_person_job_runs_on_a_host_without_the_memory() {
    let scratch = Scratch::new("memory-person");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let _holder = take(&places, &ask(Job::Xcodebuild, &hosts, None));
    let mut asked = ask(Job::Cargo, &hosts, None);
    asked.request.standing = Standing::of(Priority::Normal, true);
    asked.request.memory = 20 * GB;
    asked.memory_of = &tight;
    assert_eq!(take_at_once(&places, &asked).host, "mac");
}

/// The reservation of <cores> cores on mac, booking <memory> GB of its own
/// and running in <devices>, the Gradle daemons when <gradle> says so.
fn held(cores: u32, memory: u64, devices: &[&str], gradle: bool) -> Held {
    Held {
        pid: 1,
        id: "1.0".to_string(),
        host: "mac".to_string(),
        cores,
        uses: Use::Run {
            memory: memory * GB,
        },
        named: Named {
            devices: devices.iter().map(|name| name.to_string()).collect(),
            gradle,
            window: None,
        },
        what: "a test".to_string(),
        worktree: None,
        from: String::new(),
        standing: Standing::waits(Priority::Normal),
        started: 100,
        lent: Vec::new(),
        back: Vec::new(),
        suspension: None,
    }
}

/// <now> under the live rule with the line clause: a job keeps off a host
/// that a job ahead of it waits for (`HostNow::kept_by`).
fn under_line(now: HostNow<'_>) -> HostNow<'_> {
    HostNow {
        rule: Rule {
            line_keeps_hosts: true,
            ..Rule::BASE
        },
        ..now
    }
}

/// What mac, with 14 cores and <bookable> GB builds can book, has with the
/// reservations of <ledger> and the devices <devices> (name, and the GB its
/// processes use now when it is booted).
fn now_of<'a>(
    host: &'a Capacity,
    ledger: &'a Ledger,
    bookable: u64,
    devices: &[(&str, Option<u64>)],
) -> HostNow<'a> {
    HostNow {
        host,
        memory: host_memory(bookable),
        free: host
            .cores
            .saturating_sub(ledger.reserved_on().get("mac").copied().unwrap_or(0)),
        busy: ledger.reserved.iter().any(|held| held.cores > 0),
        held: ledger.reserved.iter().collect(),
        devices: devices
            .iter()
            .map(|(name, memory)| DeviceNow {
                name: name.to_string(),
                booted: memory.is_some(),
                memory: memory.map(|gb| gb * GB),
                idle_since: None,
            })
            .collect(),
        unseen_memory: 0,
        unseen_devices: 0,
        rule: Rule::BASE,
    }
}

/// A host's booked memory is each job's own, a running device's size for
/// each device a job runs in, what the processes of each other device use
/// now, a device builds has not seen yet among them, and the Gradle daemons'
/// size once while jobs use them; a stop of idle things books nothing of its
/// own.
#[test]
fn the_booked_memory_counts_jobs_devices_and_daemons() {
    let host = capacity("mac", 14);
    let warm = crate::bookings::Warm::default();
    let ledger = Ledger {
        reserved: vec![
            held(4, 2, &["builds-1"], false),
            held(2, 3, &[], true),
            held(1, 1, &[], true),
            Held {
                uses: Use::Upkeep,
                ..held(0, 0, &["builds-3"], true)
            },
        ],
        waiting: Vec::new(),
    };
    let mut now = now_of(
        &host,
        &ledger,
        64,
        &[
            ("builds-1", Some(12)),
            ("builds-2", Some(11)),
            ("builds-3", Some(5)),
            ("builds-4", None),
        ],
    );
    now.unseen_memory = GB;
    now.unseen_devices = 1;
    assert_eq!(
        now.booked(&[]),
        6 * GB + warm.device_running + 11 * GB + 5 * GB + GB + warm.gradle,
        "two jobs that use the Gradle daemons book them once"
    );
}

/// A host admits a job while the memory booked with it fits in what builds
/// can book there, and a host where no job holds cores admits any job.
#[test]
fn a_host_admits_a_job_while_its_memory_fits_or_no_job_holds_cores() {
    let host = capacity("mac", 14);
    let ledger = Ledger {
        reserved: vec![held(4, 6, &[], false)],
        waiting: Vec::new(),
    };
    let load = |memory: u64| Load {
        memory: memory * GB,
        devices: &[],
        gradle: false,
    };
    let four = Need {
        cores: 4,
        takes_core_count: true,
        ..Need::default()
    };
    let now = now_of(&host, &ledger, 10, &[]);
    assert!(now.fits(four, load(4)));
    assert!(!now.fits(four, load(5)));
    let idle = Ledger::default();
    assert!(now_of(&host, &idle, 10, &[]).fits(four, load(50)));
}

/// A host whose memory covers every job its cores cover starts each with no
/// wait between starts.
#[test]
fn a_host_with_the_memory_starts_every_job_its_cores_cover_at_once() {
    let scratch = Scratch::new("memory-no-gap");
    let places = scratch.places();
    let hosts = [capacity("mac", 12)];
    let held: Vec<Reservation> = (0..3)
        .map(|_| take_at_once(&places, &ask(Job::Cargo, &hosts, None)))
        .collect();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 12);
    drop(held);
}

#[test]
fn a_host_whose_memory_cannot_be_read_fails_the_wait() {
    let scratch = Scratch::new("memory-unread");
    let places = scratch.places();
    let hosts = [capacity("m1", 10)];
    let unread = |_: &str| -> Result<HostMemory> { fail!("m1 did not answer") };
    let mut asked = ask(Job::Cargo, &hosts, None);
    asked.memory_of = &unread;
    let said = reserve(&places, &asked, &|_| {}, &|| false)
        .unwrap_err()
        .text();
    assert!(said.contains("m1 did not answer"), "{said}");
    assert!(read(&places).unwrap().waiting.is_empty());
}

/// A job that runs in the simulator, on hosts whose memory <memory_of>
/// reads.
fn in_simulator<'a>(hosts: &'a [Capacity], memory_of: &'a MemoryOf) -> Ask<'a> {
    {
        let base = ask(Job::Simulator, hosts, None);
        Ask {
            request: Request {
                things: Things {
                    simulator: true,
                    ..Things::default()
                },
                ..base.request
            },
            memory_of,
            ..base
        }
    }
}

type MemoryOf = dyn Fn(&str) -> Result<HostMemory> + Sync;

/// Builds' devices on mac as builds last saw them: <devices> (name,
/// booted).
fn saw(places: &Places, devices: &[(&str, bool)]) {
    saw_on(places, "mac", devices);
}

/// Builds' devices on <host> as builds last saw them: <devices> (name,
/// booted).
fn saw_on(places: &Places, host: &str, devices: &[(&str, bool)]) {
    let listed: Vec<crate::simulator::Device> = devices
        .iter()
        .map(|(name, booted)| crate::simulator::Device {
            udid: format!("UDID-{name}"),
            name: name.to_string(),
            device_type: "iPhone".to_string(),
            runtime: "iOS".to_string(),
            booted: *booted,
        })
        .collect();
    crate::simulator_log::Log::new(places, host, "a test")
        .saw(&listed, std::time::SystemTime::now())
        .unwrap();
}

/// A job in the simulator gets a device with its cores: a booted one that no
/// job leases first, then one builds knows, then a new one, and its record
/// names the device it leases.
#[test]
fn a_job_in_the_simulator_leases_a_booted_device_first() {
    let scratch = Scratch::new("things-device");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    saw(&places, &[("builds-1", false), ("builds-2", true)]);
    let first = take(&places, &in_simulator(&hosts, &roomy));
    let second = take(&places, &in_simulator(&hosts, &roomy));
    let third = take(&places, &in_simulator(&hosts, &roomy));
    assert_eq!(
        [first.device(), second.device(), third.device()],
        ["builds-2", "builds-1", "builds-3"].map(|name| Some(name.to_string()))
    );
    let named: Vec<Vec<String>> = read(&places)
        .unwrap()
        .reserved
        .iter()
        .map(|held| held.named.devices.clone())
        .collect();
    assert!(named.contains(&vec!["builds-3".to_string()]), "{named:?}");
}

/// The memory that running devices book limits how many run at once: a
/// second job in the simulator waits for the first to end, holding nothing.
#[test]
fn the_memory_of_running_devices_keeps_a_second_device_waiting() {
    let scratch = Scratch::new("things-device-memory");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let first = take(&places, &in_simulator(&hosts, &tight));
    let (waiter, started) = start_waiting(&places, &hosts, |hosts| in_simulator(hosts, &tight));
    assert!(started.try_recv().is_err(), "the second device waits");
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved.len(), 1, "the waiting job holds nothing");
    drop(first);
    started.recv().unwrap();
    assert_eq!(
        waiter.join().unwrap().device(),
        Some("builds-1".to_string())
    );
}

/// A job that uses the windows alone.
fn alone(hosts: &[Capacity]) -> Ask<'_> {
    {
        let base = ask(Job::Xcodebuild, hosts, None);
        Ask {
            request: Request {
                things: Things {
                    window: Some(WindowUse {
                        access: Access::Exclusive,
                        draws: Some(false),
                    }),
                    ..Things::default()
                },
                ..base.request
            },
            ..base
        }
    }
}

/// A job that uses the windows alone waits while another holds them, and a
/// job that uses no window starts meanwhile.
#[test]
fn a_window_job_waits_for_the_windows_and_others_pass_it() {
    let scratch = Scratch::new("things-window");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let first = take(&places, &alone(&hosts));
    let (waiter, started) = start_waiting(&places, &hosts, alone);
    let other = take_at_once(&places, &ask(Job::Cargo, &hosts, None));
    assert!(started.try_recv().is_err(), "the window job still waits");
    drop(first);
    started.recv().unwrap();
    drop((other, waiter.join().unwrap()));
}

/// A host has room for a job when its cores and memory cover the job's own
/// memory and the things it uses, such as the device a job in the simulator
/// runs in.
#[test]
fn a_host_has_room_for_a_job_with_its_things() {
    let host = capacity("mac", 14);
    let ledger = Ledger {
        reserved: vec![held(4, 2, &[], false)],
        waiting: Vec::new(),
    };
    let now = now_of(&host, &ledger, 10, &[]);
    let need = |things: Things| Need {
        cores: JOB_CORES,
        takes_core_count: true,
        memory: 2 * GB,
        things,
        takes_back: false,
    };
    assert!(now.has_room(need(Things::default())));
    assert!(
        !now.has_room(need(Things {
            simulator: true,
            ..Things::default()
        })),
        "the running device books more than the host has left"
    );
}

/// Under a rule with the line clause, a job ahead in line that waits only
/// for the windows lets a later job that uses none pass while it keeps the cores and the memory it needs beside
/// that job, and keeps off one that would take them.
#[test]
fn a_later_job_passes_a_window_waiter_only_while_the_waiter_keeps_its_room() {
    let host = capacity("mac", 14);
    let windows = |cores: u32| Held {
        named: Named {
            window: Some(Access::Exclusive),
            ..Named::default()
        },
        ..held(cores, 2, &[], false)
    };
    let waiter = Waiter {
        pid: 1,
        joined: 0,
        number: 0,
        priority: Priority::Normal,
        job: Job::Xcodebuild,
        what: "a window run".to_string(),
        worktree: None,
        cores: JOB_CORES,
        memory: 4 * GB,
        things: Things {
            window: Some(WindowUse {
                access: Access::Exclusive,
                draws: Some(false),
            }),
            ..Things::default()
        },
        hosts: vec!["mac".to_string()],
        looks: Vec::new(),
    };
    let later = |memory: u64| Need {
        cores: JOB_CORES,
        takes_core_count: true,
        memory: memory * GB,
        things: Things::default(),
        takes_back: false,
    };
    let roomy = Ledger {
        reserved: vec![windows(4)],
        waiting: Vec::new(),
    };
    let now = under_line(now_of(&host, &roomy, 10, &[]));
    assert!(!now.kept_by(&waiter, later(1)), "the waiter keeps its room");
    assert!(
        now.kept_by(&waiter, later(5)),
        "the later job takes the waiter's memory"
    );
    let crowded = Ledger {
        reserved: vec![windows(10)],
        waiting: Vec::new(),
    };
    assert!(
        under_line(now_of(&host, &crowded, 64, &[])).kept_by(&waiter, later(1)),
        "the later job takes the waiter's cores"
    );
}

/// A thing whose lock a process outside the record holds, such as a run
/// whose builds process ended, keeps a job waiting until the lock frees,
/// with no change to the record.
#[test]
fn a_job_waits_for_a_lock_held_outside_the_record_until_it_frees() {
    let scratch = Scratch::new("things-unrecorded");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let outside = crate::host_lock::try_hold(
        &places.app_window_lock_file("mac"),
        "a run whose builds process ended",
        (Access::Exclusive, crate::host_lock::Descriptor::Closed),
    )
    .unwrap()
    .unwrap();
    // The job says it waits once it found the lock held, before it watches
    // the lock.
    let (waiter, started) = start_waiting(&places, &hosts, |hosts| {
        let base = ask(Job::Xcodebuild, hosts, None);
        Ask {
            request: Request {
                things: Things {
                    window: Some(WindowUse {
                        access: Access::Shared,
                        draws: Some(false),
                    }),
                    ..Things::default()
                },
                ..base.request
            },
            ..base
        }
    });
    drop(outside);
    started.recv().unwrap();
    drop(waiter.join().unwrap());
}

/// The stop of idle things holds the devices and the Gradle lock no job
/// holds, names them in the record, books nothing, and says why it left
/// each other device.
#[test]
fn the_stop_of_idle_things_holds_what_no_job_holds() {
    let scratch = Scratch::new("things-upkeep");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let running = take(&places, &in_simulator(&hosts, &roomy));
    let devices = ["builds-1", "builds-2"].map(String::from);
    let upkeep = hold_free(&places, "mac", "the stop", &devices, true).unwrap();
    assert_eq!(
        upkeep.left,
        [("builds-1".to_string(), Left::Reserved("a test".to_string()))]
    );
    assert_eq!(upkeep.device_waiters, 0);
    let stop = upkeep.hold;
    assert_eq!(
        stop.devices()
            .iter()
            .map(crate::simulator_lock::Lease::device)
            .collect::<Vec<_>>(),
        ["builds-2"]
    );
    assert!(stop.gradle().is_some());
    let ledger = read(&places).unwrap();
    let record = ledger
        .reserved
        .iter()
        .find(|held| held.uses == Use::Upkeep)
        .unwrap();
    assert_eq!(
        (&record.named.devices, record.named.gradle),
        (&vec!["builds-2".to_string()], true)
    );
    drop((stop, running));
}

/// A process that holds an upkeep hold for itself (the dashboard's stop of
/// unused devices) is no job: a run it started inherits nothing from the hold,
/// and still inherits from the reservation of a job that started it.
#[test]
fn a_run_inherits_from_the_job_that_started_it_never_from_its_parents_upkeep() {
    use crate::procs::{Process, Processes};
    let scratch = Scratch::new("ancestor-upkeep");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let me = std::process::id() as i32;
    let process = |pid, ppid| Process {
        pid,
        ppid,
        uid: 0,
        name: "builds".to_string(),
        started: 0,
    };
    let listing = Processes::of(vec![process(4_000_000, me), process(me, 1)]);
    let stop = hold_free(&places, "mac", "the stop", &[], true)
        .unwrap()
        .hold;
    assert_eq!(
        held_by_ancestor(&places, &listing, 4_000_000).unwrap(),
        None
    );
    let job = take_at_once(&places, &ask(Job::Xcodebuild, &hosts, None));
    let found = held_by_ancestor(&places, &listing, 4_000_000)
        .unwrap()
        .expect("the job's reservation");
    assert_eq!(found.id, job.id());
    drop((stop, job));
}

/// A simulator job books its booking once, for its one device, whatever the
/// host has free.
#[test]
fn a_simulator_step_books_its_cores_once_for_its_one_device() {
    let scratch = Scratch::new("cores-device");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let held = take_at_once(&places, &ask(Job::Simulator, &hosts, None));
    assert_eq!(held.cores(), JOB_CORES);
}

/// A job books its number of cores.
#[test]
fn a_job_books_the_number_in_its_booking() {
    let scratch = Scratch::new("cores-booking");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let one = Booking::flagged(1).unwrap();
    let mut asked = ask(Job::Cargo, &hosts, None);
    asked.request.booking = &one;
    assert_eq!(take(&places, &asked).cores(), 1);
    let mut shots = ask(Job::Simulator, &hosts, None);
    shots.request.booking = &one;
    assert_eq!(take(&places, &shots).cores(), 1);
    let ledger = read(&places).unwrap();
    assert!(
        ledger
            .reserved
            .iter()
            .all(|held| held.from == "`--cores 1`")
    );
    // The 12 cores left start a cargo run that arrives later at once.
    let later = take_at_once(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(later.cores(), JOB_CORES);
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
            let reserved = reserve(
                &places,
                &ask(Job::Xcodebuild, &hosts, None),
                &|words| {
                    said.send(words).ok();
                },
                &|| false,
            );
            reserved.unwrap().expect("nothing stopped the wait").cores()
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
            reserve(
                &places,
                &ask(Job::Xcodebuild, &hosts, None),
                &|words| {
                    said.send(words).ok();
                },
                &|| false,
            )
            .unwrap()
            .expect("nothing stopped the wait")
            .cores()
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
    {
        let base = asked;
        Ask {
            request: Request {
                booking,
                standing,
                ..base.request
            },
            stopper,
            ..base
        }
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
    assert_eq!(person.cores(), 4);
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
    let lines = lines(&places, &hosts, &roomy).unwrap().join("\n");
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
    assert_eq!(person.cores(), 4);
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
    assert_eq!(person.cores(), 2);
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
    assert_eq!(person.cores(), 8);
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
    assert_eq!(person.cores(), 6);
}

/// A person's simulator step books one core, for its device.
#[test]
fn a_person_simulator_step_books_one_core() {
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
    );
    assert_eq!(held.cores(), 1);
}

/// A simulator job at <standing>.
fn take_with(
    places: &Places,
    hosts: &[Capacity],
    stopper: &(dyn Fn(&str) -> Arc<dyn crate::job_signal::Stopper> + Sync),
    standing: Standing,
) -> Reservation {
    let mut asked = ask(Job::Simulator, hosts, None);
    asked.request.standing = standing;
    asked.stopper = stopper;
    take_at_once(places, &asked)
}

/// A person's job runs while builds is paused, and a job of anyone else
/// waits.
#[test]
fn a_person_job_runs_while_builds_is_paused() {
    let scratch = Scratch::new("bump-paused");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    crate::pause::set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    let person = take(&places, &{
        let base = ask(Job::Cargo, &hosts, None);
        Ask {
            request: Request {
                standing: Standing::of(Priority::Normal, true),
                ..base.request
            },
            ..base
        }
    });
    assert_eq!(person.cores(), JOB_CORES);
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
    let error = reserve_stopping_within(
        &places,
        &asked,
        &|_| {},
        (&|| false, std::time::Duration::from_millis(300)),
        New {
            joined: crate::job_claim::now_nanos(),
        },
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
    let person = {
        let base = ask(Job::Cargo, &hosts, None);
        Ask {
            request: Request {
                standing: Standing::of(Priority::Normal, true),
                ..base.request
            },
            ..base
        }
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

/// A job that uses the windows alone, as a run that opens them does.
fn windows_run(hosts: &[Capacity]) -> Ask<'_> {
    {
        let base = ask(Job::Xcodebuild, hosts, None);
        Ask {
            request: Request {
                things: Things {
                    window: Some(WindowUse {
                        access: Access::Exclusive,
                        draws: Some(false),
                    }),
                    ..Things::default()
                },
                ..base.request
            },
            ..base
        }
    }
}

/// A step whose booking comes from its measured runs books those cores, its
/// tools run with them, and the host's line names where they came from.
#[test]
fn a_measured_steps_tools_run_with_the_cores_it_holds() {
    let busy = crate::bookings::Busy {
        work: "step macos-tests".to_string(),
        high: 7,
        most: 9,
        runs: 20,
    };
    let measured = Booking::measured(&busy);
    assert_eq!(measured.cores, 7);
    let scratch = Scratch::new("cores-measured");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let step = take_at_once(&places, &{
        let base = ask(Job::Xcodebuild, &hosts, None);
        Ask {
            request: Request {
                booking: &measured,
                ..base.request
            },
            ..base
        }
    });
    assert_eq!(step.cores(), 7);
    assert_eq!(step.variables()[0], (VARIABLE, "7".to_string()));
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    let listed = lines(&places, &hosts, &roomy).unwrap().join("\n");
    assert!(
        listed.contains("7 cores from 20 measured runs of step macos-tests, "),
        "{listed}"
    );
}

/// A step that starts on a host where no other job waits books the host's
/// unreserved cores up to the most its recorded runs kept busy; a step with
/// no record books what it asks for.
#[test]
fn a_step_on_an_idle_host_books_the_cores_its_runs_kept_busy() {
    let scratch = Scratch::new("cores-idle");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let usual = take_at_once(&places, &ask(Job::Xcodebuild, &hosts, None));
    assert_eq!(usual.cores(), JOB_CORES);
    drop(usual);
    let busy = {
        let base = ask(Job::Xcodebuild, &hosts, None);
        Ask {
            request: Request {
                busy_at_most: Some(9),
                ..base.request
            },
            ..base
        }
    };
    assert_eq!(take_at_once(&places, &busy).cores(), 9);
}

/// A step that starts while another job waits for the host books what it
/// asks for: the waiting job will need the rest of the unreserved cores.
#[test]
fn a_step_that_starts_while_a_job_waits_books_its_usual_cores() {
    let scratch = Scratch::new("cores-waiter");
    let places = scratch.places();
    // The holder's 4 cores leave 8: the step's 4, and the waiter's 4.
    let hosts = [capacity("mac", 12)];
    let holder = take_at_once(&places, &windows_run(&hosts));
    // The second run waits for the windows the first holds.
    let (waiter, started) = start_waiting(&places, &hosts, windows_run);
    let busy = {
        let base = ask(Job::Xcodebuild, &hosts, None);
        Ask {
            request: Request {
                busy_at_most: Some(9),
                ..base.request
            },
            ..base
        }
    };
    let step = take_at_once(&places, &busy);
    assert_eq!(step.cores(), JOB_CORES);
    drop((step, holder));
    started.recv_timeout(Duration::from_secs(30)).unwrap();
    drop(waiter.join().unwrap());
}

/// This Mac, with 14 cores and 30 GB builds can book, where a job holds 4
/// cores and books 6 GB, and builds-1 and builds-2 are booted and idle, each
/// using 11 GB, builds-2 idle since earlier: 28 GB booked.
fn this_mac_with_two_idle_devices<'a>(host: &'a Capacity, ledger: &'a Ledger) -> HostNow<'a> {
    let at = |seconds| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds));
    let device = |name: &str, since| DeviceNow {
        name: name.to_string(),
        booted: true,
        memory: Some(11 * GB),
        idle_since: since,
    };
    HostNow {
        host,
        memory: host_memory(30),
        free: 10,
        busy: true,
        held: ledger.reserved.iter().collect(),
        devices: vec![device("builds-1", at(200)), device("builds-2", at(100))],
        unseen_memory: 0,
        unseen_devices: 0,
        rule: Rule::BASE,
    }
}

/// A job that waits on this Mac, asking for <cores> cores and <memory> GB,
/// a simulator device when <simulator> says so, and joined at <joined>.
fn waiting_here(joined: u128, cores: u32, memory: u64, simulator: bool) -> Waiter {
    Waiter {
        pid: 1,
        joined,
        number: 0,
        priority: Priority::Normal,
        job: if simulator {
            Job::Simulator
        } else {
            Job::Cargo
        },
        what: format!("a job that joined at {joined}"),
        worktree: None,
        cores,
        memory: memory * GB,
        things: Things {
            simulator,
            ..Things::default()
        },
        hosts: vec![crate::host::LOCAL.to_string()],
        looks: Vec::new(),
    }
}

/// Rules 3 and 4 of the person's decision 1219, under a rule with the line
/// clause: a job that waits on this
/// Mac only for the memory idle devices book has the device idle longest
/// shut down, unless a waiting simulator step can start on an idle device,
/// which passes the job in line; a job that idle devices' memory could not
/// make room for, a job on a host that stops its idle devices, and a later
/// job that uses no device change nothing.
#[test]
fn a_job_short_of_memory_lets_a_simulator_step_use_an_idle_device_before_one_shuts_down() {
    let host = capacity(crate::host::LOCAL, 14);
    let ledger = Ledger {
        reserved: vec![Held {
            host: crate::host::LOCAL.to_string(),
            ..held(4, 6, &[], false)
        }],
        waiting: Vec::new(),
    };
    let now = under_line(this_mac_with_two_idle_devices(&host, &ledger));
    let compile = waiting_here(1, 4, 4, false);
    let alone = [compile.clone()];
    let names = |devices: Vec<&DeviceNow>| -> Vec<String> {
        devices.iter().map(|device| device.name.clone()).collect()
    };
    assert_eq!(
        names(now.devices_to_shut_down(compile.need(), compile.order(), &alone)),
        ["builds-2", "builds-1"],
        "28 GB booked and 4 more do not fit in 30, and builds-2 is idle longest"
    );
    let step = waiting_here(2, 1, 1, true);
    let both = [compile.clone(), step.clone()];
    assert!(
        !now.kept_by(&compile, step.need()),
        "the step passes the job on builds-1"
    );
    assert!(now.runs_on_an_idle_device(&step, &both));
    assert!(
        now.devices_to_shut_down(compile.need(), compile.order(), &both)
            .is_empty(),
        "no device shuts down while the step can use one"
    );
    assert!(
        now.kept_by(&compile, waiting_here(2, 1, 1, false).need()),
        "a later job that uses no device stays behind"
    );
    let windows_held = Ledger {
        reserved: vec![
            ledger.reserved[0].clone(),
            Held {
                host: crate::host::LOCAL.to_string(),
                named: Named {
                    window: Some(Access::Exclusive),
                    ..Named::default()
                },
                ..held(0, 0, &[], false)
            },
        ],
        waiting: Vec::new(),
    };
    let behind_windows = under_line(this_mac_with_two_idle_devices(&host, &windows_held));
    let window_step = Waiter {
        things: Things {
            simulator: true,
            window: Some(WindowUse {
                access: Access::Exclusive,
                draws: Some(false),
            }),
            ..Things::default()
        },
        ..step.clone()
    };
    let with_window_step = [compile.clone(), window_step];
    assert_eq!(
        names(behind_windows.devices_to_shut_down(
            compile.need(),
            compile.order(),
            &with_window_step
        )),
        ["builds-2", "builds-1"],
        "a step that waits for the windows starts on no device, so it keeps none booted"
    );
    let huge = waiting_here(1, 4, 40, false);
    assert!(
        now.devices_to_shut_down(huge.need(), huge.order(), std::slice::from_ref(&huge))
            .is_empty(),
        "shutting both down would not make room for 40 GB"
    );
    let other = capacity("m2", 14);
    let elsewhere = HostNow {
        host: &other,
        ..this_mac_with_two_idle_devices(&host, &ledger)
    };
    let there = Waiter {
        hosts: vec!["m2".to_string()],
        ..compile.clone()
    };
    assert!(
        elsewhere
            .devices_to_shut_down(there.need(), there.order(), std::slice::from_ref(&there))
            .is_empty(),
        "a host that stops idle devices itself has none shut down for memory"
    );
}

/// The devices that a compile that books 4 GB has shut down as it waits on
/// this Mac, where a job books 6 GB of the 30 builds can book and builds-1
/// and builds-2 are booted and idle, using 11 GB each, builds-2 idle since
/// earlier, while a process outside the ledger leases <outside>, with what
/// it said was why; the compile must start without saying it waits.
fn shut_down_for_a_compile(scratch: &str, outside: Option<&str>) -> Vec<ShutDown> {
    let scratch = Scratch::new(scratch);
    let places = scratch.places();
    before_2026_12_08(&places);
    let hosts = [capacity(crate::host::LOCAL, 14)];
    saw_on(
        &places,
        crate::host::LOCAL,
        &[("builds-1", true), ("builds-2", true)],
    );
    // builds-2's last run ended before builds-1's.
    for device in ["builds-2", "builds-1"] {
        drop(
            crate::simulator_lock::try_take(
                &places,
                crate::host::LOCAL,
                device,
                "an earlier run",
                crate::simulator_lock::LeaseFor::Run,
            )
            .unwrap()
            .unwrap(),
        );
    }
    // A look leaves the device's last use as it was, so builds-2 stays the
    // one idle longest.
    let _outside = outside.map(|device| {
        crate::simulator_lock::try_take(
            &places,
            crate::host::LOCAL,
            device,
            "a lease outside the ledger",
            crate::simulator_lock::LeaseFor::Look,
        )
        .unwrap()
        .unwrap()
    });
    let running = std::sync::Mutex::new(std::collections::BTreeMap::from([
        ("UDID-builds-1".to_string(), 11 * GB),
        ("UDID-builds-2".to_string(), 11 * GB),
    ]));
    let memory_of = |_: &str| {
        let mut memory = host_memory(30);
        memory.measured.devices = running.lock().unwrap().clone();
        Ok(memory)
    };
    let shut = std::sync::Mutex::new(Vec::new());
    let shut_down = |asked: &ShutDown| {
        let held: Vec<Vec<String>> = read(&places)
            .unwrap()
            .reserved
            .iter()
            .filter(|held| matches!(held.uses, Use::Upkeep))
            .map(|held| held.named.devices.clone())
            .collect();
        assert_eq!(
            held,
            [vec![asked.device.clone()]],
            "the job holds the device"
        );
        running
            .lock()
            .unwrap()
            .remove(&format!("UDID-{}", asked.device));
        crate::simulator_log::Log::new(&places, &asked.host, &asked.by).change(
            crate::simulator_log::Change::ShutDown,
            (&asked.device, &format!("UDID-{}", asked.device)),
            &asked.why,
            || Ok(()),
        )?;
        shut.lock().unwrap().push(asked.clone());
        Ok(())
    };
    let holder = take(&places, &{
        let base = ask(Job::Cargo, &hosts, None);
        Ask {
            request: Request {
                memory: 6 * GB,
                ..base.request
            },
            memory_of: &memory_of,
            ..base
        }
    });
    let compile = take_at_once(&places, &{
        let base = ask(Job::Cargo, &hosts, None);
        Ask {
            request: Request {
                memory: 4 * GB,
                ..base.request
            },
            memory_of: &memory_of,
            shut_down: &shut_down,
            what: "a compile",
            ..base
        }
    });
    assert_eq!(compile.host, crate::host::LOCAL);
    assert!(
        read(&places)
            .unwrap()
            .reserved
            .iter()
            .all(|held| matches!(held.uses, Use::Run { .. })),
        "the hold ended"
    );
    drop((holder, compile));
    shut.into_inner().unwrap()
}

/// Rule 4 of the person's decision 1219, in a wait: the job that waits on
/// this Mac for memory holds the device idle longest while builds shuts it
/// down, and starts once the device's memory is free; the other device
/// stays booted.
#[test]
fn a_job_that_waits_for_memory_has_the_device_idle_longest_shut_down_and_starts() {
    let shut = shut_down_for_a_compile("cores-shut-idle", None);
    assert_eq!(
        shut.iter()
            .map(|asked| asked.device.as_str())
            .collect::<Vec<_>>(),
        ["builds-2"]
    );
    assert!(
        shut[0].why.contains("it books 4.0G")
            && shut[0]
                .why
                .contains("no waiting simulator step can run on builds-2"),
        "{}",
        shut[0].why
    );
}

/// A device that a process outside the ledger leases is in use, and the job
/// has the next one shut down.
#[test]
fn a_job_passes_over_a_device_that_a_process_outside_the_ledger_leases() {
    let shut = shut_down_for_a_compile("cores-shut-leased", Some("builds-2"));
    assert_eq!(
        shut.iter()
            .map(|asked| asked.device.as_str())
            .collect::<Vec<_>>(),
        ["builds-1"]
    );
}

/// A need of <cores> cores and <memory> GB with <things>.
fn needing(cores: u32, memory: u64, things: Things) -> Need {
    Need {
        cores,
        takes_core_count: true,
        memory: memory * GB,
        things,
        takes_back: false,
    }
}

/// A job waits for a host with fewer unreserved cores than it starts with
/// for its cores.
#[test]
fn a_host_short_of_cores_keeps_a_job_for_its_cores() {
    let host = capacity("mac", 14);
    let ledger = Ledger {
        reserved: vec![held(13, 1, &[], false)],
        waiting: Vec::new(),
    };
    let now = now_of(&host, &ledger, 64, &[]);
    let reason = now.why_waits(needing(4, 1, Things::default()), false, false);
    assert_eq!(reason, WaitReason::Cores);
}

/// A job waits for a host with its cores but not its memory for the memory.
#[test]
fn a_host_short_of_memory_keeps_a_job_for_its_memory() {
    let host = capacity("mac", 14);
    let ledger = Ledger {
        reserved: vec![held(4, 6, &[], false)],
        waiting: Vec::new(),
    };
    let now = now_of(&host, &ledger, 10, &[]);
    let reason = now.why_waits(needing(4, 5, Things::default()), false, false);
    assert_eq!(reason, WaitReason::Memory);
}

/// A job that uses the windows waits for a host whose windows a reservation
/// holds alone for the windows.
#[test]
fn a_host_whose_windows_are_held_keeps_a_window_job_for_them() {
    let host = capacity("mac", 14);
    let mut windows = held(4, 1, &[], false);
    windows.named.window = Some(Access::Exclusive);
    let ledger = Ledger {
        reserved: vec![windows],
        waiting: Vec::new(),
    };
    let now = now_of(&host, &ledger, 64, &[]);
    let window = Things {
        window: Some(WindowUse {
            access: Access::Shared,
            draws: Some(false),
        }),
        ..Things::default()
    };
    assert_eq!(
        now.why_waits(needing(4, 1, window), false, false),
        WaitReason::Windows
    );
}

/// A job waits for a host with room for it that a job ahead keeps it off
/// for the line.
#[test]
fn a_host_with_room_that_a_job_ahead_keeps_keeps_a_job_for_the_line() {
    let host = capacity("mac", 14);
    let ledger = Ledger::default();
    let now = now_of(&host, &ledger, 64, &[]);
    let reason = now.why_waits(needing(4, 1, Things::default()), false, true);
    assert_eq!(reason, WaitReason::Line);
}

/// A job waits for a host with room for it that nothing in the ledger keeps
/// it off for a lock that a process outside the ledger holds.
#[test]
fn a_host_with_room_and_no_job_ahead_keeps_a_job_for_a_lock() {
    let host = capacity("mac", 14);
    let ledger = Ledger::default();
    let now = now_of(&host, &ledger, 64, &[]);
    let reason = now.why_waits(needing(4, 1, Things::default()), false, false);
    assert_eq!(reason, WaitReason::Lock);
}

/// While builds is paused, a job waits for every host for the pause, room
/// or not.
#[test]
fn a_paused_builds_keeps_a_job_for_the_pause() {
    let host = capacity("mac", 14);
    let ledger = Ledger::default();
    let now = now_of(&host, &ledger, 64, &[]);
    let reason = now.why_waits(needing(4, 1, Things::default()), true, false);
    assert_eq!(reason, WaitReason::Paused);
}

/// No two wait reasons share a word, so each word names one reason.
#[test]
fn no_two_wait_reasons_share_a_word() {
    let words: BTreeSet<&str> = WaitReason::ALL.map(WaitReason::word).into();
    assert_eq!(words.len(), WaitReason::ALL.len());
}

/// A reason's word names it.
#[test]
fn a_wait_reasons_word_names_it() {
    assert_eq!(WaitReason::parse("memory"), Some(WaitReason::Memory));
}

/// A word that names no reason parses to none.
#[test]
fn a_word_that_names_no_wait_reason_parses_to_none() {
    assert_eq!(WaitReason::parse("disk"), None);
}

/// The time from one look to the next counts for each host's reason at the
/// first, and a look that finds no reason ends the count.
#[test]
fn a_wait_counts_each_stretch_between_looks_for_the_reasons_of_its_first_look() {
    let look = |host: &str, reason| Look {
        host: host.to_string(),
        reason,
        adds: GB,
        left: GB,
    };
    let mut clock = WaitClock::default();
    clock.look(
        1_000,
        &[look("mac", WaitReason::Cores), look("m1", WaitReason::Line)],
    );
    clock.look(3_000, &[look("mac", WaitReason::Memory)]);
    clock.look(3_500, &[]);
    let waited = |host: &str, reason, ms| Waited {
        host: host.to_string(),
        reason,
        ms,
    };
    assert_eq!(
        clock.waits(),
        [
            waited("m1", WaitReason::Line, 2_000),
            waited("mac", WaitReason::Cores, 2_000),
            waited("mac", WaitReason::Memory, 500),
        ]
    );
}

/// A job that waited for a host's cores gives that wait with its grant.
#[test]
fn a_job_that_waited_for_cores_gives_the_wait_with_its_grant() {
    let scratch = Scratch::new("cores-wait-reason");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let first = take(&places, &ask(Job::Cargo, &hosts, None));
    let (got, received) = channel();
    let waiter = start_waiter(
        &places,
        &hosts,
        (Job::Cargo, Priority::Normal),
        "second",
        &got,
    );
    drop(first);
    assert_eq!(received.recv(), Ok("second"));
    let second = waiter.join().unwrap();
    let waits = Given::of(&second).unwrap().waits;
    assert_eq!(
        waits
            .iter()
            .map(|waited| (waited.host.as_str(), waited.reason))
            .collect::<Vec<_>>(),
        [("mac", WaitReason::Cores)]
    );
}

/// Under the live rule, a job ahead in line keeps a later job off a host
/// only while it has room there itself, so the jobs that fit start in line
/// order.
#[test]
fn a_job_ahead_keeps_a_host_only_while_it_has_room_there() {
    let host = capacity("mac", 14);
    let ahead = waiting_here(1, JOB_CORES, 1, false);
    let ahead = Waiter {
        hosts: vec!["mac".to_string()],
        ..ahead
    };
    let later = needing(2, 1, Things::default());
    let idle = Ledger::default();
    assert!(now_of(&host, &idle, 64, &[]).kept_by(&ahead, later));
    let crowded = Ledger {
        reserved: vec![held(13, 1, &[], false)],
        waiting: Vec::new(),
    };
    assert!(
        !now_of(&host, &crowded, 64, &[]).kept_by(&ahead, later),
        "1 core is free, fewer than the 2 the job ahead starts with"
    );
}

/// A job whose tools take a core count starts on 2 free cores of the 4 it
/// books, and its tools run with those 2.
#[test]
fn a_job_whose_tools_take_a_core_count_starts_on_two_free_cores() {
    let scratch = Scratch::new("cores-short");
    let places = scratch.places();
    let hosts = [capacity("mac", 6)];
    let _holder = take(&places, &ask(Job::Cargo, &hosts, None));
    let short = take_at_once(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(short.cores(), 2);
    assert_eq!(short.variables()[0], (VARIABLE, "2".to_string()));
}

/// `Lent::take_back_on` mac, with <cores> cores and room for the memory of
/// every job, telling <say> that it waits.
fn take_back_on_mac(lent: Lent, places: &Places, cores: u32, say: &dyn Fn(String)) -> Result<()> {
    lent.take_back_on(
        (places, crate::testing::live_rule(places)),
        say,
        capacity("mac", cores),
        &roomy,
        &|_| Recording::standing_by(),
        &|shut| crate::fail!("the test shuts down no device: {shut:?}"),
    )
}

/// The cores of the job this test process holds, given back as it would give
/// them back while it waits for another job.
fn lend_here(places: &Places) -> Lent {
    lend(
        places,
        &crate::procs::Processes::read().unwrap(),
        std::process::id() as i32,
    )
    .unwrap()
    .expect("the test process holds a reservation")
}

/// A job that takes back its cores gets them under critical memory pressure,
/// where no new job starts.
#[test]
fn a_take_back_gets_its_cores_under_critical_memory_pressure() {
    let scratch = Scratch::new("cores-take-back-pressure");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let _lender = take(&places, &ask(Job::Cargo, &hosts, None));
    let lent = lend_here(&places);
    let critical = |_: &str| -> Result<HostMemory> {
        let mut memory = host_memory(64);
        memory.measured.pressure = crate::host_memory::Pressure::Critical;
        Ok(memory)
    };
    lent.take_back_on(
        (&places, crate::testing::live_rule(&places)),
        &|said| panic!("{said}"),
        capacity("mac", 4),
        &critical,
        &|_| Recording::standing_by(),
        &|shut| crate::fail!("the test shuts down no device: {shut:?}"),
    )
    .unwrap();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 4);
}

/// A job that gives its cores back holds none of them, so another job runs
/// on them, and its process that takes them back waits in line until they
/// are free again, then holds them as before.
#[test]
fn a_job_that_gives_its_cores_back_holds_none_until_it_takes_them_back() {
    let scratch = Scratch::new("cores-lent");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let lender = take(&places, &ask(Job::Cargo, &hosts, None));
    let lent = lend_here(&places);
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved[0].lent, [std::process::id() as i32]);
    assert_eq!(ledger.reserved_on()["mac"], 0);
    let other = take_at_once(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(other.cores(), 4);
    let (said, heard) = channel::<String>();
    let taking = {
        let places = places.clone();
        std::thread::spawn(move || {
            take_back_on_mac(lent, &places, 4, &|words| {
                said.send(words).ok();
            })
        })
    };
    let words = heard.recv().expect("the take-back says it waits");
    assert!(words.contains("no host has room"), "{words}");
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 4);
    drop(other);
    taking.join().unwrap().unwrap();
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved.len(), 1);
    assert!(ledger.reserved[0].lent.is_empty());
    assert_eq!(ledger.reserved_on()["mac"], 4);
    assert_eq!(
        lender.cores(),
        4,
        "the job's tools run with the cores it got"
    );
    // The job records the take-back's wait with its waits before its grant.
    let waits = Given::of(&lender).unwrap().waits;
    assert_eq!(
        waits
            .iter()
            .map(|waited| (waited.host.as_str(), waited.reason))
            .collect::<Vec<_>>(),
        [("mac", WaitReason::Cores)]
    );
}

/// A process that gave its job's cores back and ended without taking them
/// back gives them back no longer: the job's processes that run use them.
#[test]
fn cores_given_back_by_a_process_that_ended_count_as_the_jobs_again() {
    let scratch = Scratch::new("cores-lent-ended");
    let places = scratch.places();
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let ended = child.id() as i32;
    child.wait().unwrap();
    let _job = Reservation::in_ledger_for_test(&places, "mac", 4);
    let path = std::fs::read_dir(dir_of(&places))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| crate::checkout::file_name(path).starts_with("reserved."))
        .unwrap();
    let mut held = read(&places).unwrap().reserved.remove(0);
    held.lent = vec![ended];
    std::fs::write(&path, held.record()).unwrap();
    let ledger = read(&places).unwrap();
    assert!(ledger.reserved[0].lent.is_empty());
    assert_eq!(ledger.reserved_on()["mac"], 4);
    held.lent = vec![std::process::id() as i32];
    std::fs::write(&path, held.record()).unwrap();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 0);
}

/// A process takes its job's cores back at once when another process of the
/// job took them back already, and when builds is paused, since the job
/// runs already.
#[test]
fn a_take_back_needs_no_room_once_the_job_has_its_cores_and_passes_a_pause() {
    let scratch = Scratch::new("cores-lent-twice");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let _lender = take(&places, &ask(Job::Cargo, &hosts, None));
    let first = lend_here(&places);
    let second = lend_here(&places);
    assert_eq!(
        read(&places).unwrap().reserved[0].lent,
        [std::process::id() as i32]
    );
    crate::pause::set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    take_back_on_mac(first, &places, 4, &|said| panic!("{said}")).unwrap();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 4);
    take_back_on_mac(second, &places, 4, &|said| panic!("{said}")).unwrap();
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 4);
}

/// The record of a person's job in <places>' ledger, whose path the test
/// writes damaged records to, and its text.
fn persons_record(places: &Places) -> (std::path::PathBuf, String) {
    let path = std::fs::read_dir(dir_of(places))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| crate::checkout::file_name(path).starts_with("reserved."))
        .unwrap();
    let held = read(places).unwrap().reserved.remove(0);
    let person = Held {
        standing: Standing::of(Priority::Normal, true),
        ..held
    };
    std::fs::write(&path, person.record()).unwrap();
    assert!(read(places).unwrap().reserved[0].standing.person);
    (path, person.record())
}

/// The read of <places>' ledger fails once the record at <path> says
/// <damaged>, no reservation.
fn fails_as_no_reservation(places: &Places, path: &Path, damaged: &str) {
    std::fs::write(path, damaged).unwrap();
    let error = read(places).unwrap_err().text();
    assert!(error.contains("is not a reservation"), "{error}");
}

/// A record whose person flag is neither set nor empty is no reservation.
#[test]
fn a_record_with_a_damaged_person_flag_fails_the_read() {
    let scratch = Scratch::new("cores-person-flag");
    let places = scratch.places();
    let _job = Reservation::in_ledger_for_test(&places, "mac", 4);
    let (path, text) = persons_record(&places);
    let damaged = text.replace("\tperson\t1\t", "\tperson\tyes\t");
    assert_ne!(damaged, text);
    fails_as_no_reservation(&places, &path, &damaged);
}

/// A record that marks a job of another priority than the person's as the
/// person's is no reservation.
#[test]
fn a_record_of_a_persons_job_at_another_priority_fails_the_read() {
    let scratch = Scratch::new("cores-person-priority");
    let places = scratch.places();
    let _job = Reservation::in_ledger_for_test(&places, "mac", 4);
    let (path, text) = persons_record(&places);
    let damaged = text.replace("\tperson\t1\t", "\tnormal\t1\t");
    assert_ne!(damaged, text);
    fails_as_no_reservation(&places, &path, &damaged);
}

/// The reservation <id> of <places>' ledger, given back as a process of its
/// job would give it back (`lend`), by this test process.
fn lend_reservation(places: &Places, id: &str) -> Lent {
    let (dir, lock) = open(places).unwrap();
    let held = read_locked(&dir, &lock)
        .unwrap()
        .reserved
        .into_iter()
        .find(|held| held.id == id)
        .unwrap();
    let given = Held {
        lent: vec![std::process::id() as i32],
        ..held.clone()
    };
    std::fs::write(dir.join(format!("reserved.{id}")), given.record()).unwrap();
    Lent { held }
}

/// A person's job that suspended a job for its cores and then gives them
/// back frees only the cores the suspended job does not hold for it, and
/// takes back only those: it suspends no other job for the cores its own
/// suspended job holds.
#[test]
fn a_persons_job_takes_back_only_the_cores_its_suspended_jobs_do_not_hold() {
    let scratch = Scratch::new("bump-lent");
    let places = scratch.places();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    let hosts = [capacity("mac", 8)];
    let rec = recorder();
    let stopper = |_: &str| -> Arc<dyn crate::job_signal::Stopper> { rec.clone() };
    let four = Booking::flagged(4).unwrap();
    let job = |standing| {
        take(
            &places,
            &with_recorder(ask(Job::Cargo, &hosts, None), &four, standing, &stopper),
        )
    };
    let older = job(Standing::waits(Priority::Normal));
    let _newer = job(Standing::waits(Priority::Normal));
    let person = job(Standing::of(Priority::Normal, true));
    let lent = lend_reservation(&places, &id_in(&person));
    assert_eq!(read(&places).unwrap().reserved_on()["mac"], 8);
    lent.take_back_on(
        (&places, crate::testing::live_rule(&places)),
        &|said| panic!("{said}"),
        capacity("mac", 8),
        &roomy,
        &stopper,
        &|shut| crate::fail!("the test shuts down no device: {shut:?}"),
    )
    .unwrap();
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved_on()["mac"], 8);
    let spared = ledger
        .reserved
        .iter()
        .find(|held| held.id == id_in(&older))
        .unwrap();
    assert!(spared.suspension.is_none(), "{spared:?}");
    assert!(
        ledger
            .reserved
            .iter()
            .find(|held| held.id == id_in(&person))
            .unwrap()
            .lent
            .is_empty()
    );
}

/// A `builds run` job books the cores and the memory it asks for, waits
/// while its host lacks either and shows in the ledger under the kind that
/// the ledger reads back, and its booking ends when it is dropped.
#[test]
fn a_run_job_books_its_cores_and_memory_waits_for_room_and_frees_them_when_dropped() {
    let scratch = Scratch::new("run-job");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let two = Booking::flagged(2).unwrap();
    let mut first = ask(Job::Run, &hosts, None);
    first.request.booking = &two;
    first.request.memory = 6 * GB;
    first.memory_of = &tight;
    let held = take_at_once(&places, &first);
    assert_eq!((held.host.as_str(), held.cores()), ("mac", 2));
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved_on()["mac"], 2);
    assert_eq!(ledger.reserved[0].uses, Use::Run { memory: 6 * GB });
    // The host books 10 GB, so a second job of 6 GB waits, holding nothing.
    let (got, received) = channel();
    let waiter = start_waiter_with(
        &places,
        &hosts,
        (Job::Run, Priority::Normal, 6 * GB),
        "second",
        &got,
    );
    let ledger = read(&places).unwrap();
    assert_eq!((ledger.waiting.len(), ledger.reserved.len()), (1, 1));
    assert_eq!(ledger.waiting[0].job, Job::Run);
    drop(held);
    assert_eq!(received.recv(), Ok("second"));
    let second = waiter.join().unwrap();
    assert_eq!(read(&places).unwrap().reserved.len(), 1);
    drop(second);
    assert!(read(&places).unwrap().reserved.is_empty());
}

/// A `builds run` command may ignore the core count it is given, so its job
/// starts only when every core it books is unreserved.
#[test]
fn a_run_job_needs_all_the_cores_it_books() {
    assert!(!Job::Run.takes_core_count());
    assert!(Job::Cargo.takes_core_count());
}

/// A booted idle device books what the rule's `IdleDevice` says: the fixed
/// share under `idle-512m` whatever its processes use, what they use under
/// `idle-measured`, and a shut down device books nothing.
#[test]
fn an_idle_device_books_the_share_the_rule_names() {
    let host = capacity("mac", 14);
    let ledger = Ledger::default();
    let mut now = now_of(
        &host,
        &ledger,
        64,
        &[
            ("builds-1", Some(11)),
            ("builds-2", Some(5)),
            ("builds-3", None),
        ],
    );
    now.rule = Rule::named("idle-measured").unwrap();
    assert_eq!(now.booked(&[]), 16 * GB);
    now.rule = Rule::named("idle-512m").unwrap();
    assert_eq!(
        now.booked(&[]),
        2 * (GB / 2),
        "two booted devices, 0.5 GB each"
    );
}

/// `mem-50` books half of every memory booking: an idle device's, and the
/// word's default of 100 percent books all of it.
#[test]
fn mem_books_the_share_of_every_memory_booking() {
    let host = capacity("mac", 14);
    let ledger = Ledger::default();
    let mut now = now_of(&host, &ledger, 64, &[("builds-1", Some(11))]);
    now.rule = Rule::named("idle-measured").unwrap();
    assert_eq!(now.booked(&[]), 11 * GB);
    now.rule = Rule::named("idle-measured+mem-50").unwrap();
    assert_eq!(now.booked(&[]), 11 * GB / 2);
    assert!(Rule::named("mem-0").is_err());
    assert!(Rule::named("mem-101").is_err());
    assert_eq!(Rule::named(Rule::DEFAULT_NAME).unwrap().memory_percent, 50);
    assert_eq!(
        Rule::named("before-2026-12-08").unwrap().memory_percent,
        100
    );
}

/// Under a rule that never shuts a device down, a job that waits for memory
/// that idle devices book has none shut down; under one that does, the device
/// idle longest goes.
#[test]
fn no_device_shuts_down_for_a_waiting_job_under_never_shut() {
    let host = capacity(crate::host::LOCAL, 14);
    let ledger = Ledger {
        reserved: vec![Held {
            host: crate::host::LOCAL.to_string(),
            ..held(4, 6, &[], false)
        }],
        waiting: Vec::new(),
    };
    let compile = waiting_here(1, 4, 4, false);
    let alone = [compile.clone()];
    let mut now = under_line(this_mac_with_two_idle_devices(&host, &ledger));
    now.rule = Rule {
        shuts_idle_devices: true,
        ..now.rule
    };
    assert_eq!(
        now.devices_to_shut_down(compile.need(), compile.order(), &alone)
            .len(),
        2
    );
    now.rule = Rule {
        shuts_idle_devices: false,
        ..now.rule
    };
    assert!(
        now.devices_to_shut_down(compile.need(), compile.order(), &alone)
            .is_empty()
    );
}

/// Under a rule that books an idle device its fixed share, a shutdown frees
/// that share and no more: a job that would not fit with the shares freed has
/// no device shut down, however much memory the devices' processes use.
#[test]
fn a_shutdown_frees_the_fixed_share_under_a_fixed_idle_booking() {
    let host = capacity(crate::host::LOCAL, 14);
    let ledger = Ledger {
        reserved: vec![Held {
            host: crate::host::LOCAL.to_string(),
            ..held(4, 6, &[], false)
        }],
        waiting: Vec::new(),
    };
    let compile = waiting_here(1, 4, 4, false);
    let alone = [compile.clone()];
    let mut now = under_line(this_mac_with_two_idle_devices(&host, &ledger));
    now.rule = Rule {
        shuts_idle_devices: true,
        idle_device: IdleDevice::Fixed(1),
        ..now.rule
    };
    assert!(
        now.devices_to_shut_down(compile.need(), compile.order(), &alone)
            .is_empty()
    );
}

/// No job starts on a host whose memory pressure is <pressure>, whatever it
/// books and even when no job runs there.
fn no_job_starts_under(pressure: crate::host_memory::Pressure) {
    let host = capacity("mac", 14);
    let idle = Ledger::default();
    let small = needing(1, 1, Things::default());
    let mut now = now_of(&host, &idle, 64, &[]);
    assert!(now.has_room(small));
    now.memory.measured.pressure = pressure;
    assert!(!now.has_room(small), "{pressure:?}");
    assert_eq!(now.why_waits(small, false, false), WaitReason::Memory);
}

/// A job that takes back the cores it lent starts under any pressure: its
/// processes run already.
#[test]
fn a_job_that_takes_back_its_cores_starts_under_memory_pressure() {
    let host = capacity("mac", 14);
    let idle = Ledger::default();
    let mut now = now_of(&host, &idle, 64, &[]);
    now.memory.measured.pressure = crate::host_memory::Pressure::Critical;
    let small = needing(1, 1, Things::default());
    assert!(!now.has_room(small));
    assert!(now.has_room(Need {
        takes_back: true,
        ..small
    }));
}

#[test]
fn no_job_starts_on_a_host_under_warning_memory_pressure() {
    no_job_starts_under(crate::host_memory::Pressure::Warning);
}

#[test]
fn no_job_starts_on_a_host_under_critical_memory_pressure() {
    no_job_starts_under(crate::host_memory::Pressure::Critical);
}

/// A job that waits for memory under a rule that shuts idle devices down has
/// none shut down while the host's memory pressure is the reason it waits.
#[test]
fn a_host_under_pressure_shuts_no_device_down_for_a_job_whose_memory_fits() {
    let host = capacity(crate::host::LOCAL, 14);
    let ledger = Ledger::default();
    let compile = waiting_here(1, 4, 4, false);
    let alone = [compile.clone()];
    let mut now = under_line(this_mac_with_two_idle_devices(&host, &ledger));
    now.memory.measured.pressure = crate::host_memory::Pressure::Warning;
    assert!(
        now.devices_to_shut_down(compile.need(), compile.order(), &alone)
            .is_empty()
    );
}

/// A booted device that builds has not seen yet, such as one created since
/// its last reading, books the fixed share like any other idle device.
#[test]
fn an_unseen_booted_device_books_the_fixed_share() {
    let host = capacity("mac", 14);
    let ledger = Ledger::default();
    let mut now = now_of(&host, &ledger, 64, &[]);
    now.rule = Rule::named("idle-512m").unwrap();
    now.unseen_memory = 9 * GB;
    now.unseen_devices = 2;
    assert_eq!(now.booked(&[]), GB, "two devices book 0.5 GB each");
}

#[test]
fn job_max_caps_each_jobs_booking_after_its_share() {
    let rule = Rule::named("mem-50+job-max-4g").unwrap();
    assert_eq!(rule.job_booking(6 * GB), 3 * GB);
    assert_eq!(rule.job_booking(20 * GB), 4 * (1 << 30));
    assert_eq!(
        rule.memory_booking(20 * GB),
        10 * GB,
        "a device or Gradle has no cap"
    );
    assert!(Rule::named("job-max-0g").is_err());
    assert_eq!(
        Rule::named(Rule::DEFAULT_NAME).unwrap().job_memory_cap,
        Some(4 * (1 << 30))
    );
    assert_eq!(
        Rule::named("job-max-4g+before-2026-12-08")
            .unwrap()
            .job_memory_cap,
        None
    );
}

#[test]
fn an_idle_devices_fixed_share_books_as_it_is_under_mem() {
    let rule = Rule::named("idle-2048m+mem-50").unwrap();
    assert_eq!(rule.idle_device, IdleDevice::Fixed(2 * GB));
    let base = Rule::named(Rule::DEFAULT_NAME).unwrap();
    assert_eq!(base.idle_device, IdleDevice::Fixed(2 * GB));
    assert_eq!(base.devices_booted, 2);
}
