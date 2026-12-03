use super::*;
use crate::testing::parse_config;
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

/// Every class in the lane's default test line.
fn default_program(_: Lane, _: &str) -> Result<Option<String>> {
    Ok(None)
}

fn names(plan: &[(Lane, Vec<String>)]) -> Vec<(&str, Vec<&str>)> {
    plan.iter()
        .map(|(lane, steps)| (lane.word(), steps.iter().map(String::as_str).collect()))
        .collect()
}

#[test]
fn a_swift_only_branch_builds_only_the_unsigned_mac_step() {
    let plan = plan(
        &config(),
        &paths(&["bae-macos/bae/View.swift"]),
        &[],
        &default_program,
    )
    .unwrap();
    assert_eq!(names(&plan), vec![("mac", vec!["macos-tests"])]);
}

#[test]
fn a_kotlin_only_branch_builds_only_the_android_steps() {
    let plan = plan(
        &config(),
        &paths(&["bae-android/app/Screen.kt"]),
        &[],
        &default_program,
    )
    .unwrap();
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
            &[],
            &default_program
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn a_bridge_change_builds_both_lanes_with_each_step_once() {
    let plan = plan(
        &config(),
        &paths(&["bae-bridge/src/types.rs", "bae-macos/x.swift"]),
        &[],
        &default_program,
    )
    .unwrap();
    assert_eq!(
        names(&plan),
        vec![
            ("mac", vec!["macos-tests"]),
            ("android", vec!["android-bridge", "android"])
        ]
    );
}

#[test]
fn a_pick_in_a_lane_the_branch_does_not_touch_builds_what_the_lane_needs() {
    let picks = vec![Pick::Class(Lane::MAC, "FooTests".to_string())];
    let plan = plan(
        &config(),
        &paths(&["bae-library/src/lib.rs"]),
        &picks,
        &default_program,
    )
    .unwrap();
    assert_eq!(names(&plan), vec![("mac", vec!["macos-tests"])]);
}

#[test]
fn a_test_class_pick_builds_what_the_lane_needs_beside_the_steps_the_branch_picks() {
    let config = parse_config(&format!(
        "{CONFIG_TEXT}step mac macos-shots-tests ./ms\non design/ macos-shots-tests\n"
    ))
    .unwrap();
    let picks = vec![Pick::Class(Lane::MAC, "FooTests".to_string())];
    let plan = plan(&config, &paths(&["design/x.png"]), &picks, &default_program).unwrap();
    assert_eq!(
        names(&plan),
        vec![("mac", vec!["macos-tests", "macos-shots-tests"])]
    );
    let shots = vec![Pick::Shots(
        Lane::MAC,
        shots::Prefix::parse("mac.welcome.").unwrap(),
    )];
    let plan = super::plan(&config, &paths(&["design/x.png"]), &shots, &default_program).unwrap();
    assert_eq!(names(&plan), vec![("mac", vec!["macos-shots-tests"])]);
}

#[test]
fn a_shots_pick_builds_the_shots_needs_beside_the_steps_the_branch_picks() {
    let config = parse_config(&format!(
        "{CONFIG_TEXT}step mac macos-shots-tests ./ms\nneeds mac:shots macos-shots-tests\nsources mac:shots shots\ntest mac:shots ./t --bundle shots {{class}}\n"
    ))
    .unwrap();
    let shots = vec![Pick::Shots(
        Lane::MAC,
        shots::Prefix::parse("mac.welcome.").unwrap(),
    )];
    let changed = plan(
        &config,
        &paths(&["bae-macos/x.swift"]),
        &shots,
        &default_program,
    )
    .unwrap();
    assert_eq!(
        names(&changed),
        vec![("mac", vec!["macos-tests", "macos-shots-tests"])]
    );
    let untouched = plan(
        &config,
        &paths(&["bae-library/src/lib.rs"]),
        &shots,
        &default_program,
    )
    .unwrap();
    assert_eq!(names(&untouched), vec![("mac", vec!["macos-shots-tests"])]);
}

#[test]
fn a_shot_test_class_builds_its_own_test_lines_step_and_not_the_lanes() {
    let config = parse_config(&format!(
        "{CONFIG_TEXT}step mac macos-shots-tests ./ms\non design/ macos-shots-tests\nneeds mac:shots macos-shots-tests\nsources mac:shots shots\ntest mac:shots ./t --run-only --bundle shots {{class}}\n"
    ))
    .unwrap();
    let picks = vec![Pick::Class(Lane::MAC, "SceneTests".to_string())];
    let in_shots = |_: Lane, _: &str| Ok(Some("shots".to_string()));
    let plan = plan(&config, &paths(&["design/x.png"]), &picks, &in_shots).unwrap();
    assert_eq!(names(&plan), vec![("mac", vec!["macos-shots-tests"])]);
    let plan = super::plan(&config, &[], &picks, &in_shots).unwrap();
    assert_eq!(names(&plan), vec![("mac", vec!["macos-shots-tests"])]);
}

#[test]
fn a_pick_in_a_lane_with_no_needs_line_runs_with_no_build() {
    let config = parse_config("step mac a ./a\ntest mac ./t {class}\n").unwrap();
    let picks = vec![Pick::Class(Lane::MAC, "FooTests".to_string())];
    let plan = plan(&config, &[], &picks, &default_program).unwrap();
    assert_eq!(names(&plan), vec![("mac", vec![])]);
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

/// `builds app-build demo main <words>`.
fn derive_args(words: &[&str]) -> Result<crate::args::Args> {
    let line: Vec<String> = ["demo", "main"]
        .iter()
        .chain(words)
        .map(|word| word.to_string())
        .collect();
    crate::args::Args::of(
        crate::command::Command::AppBuild(crate::command::app_build::Build),
        &line,
    )
}

#[test]
fn the_flags_take_a_name_without_a_lane_and_fresh_anywhere() {
    let args = derive_args(&["--test", "FooTests", "--fresh", "--shots", "mac.a."]).unwrap();
    let picks = parse_picks(&args, &LANES, |kind, arg| match kind {
        PickKind::Shots => lane_of_prefix(arg, &LANES),
        PickKind::Class => Ok(Lane::ANDROID),
    })
    .unwrap();
    assert!(args.switch("fresh"));
    assert_eq!(
        picks,
        vec![
            Pick::Class(Lane::ANDROID, "FooTests".to_string()),
            Pick::Shots(Lane::MAC, shots::Prefix::parse("mac.a.").unwrap())
        ]
    );
    assert!(derive_args(&["--test"]).is_err());
}

fn picks_of(words: &[&str]) -> Result<Vec<Pick>> {
    parse_picks(&derive_args(words)?, &LANES, |_, arg| {
        lane_of_prefix(arg, &LANES)
    })
}

#[test]
fn an_invalid_shots_prefix_fails_when_the_command_reads_it() {
    let refused = picks_of(&["--shots", "mac.Upper"]).unwrap_err().text();
    assert!(refused.contains("mac.Upper"), "{refused}");
}

#[test]
fn a_shots_prefix_that_selects_every_shot_of_its_lane_is_refused_naming_the_rule() {
    for prefix in ["mac.", "android.", "mac", "android"] {
        let refused = picks_of(&["--shots", prefix]).unwrap_err().text();
        assert!(refused.contains(prefix), "{refused}");
        assert!(
            refused.contains(app_build::ONLY_WHAT_A_CHANGE_TOUCHES),
            "{refused}"
        );
    }
    assert_eq!(
        picks_of(&["--shots", "mac.import"]).unwrap(),
        vec![Pick::Shots(
            Lane::MAC,
            shots::Prefix::parse("mac.import").unwrap()
        )]
    );
}

#[test]
fn all_shots_names_its_lane_and_picks_every_shot_of_it_where_the_refusal_says_so() {
    assert_eq!(
        picks_of(&["--all-shots", "mac", "--shots", "android.welcome."]).unwrap(),
        vec![
            app_build::all_shots(Lane::MAC),
            Pick::Shots(
                Lane::ANDROID,
                shots::Prefix::parse("android.welcome.").unwrap()
            )
        ]
    );
    assert!(picks_of(&["--all-shots"]).is_err());
    assert!(picks_of(&["--all-shots", "tv"]).is_err());
    let refused = picks_of(&["--shots", "mac."]).unwrap_err().text();
    assert!(refused.contains("--all-shots mac"), "{refused}");
}

#[test]
fn a_test_that_names_no_type_is_refused_naming_the_same_rule() {
    let refused = picks_of(&["--test", "Foo*"]).unwrap_err().text();
    assert!(
        refused.contains(app_build::ONLY_WHAT_A_CHANGE_TOUCHES),
        "{refused}"
    );
}

#[test]
fn the_changed_paths_are_those_after_the_merge_base_with_origin_main_and_a_class_is_found_in_its_lane()
 {
    let scratch = Scratch::new("check-diff");
    let top = scratch.dir.join("repo");
    repo(&top, "target 1G\n");
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    git(&top, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&top, &["push", "-q", "origin", "main"]);
    git(&top, &["fetch", "-q", "origin"]);
    git(&top, &["checkout", "-q", "-b", "work"]);
    std::fs::create_dir_all(top.join("bae-macos")).unwrap();
    std::fs::write(
        top.join("bae-macos/FooTests.swift"),
        "final class FooTests {}\n",
    )
    .unwrap();
    git(&top, &["add", "bae-macos"]);
    git(&top, &["commit", "-q", "-m", "Add a test"]);
    assert_eq!(
        changed_paths(&top, "work").unwrap(),
        paths(&["bae-macos/FooTests.swift"])
    );
    let config = config();
    assert_eq!(
        lanes_declaring(&top, &config, "work", "FooTests").unwrap(),
        vec![Lane::MAC]
    );
    assert!(
        lanes_declaring(&top, &config, "work", "Nothing")
            .unwrap()
            .is_empty()
    );
}

/// A changed path that a `needs-tests` line matches picks each class the line
/// names, in the lane whose sources declare it; a class no lane's sources
/// declare, or two declare, fails and names the line's pattern.
#[test]
fn a_changed_path_picks_the_classes_its_needs_tests_line_names() {
    let scratch = Scratch::new("path-picks");
    let top = scratch.dir.join("repo");
    repo(&top, "target 1G\n");
    std::fs::create_dir_all(top.join("bae-macos")).unwrap();
    std::fs::write(
        top.join("bae-macos/FooTests.swift"),
        "final class FooTests {}\n",
    )
    .unwrap();
    std::fs::write(top.join("bae-macos/BarTests.swift"), "struct BarTests {}\n").unwrap();
    git(&top, &["add", "bae-macos"]);
    git(&top, &["commit", "-q", "-m", "Add tests"]);
    let config = parse_config(&format!(
        "{CONFIG_TEXT}needs-tests bae-macos/Grid/ FooTests BarTests\nneeds-tests bae-macos/ BarTests\nneeds-tests lost/ Nothing\n"
    ))
    .unwrap();
    let changed = paths(&["bae-macos/Grid/Row.swift"]);
    assert_eq!(
        path_picks(&top, &config, "HEAD", &changed).unwrap(),
        vec![
            Pick::Class(Lane::MAC, "FooTests".to_string()),
            Pick::Class(Lane::MAC, "BarTests".to_string()),
        ]
    );
    assert!(
        path_picks(&top, &config, "HEAD", &paths(&["docs/a.md"]))
            .unwrap()
            .is_empty()
    );
    let lost = path_picks(&top, &config, "HEAD", &paths(&["lost/a"]))
        .unwrap_err()
        .text();
    assert!(lost.contains("Nothing") && lost.contains("lost/"), "{lost}");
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

#[test]
fn a_branch_without_rule_lines_takes_origin_mains() {
    let scratch = Scratch::new("check-adopt");
    let top = scratch.dir.join("repo");
    repo(&top, "target 1G\n");
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    git(&top, &["remote", "add", "origin", origin.to_str().unwrap()]);
    std::fs::write(top.join(CONFIG), crate::testing::listed(CONFIG_TEXT)).unwrap();
    git(&top, &["add", CONFIG]);
    git(&top, &["commit", "-q", "-m", "Rules"]);
    git(&top, &["push", "-q", "origin", "main"]);
    git(&top, &["fetch", "-q", "origin"]);
    let mut old = parse_config("step mac macos-tests ./mt\n").unwrap();
    adopt_main_rules(&top, &mut old).unwrap();
    assert_eq!(old.rules.len(), 4);
    assert_eq!(old.sources.len(), 3);
    let mut own = parse_config("step mac macos-tests ./mt\non x/ macos-tests\n").unwrap();
    adopt_main_rules(&top, &mut own).unwrap();
    assert_eq!(own.rules.len(), 1, "a branch with its own rules keeps them");
}

#[test]
fn the_program_that_runs_a_class_is_the_one_whose_sources_declare_it() {
    let scratch = Scratch::new("check-program");
    let top = scratch.dir.join("repo");
    repo(&top, "target 1G\n");
    std::fs::create_dir_all(top.join("bae-macos/baeShots")).unwrap();
    std::fs::write(top.join("bae-macos/AppTests.swift"), "struct AppTests {}\n").unwrap();
    std::fs::write(
        top.join("bae-macos/baeShots/ShotTests.swift"),
        "struct ShotTests {}\n",
    )
    .unwrap();
    git(&top, &["add", "."]);
    git(&top, &["commit", "-q", "-m", "Add types"]);
    let config = parse_config(
        "step mac macos-tests ./mt\nsources mac bae-macos\nsources mac:shots bae-macos/baeShots\ntest mac ./t {class}\ntest mac:shots ./s {class}\n",
    )
    .unwrap();
    let program = |class: &str| program_of(&top, &config, "HEAD", Lane::MAC, class).unwrap();
    assert_eq!(program("ShotTests").as_deref(), Some("shots"));
    assert_eq!(program("AppTests"), None);
    assert_eq!(program("Missing"), None);
    assert_eq!(
        lanes_declaring(&top, &config, "HEAD", "ShotTests").unwrap(),
        vec![Lane::MAC]
    );
}
