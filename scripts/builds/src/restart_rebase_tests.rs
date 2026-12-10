use super::*;
use crate::build_base::Plan;
use crate::testing::{Scratch, demo_with_a_side, git};

/// A branch that lacks commits of its target gets a line that names how
/// many, and a current one gets none.
#[test]
fn only_a_branch_behind_its_target_is_told_to_rebase() {
    let behind = Plan {
        target: "0123456789abcdef".into(),
        moves_base: false,
        lacking: 1,
    };
    assert_eq!(
        line("/w/side-3", "work", &behind).unwrap(),
        "Branch work in /w/side-3 lacks 1 commit of the build base (0123456789ab): rebase it on 0123456789ab before your first build or test run, so its builds reuse the cache of the builds on that base."
    );
    let current = Plan {
        lacking: 0,
        ..behind
    };
    assert_eq!(line("/w/side-3", "work", &current), None);
}

/// A branch with commits of origin/main past the base is told to rebase on
/// origin/main, where the base then moves.
#[test]
fn a_branch_past_the_base_is_told_to_rebase_on_main() {
    let past = Plan {
        target: "0123456789abcdef".into(),
        moves_base: true,
        lacking: 2,
    };
    let said = line("/w/side-3", "work", &past).unwrap();
    assert!(
        said.contains("lacks 2 commits of origin/main") && said.contains("moves the build base"),
        "{said}"
    );
}

/// A branch lacks the commits of the build base, which stays where it was
/// while origin/main moves on.
#[test]
fn a_worktree_lacks_what_the_base_has_that_it_lacks() {
    let scratch = Scratch::new("restart-rebase");
    let (tool, top) = demo_with_a_side(&scratch);
    git(&top, &["switch", "-q", "-c", "work"]);
    let places = &tool.places;
    assert_eq!(belongs(places, &top, "work").unwrap().lacking, 0);
    let main = scratch.dir.join("demo");
    for n in 0..2 {
        git(
            &main,
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("landed {n}"),
            ],
        );
    }
    git(&main, &["push", "-q", "origin", "main"]);
    assert_eq!(belongs(places, &top, "work").unwrap().lacking, 0);
    crate::build_base::move_to_main(places, "demo", &top).unwrap();
    assert_eq!(belongs(places, &top, "work").unwrap().lacking, 2);
}

/// A worktree whose branch is gone, as after its item was dropped, gets a
/// line that says so, not git's error.
#[test]
fn a_branch_that_is_gone_is_named_as_gone() {
    let scratch = Scratch::new("restart-rebase-gone");
    let top = scratch.dir.join("demo");
    crate::testing::repo(&top, "target 1G\n");
    let worktree = top.display().to_string();
    let places = scratch.tool(0).places;
    let said = resumed_lines(&places, [(worktree.as_str(), "dropped")]).unwrap();
    assert_eq!(
        said,
        [format!(
            "Branch dropped of {worktree} no longer exists, so builds could not say how many commits of its base it lacks."
        )]
    );
}
