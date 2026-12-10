use super::*;
use crate::app_config::parse_config;
use crate::testing::{Scratch, git, repo};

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
fn a_shots_prefix_names_its_lane_and_a_class_must_be_in_exactly_one() {
    assert_eq!(
        lane_of_prefix("android.welcome.", &LANES).unwrap(),
        Lane::ANDROID
    );
    assert!(lane_of_prefix("welcome.", &LANES).is_err());
    assert_eq!(lane_of_class(&[Lane::MAC], "X").unwrap(), Lane::MAC);
    assert!(lane_of_class(&[], "X").is_err());
    assert!(lane_of_class(&[Lane::MAC, Lane::ANDROID], "X").is_err());
}

fn declared(file: &str, text: &str, class: &str) -> Vec<Lane> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let scratch = Scratch::new(&format!(
        "check-declare-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    let top = scratch.dir.join("repo");
    repo(&top, "target 1G\n");
    std::fs::create_dir_all(top.join("bae-macos")).unwrap();
    std::fs::create_dir_all(top.join("bae-android")).unwrap();
    std::fs::write(top.join(file), text).unwrap();
    git(&top, &["add", "."]);
    git(&top, &["commit", "-q", "-m", "Add a type"]);
    lanes_declaring(&top, &config(), "HEAD", class).unwrap()
}

#[test]
fn a_test_type_is_found_however_its_language_declares_it() {
    for text in [
        "final class FooTests: XCTestCase {}\n",
        "@Suite struct FooTests {\n",
        "struct FooTests {\n",
        "enum FooTests {}\n",
        "actor FooTests {}\n",
        "@MainActor\nfinal class FooTests {}\n",
    ] {
        assert_eq!(
            declared("bae-macos/FooTests.swift", text, "FooTests"),
            vec![Lane::MAC],
            "{text}"
        );
    }
    for text in [
        "class FooTest {\n",
        "internal class FooTest : Base() {\n",
        "object FooTest {\n",
        "data class FooTest(val a: Int)\n",
    ] {
        assert_eq!(
            declared("bae-android/FooTest.kt", text, "FooTest"),
            vec![Lane::ANDROID],
            "{text}"
        );
    }
}

#[test]
fn a_mention_or_a_longer_name_is_not_a_declaration() {
    for text in [
        "let x = FooTests()\n",
        "// class FooTestsHelper\n",
        "struct FooTestsExtra {}\n",
        "struct MyFooTests {}\n",
    ] {
        assert!(
            declared("bae-macos/Other.swift", text, "FooTests").is_empty(),
            "{text}"
        );
    }
}
