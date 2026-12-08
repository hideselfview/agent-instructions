use super::*;
use crate::app_timing::{RunRecord, StepKind, StepRecord, StepResult};
use crate::lane::Lane;
use crate::run_end::RunEnd;
use crate::step_failure::StepFailure;
use crate::testing::Scratch;

fn step(name: &str, result: StepResult) -> StepRecord {
    StepRecord {
        granted: None,
        work: format!("step {name}"),
        at_merge_base: Some(true),
        name: name.to_string(),
        kind: StepKind::Step,
        started_at: 40,
        wall_ms: 10,
        result,
        shots: None,
        usage: None,
        swift: Vec::new(),
    }
}

fn run(base: Option<BaseBuild>, steps: Vec<StepRecord>) -> RunRecord {
    RunRecord {
        purpose: crate::app_build_purpose::Purpose::Check,
        started_at: 30,
        repo: "bae".to_string(),
        lane: Lane::MAC,
        checkout: "side-1".to_string(),
        built_ref: "branch".to_string(),
        requested_commit: Some("f".repeat(40)),
        built_commit: None,
        who: None,
        wait_ms: 0,
        outcome: RunEnd::Failed,
        load: None,
        steps,
        base,
    }
}

/// A run keeps the merge base it built and the step that failed building it,
/// with what the step said; a run that built none has no row.
#[test]
fn a_run_keeps_its_merge_base_and_the_step_that_failed_building_it() {
    let scratch = Scratch::new("bases-record");
    let path = scratch.dir.join(crate::db::DATABASE);
    crate::db::open(&path, crate::db::Make::Allowed).unwrap();
    let base = BaseBuild {
        commit: "a".repeat(40),
        failed: Some(1),
    };
    let failed = run(
        Some(base.clone()),
        vec![
            step("setup", StepResult::Passed),
            step(
                "build",
                StepResult::Failed(StepFailure::new(Some("error: no such member".into()), [])),
            ),
        ],
    );
    crate::app_timing::record(&path, &failed).unwrap();
    crate::app_timing::record(&path, &run(None, Vec::new())).unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    assert_eq!(read(&conn, 1).unwrap(), Some(base));
    assert_eq!(read(&conn, 2).unwrap(), None);
    assert_eq!(
        built_in(&conn).unwrap(),
        vec![Built {
            repo: "bae".into(),
            lane: "mac".into(),
            commit: "a".repeat(40),
            at: 40,
            failure: Some(Failure {
                step: "build".into(),
                excerpt: Some("error: no such member".into()),
            }),
        }]
    );
}

/// A merge base that built has no failed step.
#[test]
fn a_merge_base_that_built_names_no_failed_step() {
    let scratch = Scratch::new("bases-built");
    let path = scratch.dir.join(crate::db::DATABASE);
    crate::db::open(&path, crate::db::Make::Allowed).unwrap();
    let base = BaseBuild {
        commit: "b".repeat(40),
        failed: None,
    };
    crate::app_timing::record(
        &path,
        &run(Some(base), vec![step("build", StepResult::Passed)]),
    )
    .unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let built = built_in(&conn).unwrap();
    assert_eq!((built.len(), built[0].failure.clone()), (1, None));
}
