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
    let without = taken(&all, &App::named_for(Platform::Mac), &[], false, false).unwrap();
    assert_eq!(without.names, names(&["mac.welcome.a"]));
    assert_eq!(without.not_taken, names(&["mac.settings.toolbar"]));
    let with = taken(&all, &App::named_for(Platform::Mac), &[], true, false).unwrap();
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
    let chosen = taken(&all, &App::named_for(Platform::Mac), &[], false, false).unwrap();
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
    let chosen = taken(&all, &App::named_for(Platform::Mac), &[], true, false).unwrap();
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

#[test]
fn collecting_copies_the_selected_shots_and_names_each_the_test_wrote_none_of() {
    let from = tempfile::tempdir().unwrap();
    write_shot(from.path(), "mac.welcome.a");
    write_shot(from.path(), "mac.settings.b");
    let out = tempfile::tempdir().unwrap();
    write(
        out.path(),
        &["mac.welcome.left-by-another-branch@macos.png"],
    );
    let shots = declared(&[
        ("mac.welcome.a", false),
        ("mac.welcome.c", false),
        ("mac.settings.b", false),
    ]);
    let taken = collect(
        from.path(),
        &shots,
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &[prefix("mac.welcome.")],
        false,
        false,
        out.path(),
    )
    .unwrap();
    assert_eq!(taken.names, names(&["mac.welcome.a"]));
    assert_eq!(taken.failed.len(), 1);
    assert_eq!(taken.failed[0].name.to_string(), "mac.welcome.c");
    assert!(
        taken.failed[0]
            .why
            .contains("wrote no mac.welcome.c@macos.png"),
        "{}",
        taken.failed[0].why
    );
    let mut left: Vec<String> = std::fs::read_dir(out.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["mac.welcome.a@macos.json", "mac.welcome.a@macos.png"]
    );
}

#[test]
fn collecting_refuses_a_shot_file_no_harness_declares() {
    let from = tempfile::tempdir().unwrap();
    write_shot(from.path(), "mac.welcome.a");
    write(from.path(), &["mac.welcome.old@macos.png"]);
    let out = tempfile::tempdir().unwrap();
    let error = collect(
        from.path(),
        &declared(&[("mac.welcome.a", false)]),
        &App::named_for(Platform::Mac),
        &Apps::default(),
        &[],
        false,
        false,
        out.path(),
    )
    .unwrap_err();
    let CaptureError::Incomplete(problems) = error else {
        panic!("not incomplete: {error}");
    };
    assert_eq!(
        problems,
        ["undeclared: mac.welcome.old@macos.png is no declared shot"]
    );
}
