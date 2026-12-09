use super::*;
use crate::app_timing::{RunRecord, StepKind, StepResult};
use crate::db::DATABASE;
use crate::lane::Lane;
use crate::run_end::RunEnd;
use crate::testing::Scratch;

const GB: u64 = 1 << 30;

fn memory(idle_bytes: Option<u64>, peak_bytes: u64) -> WarmMemory {
    WarmMemory {
        idle_bytes,
        peak_bytes,
    }
}

/// What the hold of a step measured that ran in a device and used the
/// Gradle daemons, which did not run as it began.
fn measured() -> Measured {
    Measured {
        cpu_ms: 412_300,
        cpu: vec![
            crate::step_meter::CpuSample {
                at_ms: 5_100,
                cpu_ms: 12_300,
            },
            crate::step_meter::CpuSample {
                at_ms: 9_000,
                cpu_ms: 400_000,
            },
        ],
        peak_bytes: 13 * GB,
        simulator: Some(memory(Some(4 * GB), 5 * GB)),
        gradle: Some(memory(None, GB)),
    }
}

fn on_m1() -> StepUsage {
    StepUsage::of(measured(), "m1", Some("builds-1".to_string())).unwrap()
}

/// The measured device goes by the name of the device the step leased.
#[test]
fn a_step_names_the_device_it_measured_by_its_lease() {
    assert_eq!(
        on_m1(),
        StepUsage {
            cpu: Some(measured().cpu),
            host: "m1".to_string(),
            cpu_ms: 412_300,
            peak_bytes: 13 * GB,
            device: Some(DeviceUse {
                device: "builds-1".to_string(),
                memory: memory(Some(4 * GB), 5 * GB),
            }),
            gradle: Some(memory(None, GB)),
        }
    );
}

/// A device the hold measured for a step that leased none is refused.
#[test]
fn a_measured_device_the_step_did_not_lease_is_refused() {
    assert!(StepUsage::of(measured(), "m1", None).is_err());
}

/// A device the step leased and its hold did not measure is refused, with
/// the device's name.
#[test]
fn a_leased_device_its_hold_did_not_measure_is_refused() {
    let said = StepUsage::of(
        Measured {
            simulator: None,
            ..measured()
        },
        "m1",
        Some("builds-2".to_string()),
    )
    .unwrap_err();
    assert!(said.contains("builds-2"), "{said}");
}

#[test]
fn the_words_give_the_steps_figures_and_each_warm_things() {
    assert_eq!(
        on_m1().words(),
        "412.3s of CPU and at most 13.0G of memory on m1; builds-1 4.0G before the step, at most 5.0G; the Gradle daemons not running before the step, at most 1.0G"
    );
}

/// The reader keeps the figures of the hold's line and passes over every
/// other line; it has none for a step whose hold printed none.
#[test]
fn a_read_keeps_the_figures_the_hold_printed() {
    let read = UsageRead::default();
    assert_eq!(read.measured(), None);
    let each = read.each_line();
    each("** BUILD SUCCEEDED **");
    each(&measured().line());
    assert_eq!(read.measured(), Some(Ok(measured())));
}

/// A run read back holds what each step used, the CPU time of each interval
/// of its run among it, and what each step was granted and waited for.
#[test]
fn a_run_read_back_holds_what_each_step_used() {
    let scratch = Scratch::new("step-usage-read");
    let path = scratch.dir.join("one").join(DATABASE);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    drop(crate::db::open(&path, crate::db::Make::Allowed).unwrap());
    let step = |name: &str, usage: Option<StepUsage>| StepRecord {
        granted: usage.as_ref().map(|_| crate::reservations::Granted {
            grant: crate::reservations::Grant {
                asked_ms: 1_000_000_500,
                granted_ms: 1_000_001_500,
                tools: 2,
            },
            waits: Some(vec![crate::reservations::Waited {
                host: "m1".into(),
                reason: crate::reservations::WaitReason::Windows,
                ms: 900,
            }]),
        }),
        work: format!("step {name}"),
        name: name.to_string(),
        kind: StepKind::Step,
        started_at: 1_000_002,
        wall_ms: 1,
        at_merge_base: None,
        result: StepResult::Passed,
        shots: None,
        usage,
        swift: Vec::new(),
    };
    let local = StepUsage {
        cpu: None,
        host: "local".to_string(),
        cpu_ms: 3,
        peak_bytes: 2 * GB,
        device: None,
        gradle: None,
    };
    let run = RunRecord {
        purpose: crate::app_build_purpose::Purpose::Check,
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
