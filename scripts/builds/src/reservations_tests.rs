use super::*;
use crate::testing::Scratch;
use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

fn capacity(host: &str, cores: u32) -> Capacity {
    Capacity {
        host: host.to_string(),
        cores,
    }
}

/// A job of <job> that uses no thing, under the default rule.
fn ask<'a>(job: Job, hosts: &'a [Capacity], preferred: Option<&'a str>) -> Ask<'a> {
    Ask {
        request: Request {
            job,
            things: Things::default(),
            standing: Standing::waits(Priority::Normal),
            hosts,
            preferred,
        },
        what: "a test",
        worktree: None,
        rule: Rule::named(Rule::DEFAULT_NAME).unwrap(),
    }
}

/// <asked> as a job that uses <things>.
fn using(asked: Ask<'_>, things: Things) -> Ask<'_> {
    Ask {
        request: Request {
            things,
            ..asked.request
        },
        ..asked
    }
}

/// <asked> as a job of <standing>.
fn standing(asked: Ask<'_>, standing: Standing) -> Ask<'_> {
    Ask {
        request: Request {
            standing,
            ..asked.request
        },
        ..asked
    }
}

/// The things of a job in the simulator.
const SIMULATOR: Things = Things {
    simulator: true,
    gradle: false,
    window: None,
};

/// The things of a job that uses the windows alone.
const WINDOWS_ALONE: Things = Things {
    simulator: false,
    gradle: false,
    window: Some(Access::Exclusive),
};

/// The things of a job that shares the windows.
const WINDOWS_SHARED: Things = Things {
    simulator: false,
    gradle: false,
    window: Some(Access::Shared),
};

fn take(places: &Places, ask: &Ask) -> Reservation {
    reserve(places, ask, &|_| {}, &|| false)
        .unwrap()
        .expect("nothing stopped the wait")
}

/// The reservation of <ask>, taken without a wait: a wait fails the test.
fn take_at_once(places: &Places, ask: &Ask) -> Reservation {
    reserve(places, ask, &|said| panic!("{said}"), &|| false)
        .unwrap()
        .expect("nothing stopped the wait")
}

/// Starts a thread that takes the reservation <asked> makes of <hosts> as
/// a job of <standing>, and returns once the job says it waits: the
/// thread, which ends with the reservation, and the receiver that hears
/// when the job got it.
fn start_waiting(
    places: &Places,
    hosts: &[Capacity],
    asked: fn(&[Capacity]) -> Ask<'_>,
    of: Standing,
) -> (std::thread::JoinHandle<Reservation>, Receiver<Instant>) {
    let (places, hosts) = (places.clone(), hosts.to_vec());
    let (said, waits) = channel();
    let (got, started) = channel();
    let handle = std::thread::spawn(move || {
        let held = reserve(
            &places,
            &standing(asked(&hosts), of),
            &|_| {
                said.send(()).ok();
            },
            &|| false,
        )
        .unwrap()
        .expect("nothing stopped the wait");
        got.send(Instant::now()).unwrap();
        held
    });
    waits.recv().expect("the job says it waits");
    (handle, started)
}

fn normal() -> Standing {
    Standing::waits(Priority::Normal)
}

/// Jobs that use none of a host's things all start at once, however many
/// there are for its cores: the host's token pool, not the ledger, shares
/// out its cores.
#[test]
fn jobs_that_use_no_thing_all_start_at_once_on_one_host() {
    let scratch = Scratch::new("ledger-no-things");
    let places = scratch.places();
    let hosts = [capacity("mac", 1)];
    let jobs: Vec<Reservation> = (0..4)
        .map(|_| take_at_once(&places, &ask(Job::Cargo, &hosts, None)))
        .collect();
    assert_eq!(read(&places).unwrap().jobs_on()["mac"], 4);
    drop(jobs);
}

/// A job's tools run with every core of its host, which reach its commands
/// in `BUILDS_CORES` with the id that marks its processes.
#[test]
fn a_jobs_tools_run_with_its_hosts_cores() {
    let scratch = Scratch::new("ledger-cores");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let held = take_at_once(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(held.cores(), 14);
    assert_eq!(
        held.variables(),
        [(VARIABLE, "14".to_string()), (ID_VARIABLE, held.id()),]
    );
}

/// A job starts on its preferred host when it can take it, else on the
/// first of its hosts in their order.
#[test]
fn a_job_starts_on_its_preferred_host_else_on_the_first() {
    let scratch = Scratch::new("ledger-preferred");
    let places = scratch.places();
    let hosts = [capacity("m1", 8), capacity("m2", 8)];
    let first = take_at_once(&places, &ask(Job::Xcodebuild, &hosts, None));
    let preferred = take_at_once(&places, &ask(Job::Xcodebuild, &hosts, Some("m2")));
    assert_eq!((first.host.as_str(), preferred.host.as_str()), ("m1", "m2"));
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

/// A job in the simulator under <rule_words>.
fn in_simulator_under<'a>(hosts: &'a [Capacity], rule_words: &str) -> Ask<'a> {
    Ask {
        rule: Rule::named(rule_words).unwrap(),
        ..using(ask(Job::Simulator, hosts, None), SIMULATOR)
    }
}

/// A job in the simulator leases a booted device that no job leases first,
/// then one builds knows, then a new one, and its record names the device
/// it leases.
#[test]
fn a_job_in_the_simulator_leases_a_booted_device_first() {
    let scratch = Scratch::new("ledger-device");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    saw_on(&places, "mac", &[("builds-1", false), ("builds-2", true)]);
    let asked = in_simulator_under(&hosts, "devices-3+device-wait-0s");
    let first = take_at_once(&places, &asked);
    let second = take_at_once(&places, &asked);
    let third = take_at_once(&places, &asked);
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

/// With one device booted and in use, a second job in the simulator waits in
/// the device line and holds nothing. Once the line's wait reaches the rule's
/// threshold, with nothing else changing in the ledger, the job's wait ends
/// and it leases the shut down device, which boots it.
#[test]
fn a_second_job_in_the_simulator_boots_a_second_device_after_the_line_waits() {
    let scratch = Scratch::new("ledger-device-line");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    const WORDS: &str = "devices-2+device-wait-1s";
    let words = WORDS;
    saw_on(&places, "mac", &[("builds-1", true), ("builds-2", false)]);
    let first = take_at_once(&places, &in_simulator_under(&hosts, words));
    assert_eq!(first.device(), Some("builds-1".to_string()));
    let (waiter, started) = start_waiting(
        &places,
        &hosts,
        |hosts| in_simulator_under(hosts, WORDS),
        normal(),
    );
    assert!(started.try_recv().is_err(), "the line has not waited long");
    assert_eq!(read(&places).unwrap().reserved.len(), 1);
    started.recv().unwrap();
    assert_eq!(
        waiter.join().unwrap().device(),
        Some("builds-2".to_string()),
        "the first device is still in use"
    );
    drop(first);
}

/// The rule's devices cap the jobs in the simulator: under `devices-1` a
/// second job waits for the device however long the line waits, holding
/// nothing, and leases it once the first ends.
#[test]
fn a_job_in_the_simulator_waits_while_every_device_it_may_use_is_leased() {
    let scratch = Scratch::new("ledger-device-cap");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let first = take_at_once(
        &places,
        &in_simulator_under(&hosts, "devices-1+device-wait-0s"),
    );
    let (waiter, started) = start_waiting(
        &places,
        &hosts,
        |hosts| in_simulator_under(hosts, "devices-1+device-wait-0s"),
        normal(),
    );
    assert!(started.try_recv().is_err(), "the second job waits");
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved.len(), 1, "the waiting job holds nothing");
    assert_eq!(
        ledger.waiting[0].looks,
        [Look {
            host: "mac".to_string(),
            reason: WaitReason::Device
        }]
    );
    drop(first);
    started.recv().unwrap();
    assert_eq!(
        waiter.join().unwrap().device(),
        Some("builds-1".to_string())
    );
}

/// A job that uses the windows alone waits while another holds them, and a
/// job that uses no window starts meanwhile.
#[test]
fn a_window_job_waits_for_the_windows_and_others_pass_it() {
    let scratch = Scratch::new("ledger-window");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let first = take_at_once(
        &places,
        &using(ask(Job::Xcodebuild, &hosts, None), WINDOWS_ALONE),
    );
    let (waiter, started) = start_waiting(
        &places,
        &hosts,
        |hosts| using(ask(Job::Xcodebuild, hosts, None), WINDOWS_ALONE),
        normal(),
    );
    let other = take_at_once(&places, &ask(Job::Cargo, &hosts, None));
    assert!(started.try_recv().is_err(), "the window job still waits");
    drop(first);
    started.recv().unwrap();
    drop((other, waiter.join().unwrap()));
}

/// Jobs that share the windows run at once.
#[test]
fn jobs_that_share_the_windows_run_at_once() {
    let scratch = Scratch::new("ledger-window-shared");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let shared = using(ask(Job::Xcodebuild, &hosts, None), WINDOWS_SHARED);
    let first = take_at_once(&places, &shared);
    let second = take_at_once(&places, &shared);
    drop((first, second));
}

/// A thing whose lock a process outside the record holds, such as a run
/// whose builds process ended, keeps a job waiting until the lock frees,
/// with no change to the record.
#[test]
fn a_job_waits_for_a_lock_held_outside_the_record_until_it_frees() {
    let scratch = Scratch::new("ledger-unrecorded");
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
    let (waiter, started) = start_waiting(
        &places,
        &hosts,
        |hosts| using(ask(Job::Xcodebuild, hosts, None), WINDOWS_SHARED),
        normal(),
    );
    assert_eq!(
        read(&places).unwrap().waiting[0].looks[0].reason,
        WaitReason::Lock
    );
    drop(outside);
    started.recv().unwrap();
    drop(waiter.join().unwrap());
}

/// A job that waited for the windows gives that wait with its grant.
#[test]
fn a_job_that_waited_for_the_windows_gives_the_wait_with_its_grant() {
    let scratch = Scratch::new("ledger-wait-reason");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    let first = take_at_once(
        &places,
        &using(ask(Job::Xcodebuild, &hosts, None), WINDOWS_ALONE),
    );
    let (waiter, started) = start_waiting(
        &places,
        &hosts,
        |hosts| using(ask(Job::Xcodebuild, hosts, None), WINDOWS_ALONE),
        normal(),
    );
    drop(first);
    started.recv().unwrap();
    let waits = Given::of(&waiter.join().unwrap()).waits;
    assert_eq!(
        waits
            .iter()
            .map(|waited| (waited.host.as_str(), waited.reason))
            .collect::<Vec<_>>(),
        [("mac", WaitReason::Windows)]
    );
}

/// A record of a job on mac that holds <named>.
fn held_on_mac(named: Named, uses: Use) -> Held {
    Held {
        pid: 1,
        id: "1.0".to_string(),
        host: "mac".to_string(),
        uses,
        named,
        what: "a job".to_string(),
        worktree: None,
        standing: Standing::waits(Priority::Normal),
        started: 0,
    }
}

/// A job ahead in line on mac that asks for <things>.
fn waiter_for(things: Things) -> Waiter {
    Waiter {
        pid: 1,
        joined: 0,
        number: 0,
        priority: Priority::Normal,
        job: Job::Xcodebuild,
        what: "a job ahead".to_string(),
        worktree: None,
        things,
        hosts: vec!["mac".to_string()],
        looks: Vec::new(),
    }
}

/// Each thing has its own line: a job ahead that waits for a thing keeps a
/// later job that wants that thing off the host, and lets a job that wants
/// none of it pass. A job ahead that waits for a held thing the later job
/// does not use keeps it off nothing, since the later job leaves that wait
/// as it is.
#[test]
fn a_job_ahead_keeps_off_only_a_job_that_wants_the_thing_it_waits_for() {
    let host = capacity("mac", 14);
    let free = Ledger::default();
    let now = HostNow::new(
        &host,
        &free,
        Vec::new(),
        Rule::named(Rule::DEFAULT_NAME).unwrap(),
        0,
    );
    let windows = waiter_for(WINDOWS_ALONE);
    assert!(now.kept_by(&windows, WINDOWS_SHARED));
    assert!(!now.kept_by(&windows, Things::default()));
    assert!(!now.kept_by(&windows, SIMULATOR));
    let device = waiter_for(SIMULATOR);
    assert!(now.kept_by(&device, SIMULATOR));
    assert!(!now.kept_by(&device, WINDOWS_ALONE));
    let shared = waiter_for(WINDOWS_SHARED);
    assert!(!now.kept_by(&shared, WINDOWS_SHARED), "both share them");
    let gradle = Things {
        gradle: true,
        ..Things::default()
    };
    assert!(
        !now.kept_by(&waiter_for(gradle), gradle),
        "the daemons are shared"
    );
    // A job ahead that wants a device and the windows waits for the held
    // windows, which a job in the simulator alone does not use.
    let held = Ledger {
        reserved: vec![held_on_mac(
            Named {
                window: Some(Access::Exclusive),
                ..Named::default()
            },
            Use::Run,
        )],
        waiting: Vec::new(),
    };
    let now = HostNow::new(
        &host,
        &held,
        Vec::new(),
        Rule::named(Rule::DEFAULT_NAME).unwrap(),
        0,
    );
    let both = waiter_for(Things {
        simulator: true,
        window: Some(Access::Exclusive),
        ..Things::default()
    });
    assert!(!now.kept_by(&both, SIMULATOR));
    assert!(now.kept_by(&both, WINDOWS_ALONE));
}

/// A job that did not start waits for the first of the reasons in order:
/// the pause, a held thing, a job ahead, else a lock outside the ledger.
#[test]
fn a_job_waits_for_the_pause_a_held_thing_a_job_ahead_or_a_lock_in_that_order() {
    let host = capacity("mac", 14);
    let rule = Rule::named("devices-1").unwrap();
    let ledger = Ledger {
        reserved: vec![
            held_on_mac(
                Named {
                    window: Some(Access::Exclusive),
                    ..Named::default()
                },
                Use::Run,
            ),
            held_on_mac(
                Named {
                    devices: vec!["builds-1".to_string()],
                    ..Named::default()
                },
                Use::Run,
            ),
            held_on_mac(
                Named {
                    gradle: true,
                    ..Named::default()
                },
                Use::Upkeep,
            ),
        ],
        waiting: Vec::new(),
    };
    let now = HostNow::new(&host, &ledger, Vec::new(), rule, 0);
    let gradle = Things {
        gradle: true,
        ..Things::default()
    };
    assert_eq!(
        now.why_waits(WINDOWS_SHARED, true, false),
        WaitReason::Paused
    );
    assert_eq!(
        now.why_waits(WINDOWS_SHARED, false, true),
        WaitReason::Windows
    );
    assert_eq!(now.why_waits(gradle, false, false), WaitReason::Gradle);
    assert_eq!(now.why_waits(SIMULATOR, false, false), WaitReason::Device);
    assert_eq!(
        now.why_waits(Things::default(), false, true),
        WaitReason::Line
    );
    assert_eq!(
        now.why_waits(Things::default(), false, false),
        WaitReason::Lock
    );
}

/// Whether a job would start on a host now: its things are free there and
/// no job ahead waits there for one of them.
#[test]
fn a_job_starts_on_a_host_whose_things_are_free_and_wanted_by_no_job_ahead() {
    let scratch = Scratch::new("ledger-starts-on");
    let places = scratch.places();
    let host = capacity("mac", 14);
    let rule = Rule::named(Rule::DEFAULT_NAME).unwrap();
    assert!(starts_on(&places, &host, WINDOWS_ALONE, rule).unwrap());
    let windows = take_at_once(
        &places,
        &using(
            ask(Job::Xcodebuild, std::slice::from_ref(&host), None),
            WINDOWS_ALONE,
        ),
    );
    assert!(!starts_on(&places, &host, WINDOWS_ALONE, rule).unwrap());
    assert!(starts_on(&places, &host, Things::default(), rule).unwrap());
    drop(windows);
    Reservation::window_wait_for_test(&places, "mac");
    assert!(
        !starts_on(&places, &host, WINDOWS_SHARED, rule).unwrap(),
        "a job ahead waits for the windows"
    );
    assert!(starts_on(&places, &host, SIMULATOR, rule).unwrap());
}

/// A job asked while builds is paused waits, holding nothing, and starts
/// once builds resumes; the pause stops no running job.
#[test]
fn a_job_asked_while_builds_is_paused_waits_and_starts_after_resume() {
    let scratch = Scratch::new("ledger-paused");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    let running = take_at_once(&places, &ask(Job::Cargo, &hosts, None));
    crate::pause::set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    let (said, heard) = channel::<String>();
    let asking = {
        let places = places.clone();
        std::thread::spawn(move || {
            let hosts = [capacity("mac", 8)];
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
            .host
            .clone()
        })
    };
    let words = heard.recv().unwrap();
    assert!(
        words.contains("builds is paused by grid-coordinator") && words.contains("fix builds"),
        "{words}"
    );
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved.len(), 1, "the paused job holds nothing");
    assert_eq!(ledger.waiting[0].looks[0].reason, WaitReason::Paused);
    crate::pause::clear(&places).unwrap();
    assert_eq!(asking.join().unwrap(), "mac");
    drop(running);
}

/// A person's job runs while builds is paused, and a job of anyone else
/// waits.
#[test]
fn a_person_job_runs_while_builds_is_paused() {
    let scratch = Scratch::new("ledger-person-paused");
    let places = scratch.places();
    let hosts = [capacity("mac", 8)];
    crate::pause::set(&places, "grid-coordinator", "fix builds", 1_000).unwrap();
    let person = take_at_once(
        &places,
        &standing(
            ask(Job::Cargo, &hosts, None),
            Standing::of(Priority::Normal, true),
        ),
    );
    assert_eq!(person.host, "mac");
}

/// A person's job that waits for a thing waits as any job does: it stops no
/// running job, and it starts ahead of a normal job that began to wait
/// before it.
#[test]
fn a_person_job_waits_for_a_thing_and_starts_ahead_of_an_earlier_waiting_job() {
    let scratch = Scratch::new("ledger-person-first");
    let places = scratch.places();
    let hosts = [capacity("mac", 4)];
    fn windows(hosts: &[Capacity]) -> Ask<'_> {
        using(ask(Job::Xcodebuild, hosts, None), WINDOWS_ALONE)
    }
    let running = take_at_once(&places, &windows(&hosts));
    let (normal_job, normal_started) = start_waiting(&places, &hosts, windows, normal());
    let (person_job, person_started) = start_waiting(
        &places,
        &hosts,
        windows,
        Standing::of(Priority::Normal, true),
    );
    let ledger = read(&places).unwrap();
    assert_eq!(
        ledger.reserved.len(),
        1,
        "the running job keeps the windows"
    );
    assert_eq!(ledger.waiting.len(), 2);
    assert_eq!(ledger.waiting[0].priority, Priority::Person);
    drop(running);
    let person_at = person_started.recv().unwrap();
    drop(person_job.join().unwrap());
    let normal_at = normal_started.recv().unwrap();
    drop(normal_job.join().unwrap());
    assert!(person_at <= normal_at, "the person's job starts first");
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
    let scratch = Scratch::new("ledger-nice");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let before = nice();
    let first = take(
        &places,
        &standing(
            ask(Job::Cargo, &hosts, None),
            Standing::of(Priority::Normal, true),
        ),
    );
    assert_eq!(
        (nice(), first.niced(vec!["x".into()])),
        (before, vec!["x".into()])
    );
    let second = take(&places, &ask(Job::Cargo, &hosts, None));
    assert_eq!(nice(), before + NICE);
    assert_eq!(second.niced(vec!["x".into()]), ["nice", "-n", "5", "x"]);
}

/// A record whose process ended counts for nothing, and the read deletes
/// it.
#[test]
fn a_reservation_of_a_process_that_ended_counts_for_nothing() {
    let scratch = Scratch::new("ledger-dead");
    let places = scratch.places();
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    let dir = dir_of(&places);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("reserved.{pid}.0"));
    std::fs::write(
        &file,
        "mac\trun\t\t\texclusive\ta run that ended\t\tnormal\t\t0\n",
    )
    .unwrap();
    assert!(read(&places).unwrap().reserved.is_empty());
    assert!(!file.exists(), "the read deletes the record");
    let hosts = [capacity("mac", 8)];
    drop(take_at_once(
        &places,
        &using(ask(Job::Xcodebuild, &hosts, None), WINDOWS_ALONE),
    ));
}

/// The stop of idle things holds the devices and the Gradle lock no job
/// holds, names them in the record, and says why it left each other
/// device; it counts as no job.
#[test]
fn the_stop_of_idle_things_holds_what_no_job_holds() {
    let scratch = Scratch::new("ledger-upkeep");
    let places = scratch.places();
    let hosts = [capacity("mac", 14)];
    let running = take_at_once(&places, &in_simulator_under(&hosts, Rule::DEFAULT_NAME));
    let devices = ["builds-1", "builds-2"].map(String::from);
    let upkeep = hold_free(&places, "mac", "the stop", &devices, true).unwrap();
    assert_eq!(
        upkeep.left,
        [("builds-1".to_string(), Left::Reserved("a test".to_string()))]
    );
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
    assert_eq!(ledger.jobs_on()["mac"], 1, "the stop is no job");
    drop((stop, running));
}

/// A process that holds an upkeep hold for itself (the dashboard's stop of
/// unused devices) is no job: a run it started inherits nothing from the hold,
/// and still inherits from the reservation of a job that started it.
#[test]
fn a_run_inherits_from_the_job_that_started_it_never_from_its_parents_upkeep() {
    use crate::procs::{Process, Processes};
    let scratch = Scratch::new("ledger-ancestor-upkeep");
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

/// The lines name, for each host, how many jobs run there, what holds its
/// things, and who waits.
#[test]
fn the_lines_say_each_hosts_jobs_what_holds_its_things_and_who_waits() {
    let scratch = Scratch::new("ledger-lines");
    let places = scratch.places();
    let hosts = [capacity("mac", 8), capacity("m2", 4)];
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    assert_eq!(
        lines(&places, &hosts).unwrap(),
        ["mac runs 0 jobs", "m2 runs 0 jobs"]
    );
    let cargo = take_at_once(&places, &ask(Job::Cargo, &hosts[..1], None));
    let windows = take_at_once(
        &places,
        &using(ask(Job::Xcodebuild, &hosts[..1], None), WINDOWS_ALONE),
    );
    Reservation::window_wait_for_test(&places, "mac");
    assert_eq!(
        lines(&places, &hosts[..1]).unwrap(),
        ["mac runs 2 jobs (a test; a test: the windows); waiting: a window step (xcodebuild)"]
    );
    drop((cargo, windows));
}

/// No two wait reasons share a word, so each word names one reason.
#[test]
fn no_two_wait_reasons_share_a_word() {
    let words: BTreeSet<&str> = WaitReason::ALL.map(WaitReason::word).into();
    assert_eq!(words.len(), WaitReason::ALL.len());
}

/// A reason's word names it, and a word that names no reason parses to
/// none.
#[test]
fn a_wait_reasons_word_names_it() {
    assert_eq!(WaitReason::parse("device"), Some(WaitReason::Device));
    assert_eq!(WaitReason::parse("memory"), None);
}

/// The time from one look to the next counts for each host's reason at the
/// first, and a look that finds no reason ends the count.
#[test]
fn a_wait_counts_each_stretch_between_looks_for_the_reasons_of_its_first_look() {
    let look = |host: &str, reason| Look {
        host: host.to_string(),
        reason,
    };
    let mut clock = WaitClock::default();
    clock.look(
        1_000,
        &[
            look("mac", WaitReason::Windows),
            look("m1", WaitReason::Line),
        ],
    );
    clock.look(3_000, &[look("mac", WaitReason::Device)]);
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
            waited("mac", WaitReason::Windows, 2_000),
            waited("mac", WaitReason::Device, 500),
        ]
    );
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
    let scratch = Scratch::new("ledger-person-flag");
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
    let scratch = Scratch::new("ledger-person-priority");
    let places = scratch.places();
    let _job = Reservation::in_ledger_for_test(&places, "mac", 4);
    let (path, text) = persons_record(&places);
    let damaged = text.replace("\tperson\t1\t", "\tnormal\t1\t");
    assert_ne!(damaged, text);
    fails_as_no_reservation(&places, &path, &damaged);
}

/// A `builds run` job reserves on this Mac at once and shows in the ledger
/// under the kind that the ledger reads back.
#[test]
fn a_run_job_starts_at_once_and_reads_back_as_a_run() {
    let scratch = Scratch::new("ledger-run-job");
    let places = scratch.places();
    let held = reserve_here_as(
        (&places, Rule::named(Rule::DEFAULT_NAME).unwrap()),
        Job::Run,
        normal(),
        ("builds run solver", None),
        &|said| panic!("{said}"),
    )
    .unwrap();
    let ledger = read(&places).unwrap();
    assert_eq!(ledger.reserved[0].what, "builds run solver");
    drop(held);
    assert!(read(&places).unwrap().reserved.is_empty());
}

/// The default rule reads, a removed word of the booking fails, and the
/// install's move takes the booking's words out of the live rule's file
/// and keeps the others.
#[test]
fn the_move_to_format_15_takes_the_bookings_words_out_of_the_live_rule() {
    assert_eq!(
        Rule::named(Rule::DEFAULT_NAME).unwrap(),
        Rule {
            apps_on_this_mac: true,
            cargo_off_this_mac: true,
            devices_max: 2,
            device_wait: std::time::Duration::from_secs(63),
            device_idle: std::time::Duration::from_secs(630),
            lane_checkouts: LaneCaps {
                mac: 2,
                ios: 2,
                android: 2,
                web: 4,
            },
        }
    );
    assert!(Rule::named("mem-50").is_err());
    let scratch = Scratch::new("ledger-live-rule-move");
    let places = scratch.places();
    drop_booking_words(&places).unwrap();
    assert!(!places.live_rule_file().exists(), "no file stays none");
    let file = places.live_rule_file();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        "apps-local+cargo-m1+devices-2+never-shut+idle-2048m+checkouts-mac-2+p70+device-wait-30s+mem-50+job-max-4g\nset by hand\n",
    )
    .unwrap();
    assert!(Rule::live(&places).is_err());
    drop_booking_words(&places).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "apps-local+cargo-m1+devices-2+checkouts-mac-2+device-wait-30s\nset by hand\n"
    );
    assert_eq!(
        Rule::live(&places).unwrap(),
        Rule::named("apps-local+cargo-m1+devices-2+checkouts-mac-2+device-wait-30s").unwrap()
    );
}
