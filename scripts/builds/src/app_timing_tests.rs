use super::*;
use crate::testing::Scratch;

/// A store file with the whole schema, in a scratch folder.
fn store(scratch: &Scratch) -> std::path::PathBuf {
    let path = scratch.dir.join(crate::db::DATABASE);
    crate::db::open(&path, crate::db::Make::Allowed).unwrap();
    path
}

fn step(name: &str, kind: StepKind, at: i64, wall_ms: u64, result: StepResult) -> StepRecord {
    StepRecord {
        at_merge_base: None,
        name: name.to_string(),
        kind,
        started_at: at,
        wall_ms,
        result,
        shots: None,
        usage: None,
        swift: Vec::new(),
    }
}

fn run(at: i64, lane: Lane, wait_ms: u64, outcome: RunEnd, steps: Vec<StepRecord>) -> RunRecord {
    RunRecord {
        purpose: crate::app_build_purpose::Purpose::Check,
        started_at: at,
        repo: "bae".to_string(),
        lane,
        checkout: "side-1".to_string(),
        built_ref: "branch".to_string(),
        requested_commit: Some("f".repeat(40)),
        built_commit: None,
        who: Some("agent".to_string()),
        wait_ms,
        outcome,
        load: None,
        steps,
    }
}

fn record_checkout(run: &mut RunRecord, commit: String) {
    run.requested_commit = Some(commit.clone());
    run.built_commit = Some(commit.into());
}

const NOW: i64 = 1_000_000;

#[test]
fn cached_comparisons_do_not_change_when_a_build_without_steps_ended() {
    let scratch = Scratch::new("timing-reused-comparison");
    let path = store(&scratch);
    let mut built = run(NOW, Lane::MAC, 3_000, RunEnd::Failed, Vec::new());
    built.built_commit = Some(BuiltCommit {
        sha: "0123456789abcdef0123456789abcdef01234567".into(),
        reused_shots: vec![shots::Prefix::parse("mac.a.").unwrap()],
    });
    record(&path, &built).unwrap();
    assert_eq!(crate::app_timing::read_named_run(&path).unwrap(), built);
}

#[test]
fn a_run_keeps_the_load_of_its_checkouts_host() {
    let scratch = Scratch::new("timing-load");
    let path = store(&scratch);
    let mut loaded = run(NOW, Lane::MAC, 0, RunEnd::Passed, Vec::new());
    loaded.load = Some(crate::host::Load {
        cores: 10,
        one_minute: 25.5,
    });
    record(&path, &loaded).unwrap();
    record(&path, &run(NOW, Lane::MAC, 0, RunEnd::Passed, Vec::new())).unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let loads: Vec<(Option<i64>, Option<f64>)> = conn
        .prepare("SELECT cores, load FROM app_build_runs ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(loads, vec![(Some(10), Some(25.5)), (None, None)]);
}

#[test]
fn a_run_keeps_the_commit_it_built_and_a_run_with_none_has_no_row() {
    let scratch = Scratch::new("timing-commit");
    let path = store(&scratch);
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let mut built = run(NOW, Lane::MAC, 0, RunEnd::Passed, Vec::new());
    record_checkout(&mut built, commit.to_string());
    record(&path, &built).unwrap();
    record(&path, &run(NOW, Lane::MAC, 0, RunEnd::Passed, Vec::new())).unwrap();
    let conn = crate::db::open_reader(&path).unwrap().unwrap();
    let commits: Vec<(i64, Option<String>)> = conn
        .prepare("SELECT r.id, c.built_commit FROM app_build_runs r LEFT JOIN app_build_run_commit c ON c.run_id = r.id ORDER BY r.id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(commits, vec![(1, Some(commit.to_string())), (2, None)]);
}

/// The passing runs of a repo's lane that recorded their commit come back
/// newest first, each with the steps that passed in it; failed and stopped
/// runs, runs of the other lane and runs with no commit do not.
/// A passing build of the branch is found by the ref the caller named or by
/// the commit it built, among any number of newer passing runs of other
/// branches.
/// Whether a commit has a passing build that ran a shots prefix does not
/// depend on how many runs came after it.
/// The base-run lookup of a repo two projects hold reads the runs of both
/// stores, newest first.
/// A run reads back as it was recorded: its load, the commit it built, and
/// each step with its result, its work and what a failed or timed-out step
/// said.
#[test]
fn a_recorded_run_reads_back_whole() {
    let scratch = Scratch::new("timing-read-back");
    let path = store(&scratch);
    let said = |excerpt: &str, shots: &[&str]| {
        crate::step_failure::StepFailure::new(
            Some(excerpt.to_string()),
            shots.iter().map(|shot| shot.to_string()),
        )
    };
    let mut built = run(
        NOW,
        Lane::ANDROID,
        3_000,
        RunEnd::Failed,
        vec![
            StepRecord {
                ..step("android", StepKind::Step, NOW, 9_000, StepResult::Passed)
            },
            step(
                "shots android.a.",
                StepKind::Shots,
                NOW + 9,
                4_000,
                StepResult::Failed(said("2 pairs failed", &["android.a.one"])),
            ),
            step(
                "test Foo",
                StepKind::Test,
                NOW + 13,
                600_000,
                StepResult::TimedOut(said("hung", &[])),
            ),
            step("android", StepKind::Step, NOW + 20, 10, StepResult::Stopped),
            step("android", StepKind::Step, NOW + 30, 10, StepResult::Stopped),
        ],
    );
    record_checkout(
        &mut built,
        "0123456789abcdef0123456789abcdef01234567".into(),
    );
    built.load = Some(crate::host::Load {
        cores: 8,
        one_minute: 2.5,
    });
    let bare = run(NOW + 60, Lane::MAC, 0, RunEnd::Stopped, Vec::new());
    record(&path, &built).unwrap();
    assert_eq!(crate::app_timing::read_named_run(&path).unwrap(), built);
    let other = scratch.dir.join("other.sqlite");
    drop(crate::db::open(&other, crate::db::Make::Allowed).unwrap());
    record(&other, &bare).unwrap();
    assert_eq!(crate::app_timing::read_named_run(&other).unwrap(), bare);
}

/// A failed step whose failure row the store lacks is a damaged store: reading
/// the run fails and names the step, and records no empty failure.
#[test]
fn a_failed_step_with_no_failure_row_fails_the_read() {
    let scratch = Scratch::new("timing-read-damaged");
    let path = store(&scratch);
    let failed = step(
        "android",
        StepKind::Step,
        NOW,
        9_000,
        StepResult::Failed(crate::step_failure::StepFailure::new(
            Some("boom".to_string()),
            Vec::<String>::new(),
        )),
    );
    record(
        &path,
        &run(NOW, Lane::ANDROID, 0, RunEnd::Failed, vec![failed]),
    )
    .unwrap();
    crate::app_build_step_failure::remove_every_failure(&path).unwrap();
    let said = crate::app_timing::read_named_run(&path).unwrap_err().text();
    assert!(said.contains("step android"), "{said}");
    assert!(said.contains("no failure row"), "{said}");
}

/// The shots prefixes a branch's app builds ran come back once each, whatever
/// the run's outcome and whether the step passed or failed. Runs match by
/// requested ref or built commit. Stopped steps, other lanes and repos, and
/// runs before the branch's first commit do not count.
#[test]
fn a_step_keeps_whether_it_ran_at_the_merge_base_or_at_the_commit() {
    let scratch = Scratch::new("timing-at-merge-base");
    let path = store(&scratch);
    let at = |base| StepRecord {
        at_merge_base: Some(base),
        ..step("macos", StepKind::Step, NOW, 1, StepResult::Passed)
    };
    let recorded = run(NOW, Lane::MAC, 0, RunEnd::Passed, vec![at(true), at(false)]);
    record(&path, &recorded).unwrap();
    assert_eq!(crate::app_timing::read_named_run(&path).unwrap(), recorded);
}

/// The record keeps each file of each target under the step that compiled it,
/// reads them back as they went in, and a step that compiled none has none.
#[test]
fn a_run_keeps_the_swift_files_each_step_compiled() {
    let scratch = Scratch::new("timing-swift");
    let path = store(&scratch);
    let mut compiling = step(
        "macos-tests",
        StepKind::Step,
        NOW,
        5_000,
        StepResult::Passed,
    );
    compiling.swift = vec![
        crate::app_build_step_swift::TargetFiles {
            target: "BaeKit".into(),
            files: vec!["/w/BaeKit/A.swift".into(), "/w/BaeKit/B.swift".into()],
        },
        crate::app_build_step_swift::TargetFiles {
            target: "bae".into(),
            files: vec!["/w/bae/App.swift".into()],
        },
    ];
    let idle = step(
        "macos-shots",
        StepKind::Step,
        NOW + 5,
        1_000,
        StepResult::Passed,
    );
    let built = run(NOW, Lane::MAC, 0, RunEnd::Passed, vec![compiling, idle]);
    record(&path, &built).unwrap();
    assert_eq!(crate::app_timing::read_named_run(&path).unwrap(), built);
}
