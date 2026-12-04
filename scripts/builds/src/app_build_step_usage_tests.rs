use super::*;
use crate::app_timing::{DATABASE, RunRecord, StepKind, StepResult};
use crate::lane::Lane;
use crate::run_end::RunEnd;
use crate::step_meter::WarmMeasured;
use crate::testing::Scratch;

const GB: u64 = 1 << 30;

fn devices() -> Vec<(String, String)> {
    vec![
        ("builds-2".to_string(), "BBB".to_string()),
        ("builds-1".to_string(), "AAA".to_string()),
    ]
}

fn warm(thing: Watched, idle_bytes: Option<u64>, peak_bytes: u64) -> WarmMeasured {
    WarmMeasured {
        thing,
        idle_bytes,
        peak_bytes,
    }
}

/// The figures of a step that ran on m1 in two devices and used the Gradle
/// daemons, which did not run as it began.
fn on_m1() -> StepUsage {
    StepUsage::of(
        Measured {
            cpu_ms: 412_300,
            peak_bytes: 13 * GB,
            warm: vec![
                warm(Watched::Simulator("BBB".to_string()), Some(5 * GB), 6 * GB),
                warm(Watched::Simulator("AAA".to_string()), Some(4 * GB), 5 * GB),
                warm(Watched::Gradle, None, GB),
            ],
        },
        "m1",
        &devices(),
    )
    .unwrap()
}

/// Each measured device goes by the name of the lease whose id the hold
/// measured, in name order, and the Gradle daemons by themselves.
#[test]
fn a_step_names_each_device_it_measured_by_its_lease() {
    assert_eq!(
        on_m1(),
        StepUsage {
            host: "m1".to_string(),
            cpu_ms: 412_300,
            peak_bytes: 13 * GB,
            devices: vec![
                DeviceUse {
                    device: "builds-1".to_string(),
                    memory: WarmUse {
                        idle_bytes: Some(4 * GB),
                        peak_bytes: 5 * GB,
                    },
                },
                DeviceUse {
                    device: "builds-2".to_string(),
                    memory: WarmUse {
                        idle_bytes: Some(5 * GB),
                        peak_bytes: 6 * GB,
                    },
                },
            ],
            gradle: Some(WarmUse {
                idle_bytes: None,
                peak_bytes: GB,
            }),
        }
    );
}

/// A device the step did not lease has no name to record, so the figures
/// are refused with its id.
#[test]
fn a_device_the_step_did_not_lease_is_refused() {
    let said = StepUsage::of(
        Measured {
            cpu_ms: 1,
            peak_bytes: 1,
            warm: vec![warm(Watched::Simulator("CCC".to_string()), None, 1)],
        },
        "local",
        &devices(),
    )
    .unwrap_err();
    assert!(said.contains("CCC"), "{said}");
}

#[test]
fn the_words_give_the_steps_figures_and_each_warm_things() {
    assert_eq!(
        on_m1().words(),
        "412.3s of CPU and at most 13.0G of memory on m1; builds-1 4.0G before the step, at most 5.0G; builds-2 5.0G before the step, at most 6.0G; the Gradle daemons not running before the step, at most 1.0G"
    );
}

/// The reader keeps the figures of the hold's line and passes over every
/// other line; it has none for a step whose hold printed none.
#[test]
fn a_read_keeps_the_figures_the_hold_printed() {
    let read = UsageRead::default();
    assert_eq!(read.measured(), None);
    let measured = Measured {
        cpu_ms: 5,
        peak_bytes: GB,
        warm: Vec::new(),
    };
    let each = read.each_line();
    each("** BUILD SUCCEEDED **");
    each(&measured.line());
    assert_eq!(read.measured(), Some(Ok(measured)));
}

#[test]
fn a_run_read_back_holds_what_each_step_used() {
    let scratch = Scratch::new("step-usage-read");
    let path = scratch.dir.join("one").join(DATABASE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(crate::db::open(&path, crate::db::Make::Allowed).unwrap());
    let step = |name: &str, usage: Option<StepUsage>| StepRecord {
        name: name.to_string(),
        kind: StepKind::Step,
        started_at: 1_000_002,
        wall_ms: 1,
        at_merge_base: None,
        result: StepResult::Passed,
        shots: None,
        usage,
    };
    let local = StepUsage {
        host: "local".to_string(),
        cpu_ms: 3,
        peak_bytes: 2 * GB,
        devices: Vec::new(),
        gradle: None,
    };
    let run = RunRecord {
        started_at: 1_000_000,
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
        steps: vec![
            step("ios", Some(local)),
            step("unmeasured", None),
            step("shots ios.a.", Some(on_m1())),
        ],
        base: None,
    };
    crate::app_timing::record(&path, &run).unwrap();
    assert_eq!(crate::app_timing::read_named_run(&path).unwrap(), run);
}
