use super::*;
use crate::testing::{Scratch, git, repo};

const CONFIG_TEXT: &str =
    "mac build mkdir out.app\nmac app out.app\nmac bundle demo.test\nandroid build ./a.sh --x\n";

/// A repo with a `.app-build`, and <name> for its app checkout.
fn checkout(scratch: &Scratch, name: &str) -> PathBuf {
    let top = scratch.dir.join(name);
    repo(&top, "target 1G\nout.app 1G\n");
    std::fs::write(top.join(CONFIG), CONFIG_TEXT).unwrap();
    git(&top, &["add", CONFIG]);
    git(&top, &["commit", "-q", "-m", "Test app"]);
    let origin = scratch.dir.join(format!("{name}.git"));
    git(
        &scratch.dir,
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    git(&top, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(&top, &["push", "-q", "origin", "main"]);
    top
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

#[test]
fn a_config_names_each_platforms_build() {
    assert_eq!(
        parse_config(CONFIG_TEXT).unwrap(),
        Config {
            lanes: vec![Lane::MAC, Lane::ANDROID],
            test_apps: vec![
                TestApp {
                    lane: Lane::MAC,
                    build: words("mkdir out.app"),
                    copied: Some(CopiedApp {
                        app: "out.app".to_string(),
                        bundle: "demo.test".to_string(),
                    }),
                },
                TestApp {
                    lane: Lane::ANDROID,
                    build: words("./a.sh --x"),
                    copied: None,
                },
            ],
            steps: Vec::new(),
            pickers: Vec::new(),
            shared_shot_display: Vec::new(),
            results: Vec::new(),
            built: Vec::new(),
            rules: Vec::new(),
            needs: Vec::new(),
            tests: Vec::new(),
            sources: Vec::new(),
            simulators: Vec::new(),
        }
    );
}

#[test]
fn a_platform_may_be_left_out_but_not_left_half_written() {
    let config = parse_config("android build ./a.sh\n").unwrap();
    assert_eq!(config.test_app_of(Lane::MAC), None);
    assert!(
        parse_config("mac build mkdir out.app\nmac app out.app\n").is_err(),
        "no bundle"
    );
    assert!(parse_config("mac nope x\n").is_err(), "a field mac lacks");
    assert!(
        parse_config("ios build x\n").is_err(),
        "a platform there is none of"
    );
}

#[test]
fn the_commit_named_is_checked_out_and_built_in_the_checkout() {
    let scratch = Scratch::new("app-config-build");
    let top = checkout(&scratch, "demo");
    let commit = run_git(&top, &["rev-parse", "HEAD"]).unwrap();
    switch_to(&top, commit.trim()).unwrap();
    let config = config_in(&top, commit.trim()).unwrap();
    assert_eq!(run_git(&top, &["rev-parse", "HEAD"]).unwrap(), commit);
    assert!(
        run_git(&top, &["symbolic-ref", "-q", "HEAD"]).is_err(),
        "the checkout is detached"
    );
    run_command_with(&top, &config.test_app_of(Lane::MAC).unwrap().build, &[]).unwrap();
    assert!(top.join("out.app").is_dir());
}

#[test]
fn step_lines_name_a_command_each_in_the_order_written() {
    let config = parse_config(&format!(
        "{CONFIG_TEXT}step mac first ./a.sh --x\nstep mac second b\n"
    ))
    .unwrap();
    let step = |name: &str, command: &str| Step {
        name: name.to_string(),
        lane: Lane::MAC,
        command: words(command),
        limit: None,
        scenes: None,
        place: Where::Anywhere,
        window: None,
        ci_only: false,
        simulator: None,
        tests: None,
        tool: crate::app_config::Tool::Script,
    };
    assert_eq!(
        config.steps,
        vec![step("first", "./a.sh --x"), step("second", "b")]
    );
    assert!(
        parse_config(&format!("{CONFIG_TEXT}step mac lonely\n")).is_err(),
        "a step without a command"
    );
    assert!(
        parse_config(&format!("{CONFIG_TEXT}step mac a x\nstep mac a y\n")).is_err(),
        "a name twice"
    );
}

#[test]
fn a_limit_line_gives_its_step_a_time_and_the_others_the_default() {
    let config = parse_config("step mac slow ./a\nstep mac quick ./b\nlimit slow 90m\n").unwrap();
    assert_eq!(config.steps[0].limit(), Duration::from_secs(90 * 60));
    assert_eq!(config.steps[1].limit(), DEFAULT_STEP_LIMIT);
    assert_eq!(
        parse_config("limit s 30s\nstep mac s ./a\n").unwrap().steps[0].limit(),
        Duration::from_secs(30)
    );
    assert_eq!(show_duration(Duration::from_secs(2 * 3600)), "2h");
    assert_eq!(show_duration(Duration::from_secs(90 * 60)), "90m");
    assert_eq!(show_duration(Duration::from_secs(45)), "45s");
}

#[test]
fn a_limit_must_name_a_step_once_and_a_time() {
    assert!(
        parse_config("step mac s ./a\nlimit t 5m\n").is_err(),
        "a step the file lacks"
    );
    assert!(
        parse_config("step mac s ./a\nlimit s 5m\nlimit s 6m\n").is_err(),
        "two limits"
    );
    for bad in [
        "limit s",
        "limit s 5",
        "limit s 0m",
        "limit s fast",
        "limit s 5d",
    ] {
        assert!(
            parse_config(&format!("step mac s ./a\n{bad}\n")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_step_names_its_lane_first() {
    let config = parse_config("step mac a ./a\nstep android b ./b --x\n").unwrap();
    assert_eq!(
        (config.steps[0].lane, config.steps[1].lane),
        (Lane::MAC, Lane::ANDROID)
    );
    assert_eq!(config.steps[1].command, words("./b --x"));
    assert!(
        parse_config("step macos ./a\n").is_err(),
        "a name where the lane goes"
    );
    assert!(
        parse_config("step tv a ./a\n").is_err(),
        "a lane there is none of"
    );
    assert!(parse_config("step android\n").is_err(), "no name");
}

#[test]
fn a_test_line_gives_a_lane_the_command_that_runs_its_classes() {
    let config =
        parse_config("test mac ./t.sh --run-only {class}\ntest android ./g.sh --tests *{class}\n")
            .unwrap();
    assert_eq!(
        config.pickers,
        vec![
            Picker {
                lane: Lane::MAC,
                kind: PickKind::Class,
                program: None,
                command: words("./t.sh --run-only {class}"),
                opens_windows: false,
                no_simulator: false,
                limits: None,
                tool: crate::app_config::Tool::Script,
            },
            Picker {
                lane: Lane::ANDROID,
                kind: PickKind::Class,
                program: None,
                command: words("./g.sh --tests *{class}"),
                opens_windows: false,
                no_simulator: false,
                limits: None,
                tool: crate::app_config::Tool::Script,
            },
        ]
    );
    assert_eq!(
        config
            .picker(Lane::ANDROID, PickKind::Class)
            .unwrap()
            .command[2],
        "*{class}"
    );
    assert!(
        parse_config("step mac s ./a\n")
            .unwrap()
            .picker(Lane::MAC, PickKind::Class)
            .is_none()
    );
}

#[test]
fn a_test_line_needs_a_lane_a_class_placeholder_and_to_be_the_only_one_of_its_lane() {
    assert!(
        parse_config("test mac ./t.sh --run-only\n").is_err(),
        "no {{class}}"
    );
    assert!(parse_config("test mac\n").is_err(), "no command");
    assert!(
        parse_config("test ios ./t {class}\n").is_err(),
        "a lane there is none of"
    );
    assert!(
        parse_config("test mac ./a {class}\ntest mac ./b {class}\n").is_err(),
        "two for a lane"
    );
}

#[test]
fn the_word_that_holds_the_class_appears_once_for_each_class() {
    let test = Picker {
        lane: Lane::MAC,
        kind: PickKind::Class,
        program: None,
        command: words("./g.sh --tests *{class} --continue"),
        opens_windows: false,
        no_simulator: false,
        limits: None,
        tool: crate::app_config::Tool::Script,
    };
    assert_eq!(
        test.command_for(&["FooTest"]),
        words("./g.sh --tests *FooTest --continue")
    );
    assert_eq!(
        test.command_for(&["FooTest", "BarTest"]),
        words("./g.sh --tests *FooTest *BarTest --continue")
    );
}

#[test]
fn a_shots_line_gives_a_lane_the_command_that_runs_a_selection_of_shots() {
    let config = parse_config(
        "test mac ./t {class}\nshots mac ./s run --select {select}\nshots android ./a --select={select}\n",
    )
    .unwrap();
    let mac = config.picker(Lane::MAC, PickKind::Shots).unwrap();
    assert_eq!(
        mac.command_for(&["mac.welcome."]),
        words("./s run --select mac.welcome.")
    );
    assert_eq!(
        config
            .picker(Lane::ANDROID, PickKind::Shots)
            .unwrap()
            .command_for(&["android.x."]),
        words("./a --select=android.x.")
    );
    assert_eq!(
        config.picker(Lane::MAC, PickKind::Class).unwrap().command,
        words("./t {class}"),
        "a lane's test and shots lines are kept apart"
    );
}

#[test]
fn a_shots_line_needs_a_lane_a_select_placeholder_and_to_be_the_only_one_of_its_lane() {
    assert!(
        parse_config("shots mac ./s --select\n").is_err(),
        "no {{select}}"
    );
    assert!(
        parse_config("shots mac ./s {class}\n").is_err(),
        "the test line's placeholder"
    );
    assert!(parse_config("shots mac\n").is_err(), "no command");
    assert!(
        parse_config("shots ios ./s {select}\n").is_err(),
        "a lane there is none of"
    );
    assert!(
        parse_config("shots mac ./a {select}\nshots mac ./b {select}\n").is_err(),
        "two for a lane"
    );
    assert!(
        parse_config("test mac ./a {class}\nshots mac ./b {select}\n").is_ok(),
        "one of each"
    );
}

#[test]
fn the_shots_programs_lines_are_skipped() {
    let config =
        parse_config("shots-capture mac ./capture.sh\nshots-preview .row .name .cell\n").unwrap();
    assert_eq!(config, parse_config("").unwrap());
}

#[test]
fn results_lines_name_the_folders_a_lane_copies_back() {
    let config = parse_config(
        "step android a ./a\nresults android shots bae-android/app/build/test-results\nresults mac shots\nresults android reports/\n",
    )
    .unwrap();
    assert_eq!(
        config.results_of(Lane::ANDROID),
        vec!["shots", "bae-android/app/build/test-results", "reports/"]
    );
    assert_eq!(config.results_of(Lane::MAC), vec!["shots"]);
    for refused in [
        "results android",
        "results tv shots",
        "results android /etc",
        "results android ../up",
    ] {
        assert!(parse_config(refused).is_err(), "{refused} is refused");
    }
}

#[test]
fn built_lines_name_the_folders_a_step_in_the_simulator_reads() {
    let config = parse_config(
        "built ios bae-ios/bae/.build/derivedData/Build/Products\nresults ios shots/ios\nbuilt ios more\n",
    )
    .unwrap();
    assert_eq!(
        config.built_of(Lane::IOS),
        vec!["bae-ios/bae/.build/derivedData/Build/Products", "more"]
    );
    assert_eq!(config.results_of(Lane::IOS), vec!["shots/ios"]);
    assert!(config.built_of(Lane::MAC).is_empty());
}

#[test]
fn a_built_line_names_a_folder() {
    assert!(parse_config("built ios").is_err());
}

#[test]
fn a_built_folder_is_inside_the_checkout() {
    assert!(parse_config("built ios a/../../b").is_err());
}

#[test]
fn a_here_line_names_steps_that_stay_on_this_mac() {
    let config =
        parse_config("step mac a ./a\nstep mac b ./b\nstep mac c ./c\nhere a\nhere b a\n").unwrap();
    let places: Vec<Where> = config.steps.iter().map(|step| step.place.clone()).collect();
    assert_eq!(places, vec![Where::Here, Where::Here, Where::Anywhere]);
    assert!(parse_config("here a").is_err(), "a step it does not name");
    assert!(parse_config("step mac a ./a\nhere").is_err());
}

#[test]
fn a_ci_only_line_names_steps_that_only_ci_runs() {
    let config = parse_config(
        "step mac a ./a\nstep mac b ./b\nstep android c ./c\nci-only a\nci-only c a\n",
    )
    .unwrap();
    let ci_only: Vec<bool> = config.steps.iter().map(|step| step.ci_only).collect();
    assert_eq!(ci_only, vec![true, false, true]);
    assert!(
        parse_config("ci-only a\n").is_err(),
        "a step it does not name"
    );
    assert!(
        parse_config("step mac a ./a\nci-only\n").is_err(),
        "no step"
    );
}

#[test]
fn an_on_or_needs_line_naming_a_ci_only_step_is_refused() {
    assert!(parse_config("step mac a ./a\nci-only a\non app/ a\n").is_err());
    assert!(parse_config("step mac a ./a\nci-only a\nneeds mac a\n").is_err());
}

#[test]
fn an_opens_windows_line_marks_its_test_lines_as_opening_windows() {
    let config = parse_config(
        "sources mac:ui app/ui\ntest mac ./t {class}\ntest mac:ui ./t --ui {class}\ntest android ./g {class}\nopens-windows mac:ui android\n",
    )
    .unwrap();
    let opens = |lane, program| {
        config
            .picker_in(lane, PickKind::Class, program)
            .unwrap()
            .opens_windows
    };
    assert!(opens(Lane::MAC, Some("ui")));
    assert!(opens(Lane::ANDROID, None));
    assert!(!opens(Lane::MAC, None));
    for refused in [
        "opens-windows",
        "test mac ./t {class}\nopens-windows mac:ui",
        "shots mac ./s {select}\nopens-windows mac",
        "test mac ./t {class}\nopens-windows ios",
    ] {
        assert!(
            parse_config(refused).is_err(),
            "parse_config accepts {refused}"
        );
    }
}

#[test]
fn a_shots_line_that_passes_windows_opens_windows() {
    let config = parse_config(
        "shots mac ./s run --windows --select {select}\nshots android ./s run --select {select}\n",
    )
    .unwrap();
    let opens = |lane| {
        config
            .picker_in(lane, PickKind::Shots, None)
            .unwrap()
            .opens_windows
    };
    assert!(opens(Lane::MAC));
    assert!(!opens(Lane::ANDROID));
}

#[test]
fn rule_lines_name_the_steps_a_changed_path_needs() {
    let config = parse_config(
        "step mac a ./a\nstep android b ./b\non app/ a\non *.kt a b\nneeds mac a\nsources mac app lib\n",
    )
    .unwrap();
    assert_eq!(config.rules.len(), 2);
    assert!(config.rules[0].matches("app/x/y.swift") && !config.rules[0].matches("other/app/x"));
    assert!(config.rules[1].matches("any/where/Foo.kt") && !config.rules[1].matches("Foo.kts"));
    assert_eq!(
        config.needs,
        vec![Needs {
            lane: Lane::MAC,
            program: None,
            steps: vec!["a".to_string()]
        }]
    );
    assert_eq!(
        config.sources,
        vec![
            Source {
                lane: Lane::MAC,
                program: None,
                folder: "app".to_string()
            },
            Source {
                lane: Lane::MAC,
                program: None,
                folder: "lib".to_string()
            }
        ]
    );
}

#[test]
fn each_test_line_builds_the_steps_of_its_own_needs_line_else_the_lanes() {
    let config = parse_config(
        "step mac tests ./t --build-only\nstep mac shots-tests ./t --build-only --bundle shots\n\
         needs mac tests\nneeds mac:shots shots-tests\n\
         test mac ./t --run-only {class}\ntest mac:shots ./t --run-only --bundle shots {class}\n\
         test mac:ui ./t --run-only --bundle ui {class}\n",
    )
    .unwrap();
    assert_eq!(config.needs_of(Lane::MAC), words("tests"));
    assert_eq!(config.test_line_needs(Lane::MAC, None), words("tests"));
    assert_eq!(
        config.test_line_needs(Lane::MAC, Some("shots")),
        words("shots-tests")
    );
    assert_eq!(
        config.test_line_needs(Lane::MAC, Some("ui")),
        words("tests"),
        "a test line with no needs line of its own builds the lane's"
    );
    let orphan = parse_config("step mac a ./a\nneeds mac:shots a\n")
        .unwrap_err()
        .text();
    assert!(orphan.contains("no `test mac:shots` line"), "{orphan}");
}

/// A `needs-tests <pattern> <Class>...` line names the test classes a changed
/// path matching the pattern needs, as an `on` line names steps.
#[test]
fn a_needs_tests_line_names_the_classes_a_changed_path_needs() {
    let config = parse_config(
        "needs-tests app/Grid/ MotionTests GridTests\nneeds-tests *.kt KotlinTests\nneeds-tests app/ GridTests\n",
    )
    .unwrap();
    assert_eq!(config.tests.len(), 3);
    assert_eq!(
        config.classes_needed(&words("app/Grid/Row.swift lib/x.rs")),
        words("MotionTests GridTests")
    );
    assert_eq!(
        config.classes_needed(&words("app/Grid/Row.swift a/b.kt")),
        words("MotionTests GridTests KotlinTests")
    );
    assert!(config.classes_needed(&words("docs/a.md")).is_empty());
    for bad in [
        "needs-tests app/\n",
        "needs-tests\n",
        "needs-tests app/ not-a-type\n",
        "needs-tests app/ A.b\n",
    ] {
        assert!(parse_config(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_rule_naming_a_step_the_config_lacks_or_the_other_lane_is_refused() {
    assert!(parse_config("step mac a ./a\non app/ nope\n").is_err());
    assert!(parse_config("step mac a ./a\nneeds mac nope\n").is_err());
    assert!(parse_config("step android b ./b\nneeds mac b\n").is_err());
    assert!(parse_config("on app/\n").is_err());
    assert!(parse_config("sources tv app\n").is_err());
    assert!(parse_config("sources mac ../app\n").is_err());
}

#[test]
fn a_line_starting_with_a_hash_is_a_comment() {
    let config = parse_config("# why\nstep mac a ./a\n  # indented too\n").unwrap();
    assert_eq!(config.steps.len(), 1);
}

#[test]
fn a_test_line_and_its_sources_can_name_a_program_of_the_lane() {
    let config = parse_config(
        "step mac a ./a\nsources mac app\nsources mac:shots app/shots\ntest mac ./t {class}\ntest mac:shots ./s {class}\n",
    )
    .unwrap();
    assert_eq!(
        config.picker(Lane::MAC, PickKind::Class).unwrap().command[0],
        "./t"
    );
    assert_eq!(
        config
            .picker_in(Lane::MAC, PickKind::Class, Some("shots"))
            .unwrap()
            .command[0],
        "./s"
    );
    assert_eq!(config.sources[1].program.as_deref(), Some("shots"));
    // A program's sources need its test line; only tests have programs.
    assert!(parse_config("step mac a ./a\nsources mac:shots x\ntest mac ./t {class}\n").is_err());
    assert!(parse_config("step mac a ./a\nshots mac:x ./t {select}\n").is_err());
    assert!(
        parse_config("step mac a ./a\ntest mac:shots ./s {class}\ntest mac:shots ./s2 {class}\n")
            .is_err()
    );
    assert!(parse_config("step mac a ./a\ntest mac: ./s {class}\n").is_err());
}

#[test]
fn the_lane_and_program_word_reads_back_as_its_lane_and_program() {
    for (lane, program) in [(Lane::MAC, None), (Lane::ANDROID, Some("ui".to_string()))] {
        let word = lane_and_program_word(lane, program.as_deref());
        assert_eq!(
            lane_and_program(&Apps::default(), &word),
            Some((lane, program)),
            "{word}"
        );
    }
    assert_eq!(lane_and_program_word(Lane::MAC, Some("shots")), "mac:shots");
}

#[test]
fn a_run_of_the_checker_is_counted_by_the_same_command_with_scenes_for_run() {
    let run = words("builds shots run --app mac --windows --select mac.welcome.");
    assert_eq!(
        counting(&run),
        Some(words(
            "builds shots scenes --app mac --windows --select mac.welcome."
        ))
    );
    assert_eq!(counting(&words("./other.sh --select mac.")), None);
}

#[test]
fn a_run_has_its_base_limit_and_the_time_of_one_scene_for_each_scene() {
    let scenes = Scenes {
        count: words("builds shots scenes --select mac."),
        each: Duration::from_secs(2),
    };
    assert_eq!(
        scenes.limit_for(Duration::from_secs(60), 10).unwrap(),
        Duration::from_secs(80)
    );
    assert!(
        scenes
            .limit_for(Duration::from_secs(60), usize::MAX)
            .is_err()
    );
}

#[test]
fn the_number_a_counting_command_prints_is_the_scene_count() {
    assert_eq!(parse_scene_count("467\n").unwrap(), 467);
    assert!(parse_scene_count("many").is_err());
}

#[test]
fn app_lines_are_accepted_and_a_wrong_one_is_refused() {
    let wrong = parse_config("app windows avalonia\n").unwrap_err().text();
    assert!(wrong.contains("names a platform other than"), "{wrong}");
    parse_config("app windows web\napp linux web\n").unwrap();
    let twice = parse_config("app a web\napp a web\n").unwrap_err().text();
    assert!(twice.contains("an earlier line named"), "{twice}");
}

#[test]
fn an_app_line_makes_a_lane_that_every_line_may_name() {
    let config = parse_config(
        "app dashboard web\n\
         app desktop mac\n\
         desktop build ./run.sh\n\
         desktop app out/desktop.app\n\
         desktop bundle fm.desktop\n\
         step dashboard build cargo build\n\
         shots dashboard builds shots run --app dashboard --select {select}\n\
         results dashboard shots/web\n\
         needs dashboard build\n\
         shared-shot-display desktop\n",
    )
    .unwrap();
    let names: Vec<&str> = config.lanes.iter().map(|lane| lane.word()).collect();
    assert_eq!(names, ["desktop", "dashboard"], "mac apps first, then web");
    let desktop = config.test_app_of(config.lanes[0]).unwrap();
    assert_eq!(desktop.copied.as_ref().unwrap().app, "out/desktop.app");
    assert_eq!(config.lanes[1].platform(), boards::app_build::Platform::Web);
    assert_eq!(config.steps[0].lane, config.lanes[1]);
    assert_eq!(config.shared_shot_display, vec![config.lanes[0]]);
    assert!(config.picker(config.lanes[1], PickKind::Shots).is_some());
}

#[test]
fn a_line_naming_an_app_no_line_names_is_refused() {
    let wrong = parse_config("step shop build cargo build\n")
        .unwrap_err()
        .text();
    assert!(wrong.contains("a step starts with its app"), "{wrong}");
    let web_build = parse_config("web build ./run.sh\n").unwrap_err().text();
    assert!(
        web_build.contains("an app on the web platform has no build-app"),
        "{web_build}"
    );
    let shared = parse_config("shared-shot-display android\n")
        .unwrap_err()
        .text();
    assert!(shared.contains("shared-shot-display <app>"), "{shared}");
}

const PHONE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";

#[test]
fn an_ios_app_names_its_simulator_device_type_and_needs_no_build_line() {
    let config = parse_config(&format!(
        "step ios ios-build ./bae-ios/test.sh --build-only\n\
         test ios ./bae-ios/test.sh --run-only {{class}}\n\
         simulator ios {PHONE}\n"
    ))
    .unwrap();
    assert_eq!(config.lanes, [Lane::IOS]);
    assert_eq!(config.simulator_of(Lane::IOS), Some(PHONE));
    assert_eq!(config.simulator_of(Lane::MAC), None);
    assert!(config.test_app_of(Lane::IOS).is_none());
    let build = parse_config("ios build ./run.sh\n").unwrap_err().text();
    assert!(
        build.contains("an app on the ios platform has no build-app"),
        "{build}"
    );
}

#[test]
fn a_simulator_line_that_is_wrong_is_refused() {
    for (text, says) in [
        (
            format!("simulator mac {PHONE}\n"),
            "mac runs on the mac platform, which uses no simulator",
        ),
        (
            format!("simulator ios {PHONE}\nsimulator ios {PHONE}\n"),
            "two simulator lines for ios",
        ),
        (
            "simulator ios iPhone-17\n".to_string(),
            "a simulator line names its app and one device type id",
        ),
        (
            "simulator ios\n".to_string(),
            "a simulator line names its app and one device type id",
        ),
        (
            format!("simulator tv {PHONE}\n"),
            "a simulator line starts with its app",
        ),
        (
            "test ios ./t.sh {class}\n".to_string(),
            "ios has a test line and no `simulator ios <device type id>` line",
        ),
        (
            "shots ios builds shots run --app ios --select {select}\n".to_string(),
            "ios has a shots line and no `simulator ios <device type id>` line",
        ),
    ] {
        let error = parse_config(&text).unwrap_err().text();
        assert!(error.contains(says), "{text}: {error}");
    }
}

#[test]
fn a_no_simulator_line_marks_its_test_lines_as_taking_no_device() {
    let config = parse_config(&format!(
        "test ios ./t.sh {{class}}\n\
         test ios:app ./t.sh --bundle app {{class}}\n\
         simulator ios {PHONE}\n\
         no-simulator ios:app\n"
    ))
    .unwrap();
    let unsimulated = |program| {
        config
            .picker_in(Lane::IOS, PickKind::Class, program)
            .unwrap()
            .no_simulator
    };
    assert!(unsimulated(Some("app")));
    assert!(!unsimulated(None));
}

#[test]
fn a_no_simulator_line_that_names_nothing_is_refused() {
    let error = parse_config("no-simulator\n").unwrap_err().text();
    assert!(
        error.contains("the no-simulator line names no test line"),
        "{error}"
    );
}

#[test]
fn a_no_simulator_line_naming_a_missing_test_line_is_refused() {
    let text = format!("test ios ./t.sh {{class}}\nsimulator ios {PHONE}\nno-simulator ios:app\n");
    let error = parse_config(&text).unwrap_err().text();
    assert!(
        error.contains("no-simulator names ios:app, which has no `test ios:app` line"),
        "{error}"
    );
}

#[test]
fn a_no_simulator_line_for_an_app_with_no_simulator_is_refused() {
    let error = parse_config("test mac ./t.sh {class}\nno-simulator mac\n")
        .unwrap_err()
        .text();
    assert!(
        error.contains("no-simulator names mac, whose app has no `simulator` line"),
        "{error}"
    );
}

#[test]
fn a_test_time_line_sets_the_limits_of_a_test_line() {
    let config = parse_config(
        "test mac ./t.sh {class}\ntest mac:ui ./t.sh --bundle baeUITests {class}\ntest-time mac:ui 10s 4s\ntest-time mac 60s\n",
    )
    .unwrap();
    let limits = |program: Option<&str>| {
        config
            .pickers
            .iter()
            .find(|picker| picker.is(Lane::MAC, PickKind::Class, program))
            .unwrap()
            .limits
            .clone()
    };
    assert_eq!(
        limits(Some("ui")),
        Some(TestLimits {
            per_test: Duration::from_secs(10),
            per_step: Some(Duration::from_secs(4)),
            own: Vec::new(),
        })
    );
    assert_eq!(
        limits(None),
        Some(TestLimits {
            per_test: Duration::from_secs(60),
            per_step: None,
            own: Vec::new(),
        })
    );
}

#[test]
fn a_test_time_line_that_does_not_name_a_test_line_or_a_time_is_refused() {
    for text in [
        "test-time mac:ui 10s\n",
        "test mac ./t.sh {class}\ntest-time mac\n",
        "test mac ./t.sh {class}\ntest-time mac soon\n",
        "test mac ./t.sh {class}\ntest-time mac 10s 4s 2s\n",
        "test mac ./t.sh {class}\ntest-time mac 10s\ntest-time mac 20s\n",
    ] {
        assert!(parse_config(text).is_err(), "{text:?}");
    }
}

#[test]
fn a_test_time_line_with_a_test_name_sets_that_tests_time() {
    let config = parse_config(
        "test mac:ui ./t.sh {class}\ntest-time mac:ui 10s\ntest-time mac:ui testScroll 20s\n",
    )
    .unwrap();
    let limits = config
        .pickers
        .iter()
        .find(|picker| picker.is(Lane::MAC, PickKind::Class, Some("ui")))
        .unwrap()
        .limits
        .clone()
        .unwrap();
    assert_eq!(limits.for_test("-[A testScroll]"), Duration::from_secs(20));
    assert_eq!(limits.for_test("-[A testTap]"), Duration::from_secs(10));
    let error = parse_config("test mac:ui ./t.sh {class}\ntest-time mac:ui testScroll 20s\n")
        .unwrap_err()
        .text();
    assert!(error.contains("no `test-time mac:ui` line"), "{error}");
}

/// A `cores` line names no field: each host's token pool hands out its
/// cores.
#[test]
fn a_cores_line_is_refused() {
    let said = super::parse_config("step mac a ./a\ncores step a 2\n")
        .unwrap_err()
        .text();
    assert!(said.contains("no field in"), "{said}");
}

#[test]
fn stored_lines_run_their_step_through_the_store() {
    let config = parse_config(
        "step android bridge ./build.sh --abi a\nstored bridge inputs src Cargo.toml\nstored bridge outputs out/lib\nstored bridge env FEATURES\n",
    )
    .unwrap();
    let stored = crate::step_store::Stored {
        inputs: vec!["src".into(), "Cargo.toml".into()],
        outputs: vec!["out/lib".into()],
        env: vec!["FEATURES".into()],
        deps: vec![],
    };
    assert_eq!(
        config.steps[0].command,
        stored.wrap("bridge", &["./build.sh".into(), "--abi".into(), "a".into()])
    );
}

#[test]
fn stored_lines_need_a_named_step_inputs_and_outputs() {
    assert!(
        parse_config("step android s ./a\nstored t inputs src\nstored t outputs out\n").is_err()
    );
    assert!(parse_config("step android s ./a\nstored s inputs src\n").is_err());
    assert!(parse_config("step android s ./a\nstored s files src\n").is_err());
}

/// A runs line names the tool of a test line and of a shots line too.
#[test]
fn a_runs_line_names_the_tool_of_test_and_shots_lines() {
    let config = parse_config(
        "test android:core ./t {class}\nshots android ./s --select {select}\nruns gradle test:android:core shots:android\n",
    )
    .unwrap();
    assert!(
        config
            .pickers
            .iter()
            .all(|picker| picker.tool == Tool::Gradle)
    );
}

/// A runs line that names nothing the config declares is refused.
#[test]
fn a_runs_line_for_an_unknown_name_is_refused() {
    assert!(parse_config("step android a ./a\nruns cargo b\n").is_err());
}

/// A runs line for a tool builds does not know is refused.
#[test]
fn a_runs_line_for_an_unknown_tool_is_refused() {
    assert!(parse_config("step android a ./a\nruns make a\n").is_err());
}

/// A step and a test line of the same name take their tools apart.
#[test]
fn a_step_and_a_test_line_of_one_name_take_their_own_tools() {
    let config = parse_config(
        "step android android ./c\ntest android ./t {class}\nruns gradle android\nruns script test:android\n",
    )
    .unwrap();
    assert_eq!(config.steps[0].tool, Tool::Gradle);
    assert_eq!(config.pickers[0].tool, Tool::Script);
}
