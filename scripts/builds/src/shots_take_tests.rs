use super::*;
use crate::testing::{Scratch, git, git_out, repo};

/// What `wanted` selects for <asked> in a repo whose mac app declares the
/// scenes mac.seek.knob and mac.welcome.empty.
fn selected(tag: &str, asked: &Asked) -> Result<Vec<(Lane, Vec<String>)>> {
    let scratch = Scratch::new(tag);
    let dir = scratch.dir.join("bae");
    repo(&dir, "target 1\n");
    std::fs::create_dir(dir.join("bae-macos")).unwrap();
    std::fs::write(
        dir.join("bae-macos/Shots.swift"),
        "let scenes = [\"mac.seek.knob\", \"mac.welcome.empty\"]\n",
    )
    .unwrap();
    std::fs::write(dir.join(".shots"), "shots-declared mac bae-macos\n").unwrap();
    git(&dir, &["add", ".shots", "bae-macos/Shots.swift"]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    let commit = git_out(&dir, &["rev-parse", "HEAD"]);
    let tool = scratch.tool(0);
    let mut declared = ShotDeclarations::new(&dir);
    let found = wanted(
        &tool,
        "bae",
        &[Lane::MAC],
        (&dir, &commit, None),
        asked,
        &mut declared,
    )?;
    Ok(found.into_iter().collect())
}

#[test]
fn a_take_selects_each_named_prefix_once_and_every_shot_of_an_app() {
    let asked = Asked {
        prefixes: vec!["mac.seek.".to_string(), "mac.seek.".to_string()],
        all: Some("mac".to_string()),
        ..Asked::default()
    };
    assert_eq!(
        selected("take-wanted", &asked).unwrap(),
        [(Lane::MAC, vec!["mac.seek.".to_string(), "mac.".to_string()])]
    );
}

#[test]
fn a_take_of_a_prefix_that_selects_no_declared_shot_is_refused() {
    let asked = Asked {
        prefixes: vec!["mac.nothing.".to_string()],
        ..Asked::default()
    };
    assert!(selected("take-unselecting", &asked).is_err());
}

/// Why `wanted` refuses <asked> before it reads the repo, which the folder
/// it is given does not have.
fn refused_unread(tag: &str, asked: &Asked) -> String {
    let scratch = Scratch::new(tag);
    let dir = scratch.dir.join("bae");
    wanted(
        &scratch.tool(0),
        "bae",
        &[Lane::MAC],
        (&dir, "c", None),
        asked,
        &mut ShotDeclarations::new(&dir),
    )
    .unwrap_err()
    .text()
}

#[test]
fn a_take_that_names_nothing_is_refused() {
    let error = refused_unread("take-nothing", &Asked::default());
    assert!(error.contains("no shots to take"), "{error}");
}

#[test]
fn the_design_shots_of_a_commit_on_main_are_refused() {
    let asked = Asked {
        design: true,
        ..Asked::default()
    };
    let error = refused_unread("take-design-on-main", &asked);
    assert!(error.contains("changes no board"), "{error}");
}
