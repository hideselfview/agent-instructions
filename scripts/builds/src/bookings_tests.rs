use super::*;

/// The percentile of the rule the tests book under.
const PERCENTILE: usize = crate::reservations::Rule::BASE.booking_percentile;
use crate::app_build_step_usage::{DeviceUse, StepUsage};
use crate::app_timing::{RunRecord, StepKind, StepRecord, StepResult};
use crate::lane::Lane;
use crate::run_end::RunEnd;
use crate::step_meter::WarmMemory;
use crate::testing::Scratch;

const GB: u64 = 1 << 30;

/// Records a run of bae's ios lane that started at <started_at>, whose
/// steps did <steps> (work, usage), in project <project>'s store. Each step
/// has a name of its own, as the runs of a test or shots line do.
fn record(places: &Places, project: &str, started_at: i64, steps: Vec<(&str, StepUsage)>) {
    let path = places.lists.join(project).join(crate::db::DATABASE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(crate::db::open(&path, crate::db::Make::Allowed).unwrap());
    let run = RunRecord {
        purpose: crate::app_build_purpose::Purpose::Check,
        started_at,
        repo: "bae".to_string(),
        lane: Lane::IOS,
        checkout: "side-1".to_string(),
        built_ref: "branch".to_string(),
        requested_commit: None,
        built_commit: None,
        who: None,
        wait_ms: 0,
        outcome: RunEnd::Passed,
        load: None,
        steps: steps
            .into_iter()
            .enumerate()
            .map(|(at, (work, usage))| StepRecord {
                granted: None,
                work: work.to_string(),
                name: format!("{work} {started_at} {at}"),
                kind: StepKind::Shots,
                started_at,
                wall_ms: 1,
                at_merge_base: None,
                result: StepResult::Passed,
                shots: None,
                usage: Some(usage),
                swift: Vec::new(),
            })
            .collect(),
        base: None,
    };
    crate::app_timing::record(&path, &run).unwrap();
}

/// A step on <host> whose processes peaked at <peak> GB with its device,
/// which used <device> GB at most and <idle> GB before the step, and the
/// Gradle daemons at <gradle> GB.
fn used(host: &str, peak: u64, (idle, device): (u64, u64), gradle: u64) -> StepUsage {
    StepUsage {
        cpu: None,
        host: host.to_string(),
        cpu_ms: 1,
        peak_bytes: peak * GB,
        device: Some(DeviceUse {
            device: "builds-1".to_string(),
            memory: WarmMemory {
                idle_bytes: Some(idle * GB),
                peak_bytes: device * GB,
            },
        }),
        gradle: Some(WarmMemory {
            idle_bytes: None,
            peak_bytes: gradle * GB,
        }),
    }
}

/// With no record, a step books its kind's size measured by hand, and each
/// warm thing its own.
#[test]
fn a_step_and_a_host_with_no_record_book_the_sizes_measured_by_hand() {
    let scratch = Scratch::new("bookings-none");
    let places = scratch.places();
    assert_eq!(
        step(&places, "bae", "shots ios", Job::Simulator).unwrap(),
        by_hand(Job::Simulator)
    );
    assert_eq!(
        warm(&stores(&places).unwrap(), "m1").unwrap(),
        Warm::default()
    );
}

/// A step books the most its own processes used in the recorded runs of its
/// work, in any project's store: its peak less its device's and the
/// daemons'. Each
/// warm thing of a host books the most it used in the steps on that host.
#[test]
fn bookings_are_the_most_each_used_in_the_records() {
    let scratch = Scratch::new("bookings-records");
    let places = scratch.places();
    record(
        &places,
        "one",
        1_000_000,
        vec![("shots ios", used("m1", 13, (4, 5), 1))],
    );
    record(
        &places,
        "two",
        1_000_100,
        vec![
            ("shots ios", used("m1", 9, (3, 6), 2)),
            ("test", used("m2", 20, (1, 8), 1)),
        ],
    );
    assert_eq!(
        step(&places, "bae", "shots ios", Job::Simulator).unwrap(),
        7 * GB
    );
    assert_eq!(
        warm(&stores(&places).unwrap(), "m1").unwrap(),
        Warm {
            device_running: 6 * GB,
            gradle: 2 * GB,
        }
    );
    assert_eq!(
        step(&places, "bae", "shots ios check", Job::Simulator).unwrap(),
        by_hand(Job::Simulator),
        "a step of other work has no record"
    );
    assert_eq!(
        step(&places, "coven", "shots ios", Job::Simulator).unwrap(),
        by_hand(Job::Simulator),
        "another repo's step has no record"
    );
}

/// A step books the cores that 4 of 5 of its work's latest measured runs
/// kept busy at most, rounded up, and takes idle cores up to the most any
/// run kept busy; a work with no measured run has no figures.
#[test]
fn a_steps_busy_cores_are_the_high_percentile_and_the_most_of_its_works_runs() {
    let scratch = Scratch::new("bookings-busy");
    let places = scratch.places();
    assert_eq!(
        busy(&places, "bae", "step ios-tests", PERCENTILE).unwrap(),
        None
    );
    // Each recorded step ran 1 ms: its CPU time in ms is the cores it kept
    // busy.
    let busy_with = |cpu_ms| StepUsage {
        cpu_ms,
        ..used("m1", 1, (1, 1), 1)
    };
    record(
        &places,
        "one",
        1_000_000,
        vec![("step ios-tests", busy_with(9))],
    );
    for at in 1..=19 {
        record(
            &places,
            "two",
            1_000_000 + at,
            vec![("step ios-tests", busy_with(at as u64 % 4 + 2))],
        );
    }
    assert_eq!(
        busy(&places, "bae", "step ios-tests", PERCENTILE).unwrap(),
        Some(Busy {
            work: "step ios-tests".to_string(),
            high: 5,
            most: 9,
            runs: 20,
        })
    );
}

/// A cargo run books what its kind's latest measured runs of its repo kept
/// busy, each over the time cargo ran, in any project's store: the 80th
/// percentile of the last 20, and no figures for another kind, another repo
/// or a run with no time.
#[test]
fn a_cargo_runs_busy_cores_come_from_the_measured_runs_of_its_kind_and_repo() {
    use crate::cargo_run::{CargoRun, record_run};
    use crate::cargo_run_usage::{RunUsage, Used};
    let scratch = Scratch::new("bookings-cargo-busy");
    let places = scratch.places();
    assert_eq!(
        cargo_busy(&places, "bae", "cargo test", PERCENTILE).unwrap(),
        None
    );
    let write = |project: &str, at: i64, repo: &str, kind: &str, cpu_ms: u64, wall_ms: u64| {
        let path = places.lists.join(project).join(crate::db::DATABASE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let run = CargoRun {
            granted: None,
            worktree: "/d/bae".into(),
            started_at: at,
            subcommand: Some("test".into()),
            host: "m1".into(),
            load: crate::host::Load {
                cores: 10,
                one_minute: 1.0,
            },
            lock_wait: None,
            took: std::time::Duration::from_millis(wall_ms),
            hook_check: None,
            usage: Some(RunUsage {
                repo: repo.into(),
                kind: kind.into(),
                used: Used {
                    cpu_ms,
                    wall_ms,
                    cpu: None,
                    peak_bytes: 0,
                },
            }),
        };
        record_run(
            &path,
            &run,
            &[],
            &crate::cargo_run_outcome::Outcome::passed(),
            (None, None),
        )
        .unwrap();
    };
    // 3.5 cores rounds up to 4; 19 runs of 2 to 5 cores follow.
    write("one", 1_000_000, "bae", "cargo test", 7_000, 2_000);
    for at in 1..=19 {
        write(
            "two",
            1_000_000 + at,
            "bae",
            "cargo test",
            (at as u64 % 4 + 2) * 1_000,
            1_000,
        );
    }
    write("two", 1_000_100, "bae", "cargo clippy", 9_000, 1_000);
    write("two", 1_000_101, "coven", "cargo test", 9_000, 1_000);
    write("two", 1_000_102, "bae", "cargo test", 9_000, 0);
    assert_eq!(
        cargo_busy(&places, "bae", "cargo test", PERCENTILE).unwrap(),
        Some(Busy {
            work: "cargo test".to_string(),
            high: 5,
            most: 5,
            runs: 20,
        })
    );
    assert_eq!(
        cargo_busy(&places, "bae", "cargo clippy", PERCENTILE)
            .unwrap()
            .map(|busy| busy.high),
        Some(9)
    );
}
