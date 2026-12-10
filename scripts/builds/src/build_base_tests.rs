use super::*;
use crate::testing::{Scratch, demo_with_a_side, git};

/// Commits an empty change on origin/main through the demo's main checkout.
fn land_on_main(scratch: &Scratch, name: &str) -> String {
    let main = scratch.dir.join("demo");
    git(&main, &["commit", "-q", "--allow-empty", "-m", name]);
    git(&main, &["push", "-q", "origin", "main"]);
    crate::git::text(&main, &["rev-parse", "HEAD"])
        .unwrap()
        .trim()
        .to_string()
}

/// The base starts at origin/main, stays while origin/main moves, moves when
/// asked, and never moves backward.
#[test]
fn the_base_moves_only_when_asked_and_never_backward() {
    let scratch = Scratch::new("build-base");
    let (tool, top) = demo_with_a_side(&scratch);
    let places = &tool.places;
    let first = current(places, "demo", &top).unwrap();
    let second = land_on_main(&scratch, "second");
    git(&top, &["fetch", "-q", "origin"]);
    assert_eq!(current(places, "demo", &top).unwrap(), first);
    assert_eq!(move_to_main(places, "demo", &top).unwrap(), second);
    assert_eq!(current(places, "demo", &top).unwrap(), second);
    // A reader whose origin/main is older leaves the base where it is.
    git(&top, &["update-ref", "refs/remotes/origin/main", &first]);
    assert_eq!(move_to_main(places, "demo", &top).unwrap(), second);
}

/// An item that waits on work landed past the base moves the base; work in
/// the base, or in another repo, moves nothing.
#[test]
fn work_landed_past_the_base_moves_it() {
    let scratch = Scratch::new("build-base-waits");
    let (tool, top) = demo_with_a_side(&scratch);
    let places = &tool.places;
    let first = current(places, "demo", &top).unwrap();
    let landed = land_on_main(&scratch, "landed");
    git(&top, &["fetch", "-q", "origin"]);
    let other_repo = "0123456789012345678901234567890123456789".to_string();
    assert!(!move_for_waits(places, "demo", &top, &[first.clone(), other_repo]).unwrap());
    assert_eq!(current(places, "demo", &top).unwrap(), first);
    assert!(move_for_waits(places, "demo", &top, std::slice::from_ref(&landed)).unwrap());
    assert_eq!(current(places, "demo", &top).unwrap(), landed);
    assert!(!move_for_waits(places, "demo", &top, &[landed]).unwrap());
}

/// A new branch starts from the base, not from a newer origin/main.
#[test]
fn a_new_branch_starts_at_the_base() {
    let scratch = Scratch::new("build-base-new");
    let (tool, top) = demo_with_a_side(&scratch);
    let base = current(&tool.places, "demo", &top).unwrap();
    land_on_main(&scratch, "newer");
    let main = scratch.dir.join("demo");
    crate::worktree::cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            &[
                main.display().to_string(),
                "-b".to_string(),
                "fresh".to_string(),
                "--for".to_string(),
                "agent".to_string(),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    let started = crate::git::text(&main, &["rev-parse", "refs/heads/fresh"])
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(started, base);
}
