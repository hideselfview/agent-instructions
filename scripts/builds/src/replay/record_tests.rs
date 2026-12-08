use super::*;

/// A cargo test of 4 cores in worktree <agent> that asked at <asked_ms>,
/// ran on `local` until <ended_ms> and kept 2 cores busy.
pub(in crate::replay) fn recorded(agent: &str, asked_ms: i64, ended_ms: i64) -> Recorded {
    let wall_ms = ended_ms - asked_ms;
    Recorded {
        what: format!("a cargo test in {agent}"),
        agent: Agent::Worktree(agent.to_string()),
        kind: Job::Cargo,
        repo: "bae".to_string(),
        pool: "cargo test".to_string(),
        line: Some(Booking {
            cores: 4,
            from: "`cores cargo test 4`".to_string(),
        }),
        priority: Priority::Normal,
        things: Things::default(),
        hosts: vec![crate::host::LOCAL.to_string()],
        here: false,
        warm: None,
        asked_ms,
        waited_ms: Some(0),
        host: crate::host::LOCAL.to_string(),
        before_ms: 0,
        ended_ms,
        wall_ms,
        cpu_ms: 2 * wall_ms,
        cpu: None,
        granted: None,
    }
}

fn cores() -> HashMap<String, u32> {
    HashMap::from([(crate::host::LOCAL.to_string(), 14)])
}

#[test]
fn a_job_asks_its_gap_after_the_job_of_its_agent_that_ended_last_before_it() {
    let jobs = [
        recorded("side-1", 0, 10_000),
        recorded("side-2", 1_000, 50_000),
        recorded("side-1", 4_000, 12_000),
        recorded("side-1", 15_000, 20_000),
    ];
    assert_eq!(
        arrivals(&jobs),
        [
            Arrival::At(0),
            Arrival::At(1_000),
            Arrival::At(4_000),
            Arrival::After {
                job: 2,
                gap_ms: 3_000
            },
        ]
    );
}

#[test]
fn the_first_step_of_a_build_asks_its_gap_after_the_last_step_of_the_build_before_it_in_its_checkout()
 {
    let step = |run: i64, asked_ms: i64, ended_ms: i64, checkout: &str| {
        let mut step = recorded("unused", asked_ms, ended_ms);
        step.agent = Agent::Build {
            store: 0,
            run,
            checkout: format!("bae {checkout}"),
        };
        step
    };
    let jobs = [
        step(1, 0, 10_000, "builds-mac-1"),
        step(1, 12_000, 20_000, "builds-mac-1"),
        step(2, 25_000, 30_000, "builds-mac-1"),
        step(3, 26_000, 30_000, "builds-mac-2"),
    ];
    assert_eq!(
        arrivals(&jobs),
        [
            Arrival::At(0),
            Arrival::After {
                job: 0,
                gap_ms: 2_000
            },
            // Build 2 waits for the checkout until build 1 ends.
            Arrival::After {
                job: 1,
                gap_ms: 5_000
            },
            // Another checkout takes its build at once.
            Arrival::At(26_000),
        ]
    );
}

#[test]
fn a_job_runs_each_interval_of_its_record_as_a_stretch() {
    let mut job = recorded("side-1", 0, 12_000);
    job.cpu = Some(vec![
        CpuSample {
            at_ms: 5_000,
            cpu_ms: 20_000,
        },
        CpuSample {
            at_ms: 10_000,
            cpu_ms: 0,
        },
        CpuSample {
            at_ms: 12_000,
            cpu_ms: 1_000,
        },
    ]);
    let stretch = |cpu_ms: f64, wall_ms: f64| Stretch { cpu_ms, wall_ms };
    assert_eq!(
        stretches(&job),
        [
            stretch(20_000.0, 5_000.0),
            stretch(0.0, 5_000.0),
            stretch(1_000.0, 2_000.0)
        ]
    );
    job.cpu = None;
    assert_eq!(stretches(&job), [stretch(24_000.0, 12_000.0)]);
}

/// A record of one cargo test that asks at 100 s, after runs that kept
/// 1 to 10 cores busy, and a run that kept 12 and began before it asked but
/// ended after.
fn measured_before() -> Record {
    let mut runs: Vec<Measured> = (1..=10)
        .map(|busy| Measured {
            at: i64::from(busy),
            written_ms: i64::from(busy) * 1000 + 500,
            busy: Some(busy),
            own_memory: None,
        })
        .collect();
    runs.push(Measured {
        at: 90,
        written_ms: 101_000,
        busy: Some(12),
        own_memory: None,
    });
    Record {
        jobs: vec![recorded("side-1", 100_000, 110_000)],
        runs: HashMap::from([(("bae".to_string(), "cargo test".to_string()), runs)]),
        ..Record::default()
    }
}

#[test]
fn a_job_books_the_rules_percentile_of_the_runs_measured_before_it_asked() {
    let record = measured_before();
    let cores_at = |percentile: usize| {
        let rule = Rule {
            booking_percentile: percentile,
            ..Rule::LIVE
        };
        let (jobs, unlisted) = jobs(&record, rule, &cores()).unwrap();
        assert_eq!(unlisted, 0);
        jobs[0].booking.cores
    };
    let busy: Vec<u32> = (1..=10).collect();
    let expected = |percentile: usize| {
        crate::bookings::Busy::of("cargo test", busy.clone(), percentile)
            .unwrap()
            .high
    };
    // The run that ended after the ask would change the booking.
    let with_late: Vec<u32> = busy.iter().copied().chain([12]).collect();
    assert_ne!(
        crate::bookings::Busy::of("cargo test", with_late, 90)
            .unwrap()
            .high,
        expected(90)
    );
    assert_eq!(cores_at(90), expected(90));
    assert_eq!(cores_at(50), expected(50));
    assert!(cores_at(50) < cores_at(90));
}

/// A job with no grant in the record had its tools run with the cores
/// today's rule books, 8 of the runs that kept 1 to 10 busy, or with all of
/// its host's when it has fewer.
#[test]
fn a_job_without_a_grant_had_the_tools_todays_rule_gives_on_its_host() {
    let mut record = measured_before();
    record.jobs[0].line = Some(Booking {
        cores: 2,
        from: "`cores cargo test 2`".to_string(),
    });
    let tools_then = |host_cores: u32| {
        let (jobs, _) = jobs(
            &record,
            Rule::LIVE,
            &HashMap::from([(crate::host::LOCAL.to_string(), host_cores)]),
        )
        .unwrap();
        jobs[0].tools_then
    };
    assert_eq!([tools_then(14), tools_then(6)], [8, 6]);
}

/// The hosts a run of <subcommand> in the checkout at <top> of bae may run
/// on, of this Mac and m1.
fn hosts_of(subcommand: &str, top: &str) -> Vec<String> {
    let checkout = Checkout {
        top: PathBuf::from(top),
        main: PathBuf::from("/d/bae"),
        git_dir: PathBuf::from("/d/bae/.git"),
    };
    let hosts = [crate::host::LOCAL.to_string(), "m1".to_string()];
    cargo_hosts(subcommand, &checkout, &hosts).unwrap()
}

const SIDE: &str = "/d/bae-worktrees/side-1";

#[test]
fn a_cargo_test_goes_to_any_host_another_first() {
    assert_eq!(hosts_of("test", SIDE), ["m1", crate::host::LOCAL]);
}

#[test]
fn a_nextest_run_goes_to_any_host() {
    assert_eq!(hosts_of("nextest run", SIDE), ["m1", crate::host::LOCAL]);
}

#[test]
fn a_mutants_run_goes_to_any_host() {
    assert_eq!(hosts_of("mutants", SIDE), ["m1", crate::host::LOCAL]);
}

#[test]
fn a_cargo_run_stays_on_this_mac() {
    assert_eq!(hosts_of("run", SIDE), [crate::host::LOCAL]);
}

#[test]
fn a_run_in_the_main_checkout_stays_on_this_mac() {
    assert_eq!(hosts_of("test", "/d/bae"), [crate::host::LOCAL]);
}

/// A step of the build <run> that asks at <asked_ms>, on `m1` in the record.
fn step_of(run: i64, asked_ms: i64) -> Recorded {
    let mut step = recorded("unused", asked_ms, asked_ms + 10_000);
    step.agent = Agent::Build {
        store: 0,
        run,
        checkout: "bae builds-ios-1".to_string(),
    };
    step.kind = Job::Xcodebuild;
    step.hosts = vec!["m1".to_string()];
    step.host = "m1".to_string();
    step
}

#[test]
fn under_memfit_the_first_step_of_a_build_may_go_to_any_host_and_the_others_follow() {
    let record = Record {
        jobs: vec![step_of(1, 0), step_of(1, 20_000), step_of(2, 5_000)],
        ..Record::default()
    };
    let cores = HashMap::from([(crate::host::LOCAL.to_string(), 14), ("m1".to_string(), 10)]);
    let rule = Rule {
        placement: crate::reservations::Placement::MostMemoryLeft,
        ..Rule::LIVE
    };
    let (jobs, _) = jobs(&record, rule, &cores).unwrap();
    assert_eq!(jobs[0].hosts, ["m1", crate::host::LOCAL]);
    assert!(matches!(&jobs[0].build, sim::BuildPart::First(steps) if steps.len() == 2));
    assert!(matches!(jobs[1].build, sim::BuildPart::Follows(0)));
    assert!(matches!(&jobs[2].build, sim::BuildPart::First(steps) if steps.len() == 1));
    // Under today's rule, each step stays on its recorded host.
    let (jobs, _) = super::jobs(&record, Rule::LIVE, &cores).unwrap();
    assert_eq!(jobs[0].hosts, ["m1"]);
    assert!(matches!(jobs[1].build, sim::BuildPart::Alone));
}

#[test]
fn under_apps_local_every_app_step_runs_on_this_mac_and_a_cargo_run_keeps_its_hosts() {
    let mut cargo = recorded("side-1", 0, 10_000);
    cargo.hosts = vec!["m1".to_string(), crate::host::LOCAL.to_string()];
    let record = Record {
        jobs: vec![step_of(1, 0), cargo],
        ..Record::default()
    };
    let cores = HashMap::from([(crate::host::LOCAL.to_string(), 14), ("m1".to_string(), 10)]);
    let rule = Rule {
        apps_on_this_mac: true,
        ..Rule::LIVE
    };
    let (jobs, _) = jobs(&record, rule, &cores).unwrap();
    assert_eq!(jobs[0].hosts, [crate::host::LOCAL]);
    assert_eq!(jobs[1].hosts, ["m1", crate::host::LOCAL]);
}
