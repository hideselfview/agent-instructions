use super::*;
use crate::lane::Lane;
use crate::testing::{Scratch, git, repo};

const CONFIG_TEXT: &str = "\
shots-declared android bae-android/shots
shots-declared mac bae-macos/shots
";

const KOTLIN: &str = "\
fun shots() {
    shot(\"android.activity.list\")
    shot(\"android.activity.detail\")
    shot(\"android.settings.general\")
}
";

const SWIFT: &str = "\
let scenes = [\"mac.settings.general\", \"mac.settings.appearance-dark\", \"mac.welcome.start\"]
let window = ShotScene(id: \"mac.settings.window\", frame: .window(title: \"Settings\", titleBar: true)) { Text(\"x\") }
let alert = ShotScene(id: \"mac.settings.alert\", frame: .window(title: \"Settings\", titleBar: true), takesFocus: true) { Text(\"x\") }
";

/// A repo whose one commit declares the shots above.
fn declaring(scratch: &Scratch) -> std::path::PathBuf {
    let top = scratch.dir.join("repo");
    repo(&top, "target 1G\n");
    std::fs::write(top.join(".app-build"), CONFIG_TEXT).unwrap();
    for (folder, file, text) in [
        ("bae-android/shots", "Shots.kt", KOTLIN),
        ("bae-macos/shots", "Shots.swift", SWIFT),
    ] {
        std::fs::create_dir_all(top.join(folder)).unwrap();
        std::fs::write(top.join(folder).join(file), text).unwrap();
    }
    git(&top, &["add", "."]);
    git(&top, &["commit", "-q", "-m", "Declare shots"]);
    top
}

#[test]
fn the_nearest_prefixes_start_at_the_longest_stem_some_shot_has() {
    let declared: Vec<String> = [
        "android.activity.detail",
        "android.activity.list.empty",
        "android.activity.list.full",
        "android.settings.general",
    ]
    .map(String::from)
    .to_vec();
    assert_eq!(
        nearest(&declared, "android.activity.sheet."),
        vec!["android.activity.detail", "android.activity.list."]
    );
    assert_eq!(
        nearest(&declared, "android.zzz."),
        vec!["android.activity.", "android.settings."]
    );
    assert!(nearest(&declared, "mac.welcome.").is_empty());
}

#[test]
fn a_scene_with_no_declared_shot_is_refused_though_it_starts_other_shots() {
    let scratch = Scratch::new("shots-declared-scene");
    let top = declaring(&scratch);
    let refused = refuse_undeclared_scene(&top, "HEAD", Lane::MAC, "mac.settings")
        .unwrap_err()
        .text();
    assert!(
        refused.contains("declares no shot named mac.settings"),
        "{refused}"
    );
    assert!(refused.contains("mac.settings."), "{refused}");
}

#[test]
fn a_declared_scene_passes() {
    let scratch = Scratch::new("shots-declared-scene-pass");
    let top = declaring(&scratch);
    refuse_undeclared_scene(&top, "HEAD", Lane::MAC, "mac.settings.general").unwrap();
}
