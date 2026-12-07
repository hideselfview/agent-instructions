use super::*;
use crate::lists::fixtures::{NOON, make_store_named, stamp};
use crate::shots_cache::{Key, stage};
use crate::testing::Scratch;
use serde_json::json;

const SCENE: &str = "mac.library.albums";

/// Caches a run of `mac.library.` at <commit> that holds a warning of the
/// scene that failed it and one that its base has too.
fn cache_run(places: &Places, commit: &str) {
    let versions = crate::shots_program::versions(boards::app_build::Platform::Mac);
    let key = Key::new(
        "demo",
        commit,
        Lane::MAC,
        "26B131-17C529",
        "mac.library.",
        versions,
    );
    let staging = stage(places, &key).unwrap();
    std::fs::create_dir_all(staging.report()).unwrap();
    let findings = json!({"findings": [
        {"scene": SCENE, "level": "warning", "kind": "foreground-colour", "new": true,
         "sentence": "the heading lost its colour"},
        {"scene": SCENE, "level": "warning", "kind": "moved", "sentence": "the row moved"},
    ]});
    std::fs::write(
        staging.report().join(crate::shot_causes::FILE),
        findings.to_string(),
    )
    .unwrap();
    staging.finish(1, "1 pair(s) fail the run\n").unwrap();
}

#[test]
fn a_call_keeps_the_new_warnings_of_its_scene_and_kind_and_lists_them() {
    let scratch = Scratch::new("warning-call");
    let places = scratch.places();
    let commit = "a".repeat(40);
    cache_run(&places, &commit);
    let found = warned(
        &places,
        ("demo", &commit),
        Lane::MAC,
        SCENE,
        "foreground-colour",
    )
    .unwrap();
    assert_eq!(found.warnings.len(), 1);
    let store = make_store_named(&places, "demo", &["demo"]);
    let stamp = stamp(NOON);
    store
        .write(&stamp, "call", |db| {
            record(
                db,
                &found,
                Verdict::Real,
                "the heading is invisible",
                &stamp,
            )
        })
        .unwrap();
    let recorded = calls(&store.open_existing().unwrap()).unwrap();
    assert_eq!(recorded[0].warned, found);
    assert_eq!(recorded[0].verdict, Verdict::Real);
    let listed = text(recorded).unwrap();
    let comparison = crate::shots_compare_again::short(&found.comparison);
    let line = format!(
        "real foreground-colour demo aaaaaaaaaaaa mac.library.albums (comparison version {comparison}), by coordinator: the heading is invisible\n"
    );
    for part in [
        line.as_str(),
        "    the heading lost its colour\n",
        "foreground-colour: 1 real, 0 noise\n",
    ] {
        assert!(listed.contains(part), "{part:?} is not in {listed}");
    }
}

#[test]
fn a_warning_that_failed_no_run_takes_no_call_and_the_refusal_names_those_that_did() {
    let scratch = Scratch::new("warning-call-held");
    let places = scratch.places();
    let commit = "b".repeat(40);
    cache_run(&places, &commit);
    let refused = warned(&places, ("demo", &commit), Lane::MAC, SCENE, "moved")
        .unwrap_err()
        .text();
    assert!(
        refused.contains("of the kinds foreground-colour"),
        "{refused}"
    );
}

#[test]
fn a_list_with_no_call_says_so() {
    assert_eq!(
        text(Vec::new()).unwrap(),
        "no calls on shot warnings are recorded\n"
    );
}
