use super::*;
use crate::app_config::parse_config;

const CONFIG_TEXT: &str = "\
step mac macos ./m
step mac macos-tests ./mt
step android android-bridge ./ab
step android android ./a
on bae-macos/ macos-tests
on BaeKit/ macos-tests
on bae-android/ android-bridge android
on bae-bridge/ macos-tests android-bridge android
needs mac macos-tests
needs android android-bridge android
sources mac bae-macos BaeKit
sources android bae-android
test mac ./t {class}
";

fn config() -> Config {
    parse_config(CONFIG_TEXT).unwrap()
}

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|path| path.to_string()).collect()
}

fn names(plan: &[(Lane, Vec<String>)]) -> Vec<(&str, Vec<&str>)> {
    plan.iter()
        .map(|(lane, steps)| (lane.word(), steps.iter().map(String::as_str).collect()))
        .collect()
}

#[test]
fn a_swift_only_branch_builds_only_the_unsigned_mac_step() {
    let plan = plan(&config(), &paths(&["bae-macos/bae/View.swift"]));
    assert_eq!(names(&plan), vec![("mac", vec!["macos-tests"])]);
}

#[test]
fn a_kotlin_only_branch_builds_only_the_android_steps() {
    let plan = plan(&config(), &paths(&["bae-android/app/Screen.kt"]));
    assert_eq!(
        names(&plan),
        vec![("android", vec!["android-bridge", "android"])]
    );
}

#[test]
fn a_rust_only_branch_builds_nothing() {
    assert!(
        plan(
            &config(),
            &paths(&["bae-library/src/lib.rs", "spec/bae.md"]),
        )
        .is_empty()
    );
}

#[test]
fn a_bridge_change_builds_both_lanes_with_each_step_once() {
    let plan = plan(
        &config(),
        &paths(&["bae-bridge/src/types.rs", "bae-macos/x.swift"]),
    );
    assert_eq!(
        names(&plan),
        vec![
            ("mac", vec!["macos-tests"]),
            ("android", vec!["android-bridge", "android"])
        ]
    );
}

const LANES: [Lane; 2] = [Lane::MAC, Lane::ANDROID];

#[test]
fn a_shots_prefix_names_its_lane() {
    assert_eq!(
        lane_of_prefix("android.welcome.", &LANES).unwrap(),
        Lane::ANDROID
    );
    assert!(lane_of_prefix("welcome.", &LANES).is_err());
}
