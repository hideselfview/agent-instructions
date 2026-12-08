use super::*;
use crate::host_room::Measured;
use crate::reservations::WaitReason;

const GB: u64 = 1_000_000_000;

fn host(name: &str, cores: u32, bookable: u64) -> Host {
    Host {
        capacity: Capacity {
            host: name.to_string(),
            cores,
        },
        memory: HostMemory {
            measured: Measured {
                total: bookable + 4 * GB,
                reserve: 4 * GB,
                gradle_running: false,
                devices: BTreeMap::new(),
                pressure: crate::host_memory::Pressure::Normal,
            },
            warm: crate::bookings::Warm {
                device_running: 2 * GB,
                gradle: 3 * GB,
            },
            keeps_simulators: true,
        },
        idle_device: GB,
        background: vec![(0, 0.0)],
        shows_windows: vec![false, true],
    }
}

/// A cargo job on `local` that books <cores>, asks at <arrival>, and keeps
/// <rate> cores busy for <wall_ms>.
fn job(cores: u32, arrival: Arrival, (rate, wall_ms): (f64, f64)) -> Job {
    Job {
        what: format!("a job of {cores} cores"),
        kind: reservations::Job::Cargo,
        priority: Priority::Normal,
        booking: Booking {
            cores,
            from: "a test".to_string(),
        },
        busy_at_most: None,
        memory: GB,
        things: Things::default(),
        hosts: vec!["local".to_string()],
        warm: None,
        arrival,
        before_ms: 0,
        work: vec![Stretch {
            cpu_ms: rate * wall_ms,
            wall_ms,
        }],
        tools_then: cores,
        leaves_window_host: false,
        build: BuildPart::Alone,
    }
}

fn starts(replay: &Replay) -> Vec<i64> {
    replay.jobs.iter().map(|ran| ran.started_ms).collect()
}

#[test]
fn a_job_waits_until_the_job_that_holds_the_cores_it_needs_ends() {
    let jobs = [
        job(4, Arrival::At(0), (4.0, 10_000.0)),
        job(2, Arrival::At(1_000), (2.0, 5_000.0)),
    ];
    let replay = run(&[host("local", 4, 32 * GB)], &jobs, Rule::BASE).unwrap();
    assert_eq!(starts(&replay), [0, 10_000]);
    assert_eq!(replay.jobs[1].waited_ms(), 9_000);
    assert_eq!(replay.jobs[1].ended_ms, 15_000);
}

#[test]
fn a_job_asks_the_recorded_gap_after_the_job_before_it_ends() {
    let jobs = [
        job(4, Arrival::At(0), (4.0, 10_000.0)),
        job(
            4,
            Arrival::After {
                job: 0,
                gap_ms: 3_000,
            },
            (4.0, 2_000.0),
        ),
    ];
    let replay = run(&[host("local", 4, 32 * GB)], &jobs, Rule::BASE).unwrap();
    assert_eq!(replay.jobs[1].asked_ms, 13_000);
    assert_eq!(replay.jobs[1].waited_ms(), 0);
}

#[test]
fn work_outside_builds_slows_the_jobs_that_share_its_host() {
    let mut busy = host("local", 4, 32 * GB);
    busy.background = vec![(0, 2.0)];
    let replay = run(
        &[busy],
        &[job(4, Arrival::At(0), (4.0, 10_000.0))],
        Rule::BASE,
    )
    .unwrap();
    assert_eq!(replay.jobs[0].ended_ms, 20_000);
    assert_eq!(replay.jobs[0].busy_ms.round(), 20_000.0);
    assert_eq!(replay.jobs[0].alone_ms.round(), 10_000.0);
}

#[test]
fn a_stretch_of_no_cpu_takes_its_time_however_busy_the_host() {
    let mut busy = host("local", 4, 32 * GB);
    busy.background = vec![(0, 4.0)];
    let replay = run(
        &[busy],
        &[job(4, Arrival::At(0), (0.0, 3_000.0))],
        Rule::BASE,
    )
    .unwrap();
    assert_eq!(replay.jobs[0].ended_ms, 3_000);
}

/// A job of 2 cores holds half a host from 0 to 100 s, a job of 4 asks at
/// 1 s and a job of 2 at 2 s.
fn one_waits_for_the_whole_host() -> [Job; 3] {
    [
        job(2, Arrival::At(0), (2.0, 100_000.0)),
        job(4, Arrival::At(1_000), (4.0, 10_000.0)),
        job(2, Arrival::At(2_000), (2.0, 10_000.0)),
    ]
}

/// The live rule with the line clause, a job keeping off a host that a job
/// ahead of it waits for, where every job waits for all the cores it books.
const WITH_LINE: Rule = Rule {
    line_keeps_hosts: true,
    starts_short_from: None,
    ..Rule::BASE
};

#[test]
fn the_line_keeps_a_later_job_off_the_cores_a_job_ahead_waits_for() {
    let replay = run(
        &[host("local", 4, 32 * GB)],
        &one_waits_for_the_whole_host(),
        WITH_LINE,
    )
    .unwrap();
    assert_eq!(starts(&replay), [0, 100_000, 110_000]);
}

/// The later job waits for the line while the job ahead keeps the host's
/// free cores, then for the cores while that job runs on all of them.
#[test]
fn a_job_waits_in_the_replay_for_the_reason_of_the_lines_last_look() {
    let replay = run(
        &[host("local", 4, 32 * GB)],
        &one_waits_for_the_whole_host(),
        WITH_LINE,
    )
    .unwrap();
    let waited = |reason, ms| Waited {
        host: "local".to_string(),
        reason,
        ms,
    };
    assert_eq!(
        replay.jobs[2].waits,
        [
            waited(WaitReason::Cores, 10_000),
            waited(WaitReason::Line, 98_000)
        ]
    );
}

#[test]
fn without_the_line_clause_a_later_job_takes_the_free_cores() {
    let rule = Rule {
        line_keeps_hosts: false,
        starts_short_from: None,
        ..Rule::BASE
    };
    let replay = run(
        &[host("local", 4, 32 * GB)],
        &one_waits_for_the_whole_host(),
        rule,
    )
    .unwrap();
    assert_eq!(starts(&replay), [0, 100_000, 2_000]);
}

#[test]
fn a_job_that_starts_short_runs_at_the_cores_its_tools_get() {
    let rule = Rule {
        starts_short_from: Some(2),
        ..Rule::BASE
    };
    let jobs = [
        job(2, Arrival::At(0), (2.0, 100_000.0)),
        job(4, Arrival::At(1_000), (4.0, 10_000.0)),
    ];
    let replay = run(&[host("local", 4, 32 * GB)], &jobs, rule).unwrap();
    assert_eq!(starts(&replay), [0, 1_000]);
    assert_eq!(replay.jobs[1].ended_ms, 21_000);
}

/// A job of 4 cores that keeps 1 busy frees the other 3 to the line once
/// its run starts, when its reservation follows its CPU.
#[test]
fn a_reservation_that_tracks_cpu_frees_the_cores_its_job_leaves_idle() {
    let rule = Rule {
        tracks_cpu: true,
        ..Rule::BASE
    };
    let jobs = [
        job(4, Arrival::At(0), (1.0, 100_000.0)),
        job(3, Arrival::At(1_000), (3.0, 10_000.0)),
    ];
    let replay = run(&[host("local", 4, 32 * GB)], &jobs, rule).unwrap();
    assert_eq!(starts(&replay), [0, 1_000]);
}

/// A job goes to the host with the larger share of its cores free under
/// the share placement, though the other has more free cores.
#[test]
fn a_job_goes_to_the_host_with_the_larger_free_share_under_share_placement() {
    let rule = Rule {
        placement: reservations::Placement::MostFreeShare,
        ..Rule::BASE
    };
    let mut holder = job(2, Arrival::At(0), (2.0, 100_000.0));
    holder.hosts = vec!["local".to_string()];
    let mut placed = job(2, Arrival::At(1_000), (2.0, 10_000.0));
    placed.hosts = vec!["local".to_string(), "m1".to_string()];
    let hosts = [host("local", 14, 32 * GB), host("m1", 10, 32 * GB)];
    let replay = run(&hosts, &[holder, placed], rule).unwrap();
    // local has 12 of 14 free, more cores and a smaller share than m1's 10
    // of 10.
    assert_eq!(replay.jobs[1].host, "m1");
}

/// A 2 GB cargo run with both hosts free goes under memory-fit placement to
/// the host where more of its bookable memory is left, though the other has
/// more free cores.
#[test]
fn a_cargo_run_goes_where_memory_is_left_in_proportion_under_memfit() {
    let hosts = [host("local", 10, 28 * GB), host("m1", 12, 12 * GB)];
    let mut run_of = job(2, Arrival::At(0), (2.0, 10_000.0));
    run_of.memory = 2 * GB;
    run_of.hosts = vec!["m1".to_string(), "local".to_string()];
    let memfit = Rule {
        placement: reservations::Placement::MostMemoryLeft,
        ..Rule::BASE
    };
    // local leaves 26 of 28 GB, m1 10 of 12.
    let replay = run(&hosts, std::slice::from_ref(&run_of), memfit).unwrap();
    assert_eq!(replay.jobs[0].host, "local");
    let replay = run(&hosts, &[run_of], Rule::BASE).unwrap();
    assert_eq!(replay.jobs[0].host, "m1");
}

/// An app build whose largest step does not fit on m1 goes under memory-fit
/// placement to this Mac, though its first step fits on m1, and its later
/// steps run in the same place.
#[test]
fn an_app_build_whose_largest_step_does_not_fit_on_m1_goes_to_this_mac() {
    let hosts = [host("local", 10, 28 * GB), host("m1", 10, 12 * GB)];
    let need = |memory| reservations::Need {
        cores: 2,
        takes_core_count: false,
        memory,
        things: Things::default(),
        takes_back: false,
    };
    let mut first = job(2, Arrival::At(0), (2.0, 10_000.0));
    first.memory = 2 * GB;
    first.hosts = vec!["m1".to_string(), "local".to_string()];
    first.build = BuildPart::First(vec![need(2 * GB), need(14 * GB)]);
    let mut later = job(2, Arrival::After { job: 0, gap_ms: 0 }, (2.0, 10_000.0));
    later.memory = 14 * GB;
    later.hosts = vec!["m1".to_string()];
    later.build = BuildPart::Follows(0);
    let memfit = Rule {
        placement: reservations::Placement::MostMemoryLeft,
        ..Rule::BASE
    };
    let replay = run(&hosts, &[first.clone(), later.clone()], memfit).unwrap();
    assert_eq!(replay.jobs[0].host, "local");
    assert_eq!(replay.jobs[1].host, "local");
    // Judged by its first step alone, the build goes to m1, the first host.
    first.build = BuildPart::Alone;
    later.hosts = vec!["local".to_string()];
    later.build = BuildPart::Alone;
    let replay = run(&hosts, &[first, later], Rule::BASE).unwrap();
    assert_eq!(replay.jobs[0].host, "m1");
}

/// A step in a simulator device of a build on a host that keeps none runs on
/// this Mac, so memory fit leaves it out of that host's memory left.
#[test]
fn a_simulator_step_counts_against_a_host_only_where_the_host_keeps_simulators() {
    let mut local = host("local", 10, 28 * GB);
    local.memory.keeps_simulators = true;
    let mut m1 = host("m1", 10, 28 * GB);
    m1.memory.keeps_simulators = false;
    let step = |memory, simulator| reservations::Need {
        cores: 2,
        takes_core_count: false,
        memory,
        things: Things {
            simulator,
            ..Things::default()
        },
        takes_back: false,
    };
    let mut first = job(2, Arrival::At(0), (2.0, 10_000.0));
    first.memory = 2 * GB;
    first.hosts = vec!["local".to_string(), "m1".to_string()];
    first.build = BuildPart::First(vec![step(2 * GB, false), step(12 * GB, true)]);
    let memfit = Rule {
        placement: reservations::Placement::MostMemoryLeft,
        ..Rule::BASE
    };
    // Only local would book the simulator step, so m1 leaves more.
    let replay = run(&[local, m1], &[first], memfit).unwrap();
    assert_eq!(replay.jobs[0].host, "m1");
}

/// A cargo run goes under `cargo-m1` to the other host whenever it has room,
/// though this Mac is warm for the run and has more cores free, and to this
/// Mac when the other host lacks the cores.
#[test]
fn a_cargo_run_goes_to_the_other_host_whenever_it_has_room_under_cargo_m1() {
    let hosts = [host("local", 14, 28 * GB), host("m1", 10, 12 * GB)];
    let mut run_of = job(2, Arrival::At(0), (2.0, 10_000.0));
    run_of.hosts = vec!["m1".to_string(), "local".to_string()];
    run_of.warm = Some("worktree test".to_string());
    let mut before = run_of.clone();
    before.hosts = vec!["local".to_string()];
    before.arrival = Arrival::At(0);
    run_of.arrival = Arrival::After { job: 0, gap_ms: 0 };
    let off = Rule {
        cargo_off_this_mac: true,
        ..Rule::BASE
    };
    // The first run is warm on this Mac; the second goes where it prefers
    // under live, and to m1 under cargo-m1.
    let replay = run(&hosts, &[before.clone(), run_of.clone()], Rule::BASE).unwrap();
    assert_eq!(replay.jobs[1].host, "local");
    let replay = run(&hosts, &[before.clone(), run_of.clone()], off).unwrap();
    assert_eq!(replay.jobs[1].host, "m1");
    // With m1's cores all reserved, the run waits for them on m1 no longer
    // than it takes to go to this Mac: it goes to this Mac.
    let mut holder = job(10, Arrival::At(0), (2.0, 100_000.0));
    holder.hosts = vec!["m1".to_string()];
    let mut run_two = run_of;
    run_two.arrival = Arrival::At(1_000);
    let replay = run(&hosts, &[holder, run_two], off).unwrap();
    assert_eq!(replay.jobs[1].host, "local");
}

#[test]
fn a_job_waits_for_memory_while_another_job_holds_cores() {
    let mut jobs = [
        job(1, Arrival::At(0), (1.0, 10_000.0)),
        job(1, Arrival::At(1_000), (1.0, 10_000.0)),
    ];
    for job in &mut jobs {
        job.memory = 6 * GB;
    }
    let replay = run(&[host("local", 4, 10 * GB)], &jobs, Rule::BASE).unwrap();
    assert_eq!(starts(&replay), [0, 10_000]);
}

#[test]
fn a_job_that_opens_windows_alone_waits_for_the_one_that_holds_them() {
    let window = Things {
        window: Some(reservations::WindowUse {
            access: crate::host_lock::Access::Exclusive,
            draws: Some(false),
        }),
        ..Things::default()
    };
    let mut jobs = [
        job(1, Arrival::At(0), (1.0, 10_000.0)),
        job(1, Arrival::At(1_000), (1.0, 10_000.0)),
    ];
    for job in &mut jobs {
        job.kind = reservations::Job::Xcodebuild;
        job.things = window;
    }
    let replay = run(&[host("local", 4, 32 * GB)], &jobs, Rule::BASE).unwrap();
    assert_eq!(starts(&replay), [0, 10_000]);
}

#[test]
fn a_cargo_job_leaves_the_window_host_to_a_window_job_that_waits_for_it() {
    let window = Things {
        window: Some(reservations::WindowUse {
            access: crate::host_lock::Access::Exclusive,
            draws: Some(false),
        }),
        ..Things::default()
    };
    let mut other = host("m1", 4, 32 * GB);
    other.shows_windows = Vec::new();
    let mut steps = [
        job(4, Arrival::At(0), (4.0, 10_000.0)),
        job(2, Arrival::At(1_000), (2.0, 10_000.0)),
    ];
    for step in &mut steps {
        step.kind = reservations::Job::Xcodebuild;
        step.things = window;
    }
    let mut cargo = job(2, Arrival::At(2_000), (2.0, 10_000.0));
    cargo.hosts = vec!["local".to_string(), "m1".to_string()];
    cargo.leaves_window_host = true;
    let jobs = [steps[0].clone(), steps[1].clone(), cargo];
    let replay = run(&[host("local", 4, 32 * GB), other], &jobs, Rule::BASE).unwrap();
    assert_eq!(replay.jobs[2].host, "m1");
    assert_eq!(replay.jobs[2].started_ms, 2_000);
}

#[test]
fn a_job_on_a_host_the_replay_lacks_fails_the_replay() {
    let mut lost = job(1, Arrival::At(0), (1.0, 1_000.0));
    lost.hosts = vec!["gone".to_string()];
    let error = run(&[host("local", 4, 32 * GB)], &[lost], Rule::BASE)
        .unwrap_err()
        .text();
    assert!(error.contains("host gone"), "{error}");
}

#[test]
fn a_host_counts_the_cores_in_use_in_each_quarter_hour() {
    let mut busy = host("local", 4, 32 * GB);
    busy.background = vec![(0, 1.0)];
    let replay = run(
        &[busy],
        &[job(2, Arrival::At(0), (2.0, 10_000.0))],
        Rule::BASE,
    )
    .unwrap();
    let (sum, ticks) = replay.hosts["local"].quarters[&0];
    assert_eq!(ticks, 10);
    assert_eq!(sum, 30.0);
}

#[test]
fn a_host_with_no_cpu_samples_fails_the_replay() {
    let mut unsampled = host("local", 4, 32 * GB);
    unsampled.background = Vec::new();
    let error = run(
        &[unsampled],
        &[job(1, Arrival::At(0), (1.0, 1_000.0))],
        Rule::BASE,
    )
    .unwrap_err()
    .text();
    assert!(error.contains("no CPU samples"), "{error}");
}
