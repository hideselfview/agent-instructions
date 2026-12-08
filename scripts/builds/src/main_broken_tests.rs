use super::*;
use crate::app_build_bases::BaseBuild;
use crate::app_timing::{RunRecord, StepKind, StepRecord, StepResult};
use crate::lane::Lane;
use crate::run_end::RunEnd;
use crate::step_failure::StepFailure;
use crate::testing::{Scratch, git_out};

/// A repo in the scratch folder with three commits, `a`, `b` and `c`, whose
/// origin/main is `c`; returns each commit's id.
fn repo(scratch: &Scratch) -> [String; 3] {
    let dir = scratch.repo_path("bae");
    std::fs::create_dir_all(&dir).unwrap();
    git_out(&dir, &["init", "-q", "-b", "main"]);
    git_out(&dir, &["config", "user.name", "t"]);
    git_out(&dir, &["config", "user.email", "t@t"]);
    git_out(&dir, &["config", "commit.gpgsign", "false"]);
    let ids = ["a", "b", "c"].map(|name| {
        std::fs::write(dir.join(name), name).unwrap();
        git_out(&dir, &["add", name]);
        git_out(&dir, &["commit", "-q", "-m", &format!("Add {name}")]);
        git_out(&dir, &["rev-parse", "HEAD"])
    });
    git_out(&dir, &["update-ref", "refs/remotes/origin/main", &ids[2]]);
    ids
}

/// Records a run in the store of project demo that built <commit> as its
/// merge base, with a failed `build` step when <error> says why, started at
/// <at>.
fn record(scratch: &Scratch, at: i64, lane: Lane, commit: &str, error: Option<&str>) {
    let dir = scratch.dir.join("lists").join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(crate::db::DATABASE);
    crate::db::open(&path, crate::db::Make::Allowed).unwrap();
    let step = StepRecord {
        granted: None,
        work: "step build".into(),
        at_merge_base: Some(true),
        name: "build".into(),
        kind: StepKind::Step,
        started_at: at,
        wall_ms: 1,
        result: match error {
            Some(error) => StepResult::Failed(StepFailure::new(Some(error.into()), [])),
            None => StepResult::Passed,
        },
        shots: None,
        usage: None,
        swift: Vec::new(),
    };
    let run = RunRecord {
        purpose: crate::app_build_purpose::Purpose::Check,
        started_at: at,
        repo: "bae".into(),
        lane,
        checkout: "side-1".into(),
        built_ref: "branch".into(),
        requested_commit: Some("f".repeat(40)),
        built_commit: None,
        who: None,
        wait_ms: 0,
        outcome: RunEnd::Failed,
        load: None,
        steps: vec![step],
        base: Some(BaseBuild {
            commit: commit.into(),
            failed: error.map(|_| 0),
        }),
    };
    crate::app_timing::record(&path, &run).unwrap();
}

/// A merge base that failed to build is a finding that names the lane, the
/// commit and the error, until a build of a later main commit passes.
#[test]
fn health_names_the_lane_whose_merge_base_failed_until_a_later_one_builds() {
    let scratch = Scratch::new("main-broken-health");
    let [_, b, c] = repo(&scratch);
    let places = scratch.places();
    assert_eq!(findings(&places, 100).unwrap(), Vec::new());
    record(
        &scratch,
        10,
        Lane::MAC,
        &b,
        Some("error: PlaylistEntries.swift"),
    );
    let found = findings(&places, 100).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let text = &found[0].text;
    for part in [
        "origin/main is broken for mac in bae",
        "\"Add b\"",
        "PlaylistEntries.swift",
        "step build failed",
    ] {
        assert!(text.contains(part), "{part} is not in {text}");
    }
    record(&scratch, 20, Lane::MAC, &c, None);
    assert_eq!(findings(&places, 100).unwrap(), Vec::new());
}

/// A pass at an older main commit, or in another lane, leaves the failure
/// listed; a failed commit that origin/main lacks is not listed.
#[test]
fn an_older_pass_or_another_lane_does_not_clear_a_failed_merge_base() {
    let scratch = Scratch::new("main-broken-older");
    let [a, b, _] = repo(&scratch);
    let places = scratch.places();
    record(&scratch, 10, Lane::MAC, &b, Some("error: x"));
    record(&scratch, 20, Lane::MAC, &a, None);
    record(&scratch, 30, Lane::ANDROID, &b, None);
    assert_eq!(findings(&places, 100).unwrap().len(), 1);
    record(
        &scratch,
        40,
        Lane::ANDROID,
        &"9".repeat(40),
        Some("error: y"),
    );
    assert_eq!(findings(&places, 100).unwrap().len(), 1);
}

/// The words an agent reads name the lane, the commit and what the step said.
#[test]
fn the_words_for_a_build_that_meets_a_broken_main_name_the_lane_and_the_error() {
    let scratch = Scratch::new("main-broken-words");
    let [_, b, _] = repo(&scratch);
    let failure = Failure {
        step: "build".into(),
        excerpt: Some("error: one\nerror: two".into()),
    };
    let words = broken_words(
        &scratch.places(),
        &scratch.repo_path("bae"),
        "bae",
        "ios",
        &b,
        &failure,
    )
    .unwrap();
    assert!(
        words.starts_with("origin/main is broken for ios in bae: it did not build at "),
        "{words}"
    );
    assert!(words.contains("\"Add b\""), "{words}");
    assert!(words.contains("error: one | error: two"), "{words}");
}

/// A repo with a failed merge base and no main checkout on this Mac is listed
/// as a lane health cannot check, and one with only passing builds is not.
#[test]
fn health_says_when_it_cannot_check_a_failed_lane_for_lack_of_a_main_checkout() {
    let scratch = Scratch::new("main-broken-unchecked");
    let places = scratch.places();
    record(&scratch, 10, Lane::MAC, &"a".repeat(40), None);
    assert_eq!(findings(&places, 100).unwrap(), Vec::new());
    record(&scratch, 20, Lane::MAC, &"b".repeat(40), Some("error: x"));
    let found = findings(&places, 100).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].text.contains("has no main checkout"), "{found:?}");
}
