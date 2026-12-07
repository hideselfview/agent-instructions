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
            tools: 4,
            from: "`cores cargo test 4`".to_string(),
        }),
        priority: Priority::Normal,
        things: Things::default(),
        hosts: vec![crate::host::LOCAL.to_string()],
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

#[test]
fn a_job_without_a_grant_had_the_tools_todays_rule_gives_on_its_host() {
    let mut record = measured_before();
    record.jobs[0].line = Some(Booking {
        cores: 2,
        tools: 2,
        from: "`cores cargo test 2`".to_string(),
    });
    let (jobs, _) = jobs(
        &record,
        Rule::LIVE,
        &HashMap::from([(crate::host::LOCAL.to_string(), 6)]),
    )
    .unwrap();
    let live = &jobs[0].booking;
    assert_eq!(jobs[0].tools_then, live.tools_with(6));
}

#[test]
fn a_cargo_run_goes_where_stays_here_lets_it() {
    let hosts = [crate::host::LOCAL.to_string(), "m1".to_string()];
    let checkout = |top: &str| Checkout {
        top: PathBuf::from(top),
        main: PathBuf::from("/d/bae"),
        git_dir: PathBuf::from("/d/bae/.git"),
    };
    let side = checkout("/d/bae-worktrees/side-1");
    let anywhere = ["m1", crate::host::LOCAL];
    for subcommand in ["test", "nextest run", "mutants"] {
        assert_eq!(
            cargo_hosts(subcommand, &side, &hosts),
            anywhere,
            "{subcommand}"
        );
    }
    for subcommand in ["run", "build", "nextest archive"] {
        assert_eq!(
            cargo_hosts(subcommand, &side, &hosts),
            [crate::host::LOCAL],
            "{subcommand}"
        );
    }
    assert_eq!(
        cargo_hosts("test", &checkout("/d/bae"), &hosts),
        [crate::host::LOCAL]
    );
}
