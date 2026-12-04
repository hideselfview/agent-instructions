use super::*;
use crate::declared::Marks;
use crate::names::Apps;
use crate::names::Platform;

fn names(texts: &[&str]) -> Vec<Name> {
    texts
        .iter()
        .map(|t| Name::parse(t, &Apps::default()).unwrap())
        .collect()
}

fn prefix(text: &str) -> Prefix {
    Prefix::parse(text).unwrap()
}

#[test]
fn no_prefix_selects_every_shot_of_the_platform() {
    let declared = names(&["mac.welcome.a", "mac.settings.b", "android.welcome.a"]);
    let chosen = selected(&declared, &App::named_for(Platform::Mac), &[], false).unwrap();
    assert_eq!(chosen, names(&["mac.welcome.a", "mac.settings.b"]));
}

#[test]
fn a_prefix_selects_the_shots_it_starts() {
    let declared = names(&["mac.welcome.a", "mac.settings.b", "android.welcome.a"]);
    let chosen = selected(
        &declared,
        &App::named_for(Platform::Mac),
        &[prefix("mac.welcome.")],
        false,
    )
    .unwrap();
    assert_eq!(chosen, names(&["mac.welcome.a"]));
}

#[test]
fn a_prefix_that_starts_no_declared_shot_fails() {
    let declared = names(&["mac.welcome.a"]);
    let error = selected(
        &declared,
        &App::named_for(Platform::Mac),
        &[prefix("mac.welcom.")],
        false,
    )
    .unwrap_err();
    assert!(matches!(error, CaptureError::UnknownPrefix(p) if p == "mac.welcom."));
}

#[test]
fn the_run_of_a_merge_base_takes_no_shot_for_a_prefix_that_starts_none() {
    let declared = names(&["mac.welcome.a"]);
    let none = selected(
        &declared,
        &App::named_for(Platform::Mac),
        &[prefix("mac.stepper.")],
        true,
    )
    .unwrap();
    assert!(none.is_empty());
    let some = selected(
        &declared,
        &App::named_for(Platform::Mac),
        &[prefix("mac.stepper."), prefix("mac.welcome.")],
        true,
    )
    .unwrap();
    assert_eq!(some, names(&["mac.welcome.a"]));
}

#[test]
fn a_platform_with_no_selected_shot_fails() {
    let declared = names(&["mac.welcome.a", "android.welcome.a"]);
    let error = selected(
        &declared,
        &App::named_for(Platform::Android),
        &[prefix("mac.welcome.")],
        false,
    )
    .unwrap_err();
    assert!(matches!(&error, CaptureError::NothingSelected(app) if app == "android"));
}

/// A shot's valid pair of files, drawn at 2 pixels to the point.
fn write_shot(dir: &Path, name: &str) {
    let name = Name::parse(name, &Apps::default()).unwrap();
    let list = crate::shots::tests::LIST.replace("mac.welcome.a", &name.to_string());
    crate::shots::tests::write_pair(dir, &name, &list, 800, 380);
}

fn write(dir: &Path, files: &[&str]) {
    for file in files {
        std::fs::write(dir.join(file), "x").unwrap();
    }
}

#[test]
fn a_capture_is_complete_when_every_selected_shot_wrote_both_files() {
    let out = tempfile::tempdir().unwrap();
    write_shot(out.path(), "mac.welcome.a");
    let declared = names(&["mac.welcome.a", "mac.welcome.b"]);
    check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &declared[..1],
        &declared,
    )
    .unwrap();
}

#[test]
fn a_selected_shot_with_a_file_missing_fails() {
    let out = tempfile::tempdir().unwrap();
    write(out.path(), &["mac.welcome.a@macos.png"]);
    let declared = names(&["mac.welcome.a"]);
    let CaptureError::Incomplete(problems) = check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &declared,
        &declared,
    )
    .unwrap_err() else {
        panic!("not incomplete");
    };
    assert_eq!(
        problems,
        ["missing: the harness wrote no mac.welcome.a@macos.json"]
    );
}

#[test]
fn a_shot_file_no_harness_declares_fails() {
    let out = tempfile::tempdir().unwrap();
    write_shot(out.path(), "mac.welcome.a");
    write(
        out.path(),
        &[
            "mac.welcome.old@macos.png",
            "Not A Name@macos.json",
            "notes.txt",
            "android.welcome.a@android.png",
        ],
    );
    let declared = names(&["mac.welcome.a"]);
    let CaptureError::Incomplete(problems) = check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &declared,
        &declared,
    )
    .unwrap_err() else {
        panic!("not incomplete");
    };
    assert_eq!(
        problems,
        [
            "undeclared: Not A Name@macos.json is no declared shot",
            "undeclared: mac.welcome.old@macos.png is no declared shot",
        ]
    );
}

#[test]
fn clearing_empties_the_platforms_shot_files_and_the_progress_file_and_leaves_other_files() {
    let out = tempfile::tempdir().unwrap();
    write(
        out.path(),
        &[
            "mac.welcome.a@macos.png",
            "mac.welcome.a@macos.json",
            "mac.welcome.left-by-another-branch@macos.png",
            "Not A Name@macos.json",
            "android.welcome.a@android.png",
            "notes.txt",
            IOS_PROGRESS_FILE,
        ],
    );
    clear(out.path(), &App::named_for(Platform::Mac), &Apps::default()).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(out.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["android.welcome.a@android.png", "notes.txt"]);
}

#[test]
fn a_shot_another_branch_left_behind_is_not_undeclared_after_clearing() {
    let out = tempfile::tempdir().unwrap();
    write_shot(out.path(), "mac.welcome.old");
    clear(out.path(), &App::named_for(Platform::Mac), &Apps::default()).unwrap();
    write_shot(out.path(), "mac.welcome.a");
    let declared = names(&["mac.welcome.a"]);
    check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &declared,
        &declared,
    )
    .unwrap();
}

#[test]
fn a_shot_that_does_not_read_back_fails() {
    let out = tempfile::tempdir().unwrap();
    write_shot(out.path(), "mac.welcome.a");
    write_shot(out.path(), "mac.welcome.b");
    std::fs::write(out.path().join("mac.welcome.b@macos.json"), "{").unwrap();
    let declared = names(&["mac.welcome.a", "mac.welcome.b"]);
    let CaptureError::Incomplete(problems) = check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &declared,
        &declared,
    )
    .unwrap_err() else {
        panic!("not incomplete");
    };
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("unreadable: mac.welcome.b: mac.welcome.b@macos.json:"));
}

#[test]
fn a_shot_whose_files_disagree_fails() {
    let out = tempfile::tempdir().unwrap();
    write_shot(out.path(), "mac.welcome.a");
    let name = Name::parse("mac.welcome.a", &Apps::default()).unwrap();
    std::fs::write(
        out.path().join(name.file_name("png")),
        crate::shots::tests::png(100, 100),
    )
    .unwrap();
    let declared = names(&["mac.welcome.a"]);
    let CaptureError::Incomplete(problems) = check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &declared,
        &declared,
    )
    .unwrap_err() else {
        panic!("not incomplete");
    };
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with("inconsistent: mac.welcome.a: its picture is 100x100"));
}

fn declared(texts: &[(&str, bool)]) -> Vec<Declared> {
    texts
        .iter()
        .map(|(t, takes_focus)| Declared {
            name: Name::parse(t, &Apps::default()).unwrap(),
            file: PathBuf::from("Scenes.swift"),
            marks: Marks {
                in_window: *takes_focus,
                takes_focus: *takes_focus,
            },
        })
        .collect()
}

#[test]
fn a_window_shot_is_not_taken_without_windows_and_taken_with_them() {
    let all = declared(&[("mac.welcome.a", false), ("mac.settings.toolbar", true)]);
    let without = taken(&all, &App::named_for(Platform::Mac), &[], &[], false, false).unwrap();
    assert_eq!(without.names, names(&["mac.welcome.a"]));
    assert_eq!(without.not_taken, names(&["mac.settings.toolbar"]));
    let with = taken(&all, &App::named_for(Platform::Mac), &[], &[], true, false).unwrap();
    assert_eq!(
        with.names,
        names(&["mac.welcome.a", "mac.settings.toolbar"])
    );
    assert!(with.not_taken.is_empty());
}

#[test]
fn a_selection_of_only_window_shots_is_all_not_taken_without_windows() {
    let all = declared(&[("mac.welcome.a", false), ("mac.settings.toolbar", true)]);
    let chosen = taken(
        &all,
        &App::named_for(Platform::Mac),
        &[prefix("mac.settings.")],
        &[],
        false,
        false,
    )
    .unwrap();
    assert!(chosen.names.is_empty());
    assert_eq!(chosen.not_taken, names(&["mac.settings.toolbar"]));
}

#[test]
fn the_completeness_check_passes_without_a_window_shot_when_it_was_not_taken() {
    let out = tempfile::tempdir().unwrap();
    write_shot(out.path(), "mac.welcome.a");
    let all = declared(&[("mac.welcome.a", false), ("mac.settings.toolbar", true)]);
    let chosen = taken(&all, &App::named_for(Platform::Mac), &[], &[], false, false).unwrap();
    let declared: Vec<Name> = all.iter().map(|d| d.name.clone()).collect();
    check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &chosen.names,
        &declared,
    )
    .unwrap();
}

#[test]
fn the_completeness_check_reports_a_window_shot_missing_when_windows_were_given() {
    let out = tempfile::tempdir().unwrap();
    write_shot(out.path(), "mac.welcome.a");
    let all = declared(&[("mac.welcome.a", false), ("mac.settings.toolbar", true)]);
    let chosen = taken(&all, &App::named_for(Platform::Mac), &[], &[], true, false).unwrap();
    let declared: Vec<Name> = all.iter().map(|d| d.name.clone()).collect();
    let CaptureError::Incomplete(problems) = check_complete(
        out.path(),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &chosen.names,
        &declared,
    )
    .unwrap_err() else {
        panic!("not incomplete");
    };
    assert_eq!(
        problems,
        [
            "missing: the harness wrote no mac.settings.toolbar@macos.json",
            "missing: the harness wrote no mac.settings.toolbar@macos.png",
        ]
    );
}

/// A capture command that records the variables it ran with and copies the
/// shots in `ready` into its out folder.
fn copying_command(ready: &Path, seen: &Path) -> Vec<String> {
    vec![
        "sh".to_string(),
        "-c".to_string(),
        format!(
            "env | grep -E '^(TEST_RUNNER_)?BUILDS_SHOTS_(OUT|BOARD_SIZES|SELECT|WINDOWS)=' | sort > '{}' && cp '{}'/* \"$BUILDS_SHOTS_OUT\"",
            seen.display(),
            ready.display()
        ),
    ]
}

#[test]
fn a_capture_runs_the_apps_command_with_the_variables_and_checks_what_it_wrote() {
    let ready = tempfile::tempdir().unwrap();
    write_shot(ready.path(), "mac.welcome.a");
    let out = tempfile::tempdir().unwrap();
    write(out.path(), &["mac.welcome.stale@macos.png"]);
    let seen = tempfile::tempdir().unwrap();
    let seen = seen.path().join("env");
    let shots = declared(&[("mac.welcome.a", false), ("mac.welcome.window", true)]);
    let taken = capture(
        ready.path(),
        Some(&copying_command(ready.path(), &seen)),
        &shots,
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &[prefix("mac.welcome.")],
        &[],
        false,
        false,
        &Target {
            out: out.path(),
            measure: &|_| Ok(BTreeMap::new()),
        },
    )
    .unwrap();
    assert_eq!(taken.names, names(&["mac.welcome.a"]));
    assert_eq!(taken.not_taken, names(&["mac.welcome.window"]));
    assert!(!out.path().join("mac.welcome.stale@macos.png").exists());
    let out_text = out.path().to_string_lossy();
    assert_eq!(
        std::fs::read_to_string(&seen)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            format!("BUILDS_SHOTS_BOARD_SIZES={out_text}/board-sizes.json"),
            format!("BUILDS_SHOTS_OUT={out_text}"),
            "BUILDS_SHOTS_SELECT=mac.welcome.".to_string(),
            format!("TEST_RUNNER_BUILDS_SHOTS_BOARD_SIZES={out_text}/board-sizes.json"),
            format!("TEST_RUNNER_BUILDS_SHOTS_OUT={out_text}"),
            "TEST_RUNNER_BUILDS_SHOTS_SELECT=mac.welcome.".to_string(),
        ]
    );
}

#[test]
fn a_mac_capture_gives_the_command_the_display_tool_while_it_runs() {
    let ready = tempfile::tempdir().unwrap();
    write_shot(ready.path(), "mac.welcome.a");
    let out = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let seen = seen.path().join("tool");
    let command = [
        "sh".to_string(),
        "-c".to_string(),
        format!(
            "test \"$BUILDS_SHOTS_DISPLAY\" = \"$TEST_RUNNER_BUILDS_SHOTS_DISPLAY\" && test -f \"$BUILDS_SHOTS_DISPLAY\" && test -f \"$(dirname \"$BUILDS_SHOTS_DISPLAY\")/ShotDisplayKeeper.swift\" && printf %s \"$BUILDS_SHOTS_DISPLAY\" > '{}' && cp '{}'/* \"$BUILDS_SHOTS_OUT\"",
            seen.display(),
            ready.path().display()
        ),
    ];
    capture(
        ready.path(),
        Some(&command),
        &declared(&[("mac.welcome.a", false)]),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &[],
        &[],
        false,
        false,
        &Target {
            out: out.path(),
            measure: &|_| Ok(BTreeMap::new()),
        },
    )
    .unwrap();
    let tool = std::fs::read_to_string(&seen).unwrap();
    assert!(tool.ends_with("/shot-display.py"), "{tool}");
    assert!(!Path::new(&tool).exists(), "{tool}");
}

#[test]
fn an_android_capture_gives_the_command_no_display_tool() {
    let ready = tempfile::tempdir().unwrap();
    let name = Name::parse("android.welcome.a", &Apps::default()).unwrap();
    let list = crate::shots::tests::LIST
        .replace("mac.welcome.a", &name.to_string())
        .replace("\"macos\"", "\"android\"");
    crate::shots::tests::write_pair(ready.path(), &name, &list, 800, 380);
    let out = tempfile::tempdir().unwrap();
    let command = [
        "sh".to_string(),
        "-c".to_string(),
        format!(
            "test -z \"${{BUILDS_SHOTS_DISPLAY+set}}\" && cp '{}'/* \"$BUILDS_SHOTS_OUT\"",
            ready.path().display()
        ),
    ];
    let taken = capture(
        ready.path(),
        Some(&command),
        &declared(&[("android.welcome.a", false)]),
        &App::named_for(Platform::Android),
        &Apps::default(),
        &[],
        &[],
        false,
        false,
        &Target {
            out: out.path(),
            measure: &|_| Ok(BTreeMap::new()),
        },
    )
    .unwrap();
    assert_eq!(taken.names, names(&["android.welcome.a"]));
}

#[test]
fn a_capture_command_that_fails_before_any_shot_fails_the_capture() {
    let empty = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let shots = declared(&[("android.welcome.a", false)]);
    let run = |command: Option<&[&str]>| {
        let command: Option<Vec<String>> =
            command.map(|words| words.iter().map(|w| w.to_string()).collect());
        capture(
            empty.path(),
            command.as_deref(),
            &shots,
            &App::named_for(Platform::Android),
            &Apps::default(),
            &[],
            &[],
            true,
            false,
            &Target {
                out: out.path(),
                measure: &|_| Ok(BTreeMap::new()),
            },
        )
    };
    let failed = run(Some(&["false"])).unwrap();
    assert_eq!(failed.failed.len(), 1);
    let wrote_nothing = run(Some(&["true"])).unwrap();
    assert!(wrote_nothing.names.is_empty());
    assert_eq!(wrote_nothing.failed.len(), 1);
    let refused = run(None).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "the repo's .app-build has no shots-capture or shots-stage line for the app android"
    );
}

#[test]
fn the_board_sizes_file_is_written_whole_before_the_command_starts() {
    let ready = tempfile::tempdir().unwrap();
    write_shot(ready.path(), "mac.checkbox.default");
    let out = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let copy = seen.path().join("sizes");
    let command = vec![
        "sh".to_string(),
        "-c".to_string(),
        format!(
            "cp \"$BUILDS_SHOTS_BOARD_SIZES\" '{}' && cp '{}'/* \"$BUILDS_SHOTS_OUT\"",
            copy.display(),
            ready.path().display()
        ),
    ];
    let name = names(&["mac.checkbox.default"]).remove(0);
    let sizes = BTreeMap::from([(
        name.clone(),
        Size {
            width: 110.0,
            height: 16.0,
        },
    )]);
    capture(
        ready.path(),
        Some(&command),
        &declared(&[("mac.checkbox.default", false)]),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &[],
        &[],
        false,
        false,
        &Target {
            out: out.path(),
            measure: &|taken| {
                assert_eq!(taken, std::slice::from_ref(&name));
                Ok(sizes.clone())
            },
        },
    )
    .unwrap();
    let read: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&copy).unwrap()).unwrap();
    assert_eq!(
        read,
        serde_json::json!({"mac.checkbox.default": {"width": 110.0, "height": 16.0}})
    );
    assert!(!out.path().join(".board-sizes.json.tmp").exists());
}

#[test]
fn a_run_that_cannot_measure_the_boards_does_not_start_the_command() {
    let out = tempfile::tempdir().unwrap();
    let result = capture(
        out.path(),
        Some(&["false".to_string()]),
        &declared(&[("mac.checkbox.default", false)]),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &[],
        &[],
        false,
        false,
        &Target {
            out: out.path(),
            measure: &|_| Err("no browser".to_string()),
        },
    );
    assert!(matches!(result, Err(CaptureError::Measure(_))));
}

#[test]
fn one_failed_scene_among_several_leaves_the_others_taken_and_names_it() {
    let ready = tempfile::tempdir().unwrap();
    write_shot(ready.path(), "mac.welcome.a");
    write_shot(ready.path(), "mac.welcome.c");
    let out = tempfile::tempdir().unwrap();
    let shots = declared(&[
        ("mac.welcome.a", false),
        ("mac.welcome.b", false),
        ("mac.welcome.c", false),
    ]);
    // The harness writes the shots it could take, then exits 1.
    let command = vec![
        "sh".to_string(),
        "-c".to_string(),
        format!(
            "cp '{}'/* \"$BUILDS_SHOTS_OUT\"; exit 1",
            ready.path().display()
        ),
    ];
    let taken = capture(
        ready.path(),
        Some(&command),
        &shots,
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &[],
        &[],
        false,
        false,
        &Target {
            out: out.path(),
            measure: &|_| Ok(BTreeMap::new()),
        },
    )
    .unwrap();
    assert_eq!(taken.names, names(&["mac.welcome.a", "mac.welcome.c"]));
    assert_eq!(taken.failed.len(), 1);
    assert_eq!(taken.failed[0].name, names(&["mac.welcome.b"])[0]);
    assert!(taken.failed[0].why.contains("failed"));
    assert!(taken.failed[0].why.contains("mac.welcome.b@macos.png"));
}

#[test]
fn two_apps_on_one_platform_select_and_clear_their_own_shots() {
    let apps = Apps::read("app windows web\napp linux web\n").unwrap();
    let windows = apps.get("windows").unwrap();
    let parse = |text: &str| Name::parse(text, &apps).unwrap();
    let declared = vec![
        parse("windows.main.home"),
        parse("linux.main.home"),
        parse("linux.main.about"),
    ];
    assert_eq!(
        selected(&declared, &windows, &[], false).unwrap(),
        [parse("windows.main.home")]
    );
    assert_eq!(
        selected(
            &declared,
            &apps.get("linux").unwrap(),
            &[prefix("linux.main.a")],
            false
        )
        .unwrap(),
        [parse("linux.main.about")]
    );
    let out = tempfile::tempdir().unwrap();
    write(
        out.path(),
        &[
            "windows.main.home@web.png",
            "windows.main.home@web.json",
            "linux.main.home@web.png",
        ],
    );
    assert!(
        undeclared_problems(out.path(), &windows, &apps, &[parse("windows.main.home")])
            .unwrap()
            .is_empty()
    );
    clear(out.path(), &windows, &apps).unwrap();
    assert!(!out.path().join("windows.main.home@web.png").exists());
    assert!(out.path().join("linux.main.home@web.png").exists());
}

/// `--only` takes exactly the shots it names among the selected ones, and the
/// harness is told each name is whole, so that it takes no shot whose name
/// only starts with one.
#[test]
fn only_takes_exactly_the_named_shots_of_the_selection() {
    let all = declared(&[
        ("mac.a.one", false),
        ("mac.a.one.more", false),
        ("mac.a.two", false),
        ("mac.b.one", false),
    ]);
    let app = App::named_for(Platform::Mac);
    let only = |wanted: &[&str]| {
        let wanted: Vec<String> = wanted.iter().map(|name| name.to_string()).collect();
        taken(&all, &app, &[prefix("mac.a.")], &wanted, false, false)
    };
    let chosen = only(&["mac.a.one"]).unwrap();
    assert_eq!(chosen.names, names(&["mac.a.one"]));
    assert_eq!(
        harness_selection(
            &app,
            &[prefix("mac.a.")],
            &["mac.a.one".to_string()],
            &chosen.names
        ),
        ["=mac.a.one"]
    );
    assert_eq!(
        harness_selection(&app, &[prefix("mac.a.")], &[], &chosen.names),
        ["mac.a."]
    );
    let error = only(&["mac.b.one"]).unwrap_err();
    assert!(error.to_string().contains("mac.b.one"), "{error}");
}
