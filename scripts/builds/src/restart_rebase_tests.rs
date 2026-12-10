use super::*;
use crate::testing::{Scratch, demo_with_a_side, git};

/// A branch that lacks commits of origin/main gets a line that names how
/// many, and a current one gets none.
#[test]
fn only_a_branch_behind_main_is_told_to_rebase() {
    let behind = Behind {
        main: "0123456789abcdef".into(),
        lacking: 1,
    };
    assert_eq!(
        line("/w/side-3", "work", &behind).unwrap(),
        "Branch work in /w/side-3 lacks 1 commit of origin/main (0123456789ab): rebase it on origin/main before your first build or test run."
    );
    let current = Behind {
        lacking: 0,
        ..behind
    };
    assert_eq!(line("/w/side-3", "work", &current), None);
}

/// A branch lacks the commits that landed on origin/main after it started.
#[test]
fn a_worktree_lacks_what_main_has_that_it_lacks() {
    let scratch = Scratch::new("restart-rebase");
    let (_tool, top) = demo_with_a_side(&scratch);
    git(&top, &["switch", "-q", "-c", "work"]);
    assert_eq!(behind(&top, "work").unwrap().lacking, 0);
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
    assert_eq!(behind(&top, "work").unwrap().lacking, 2);
}

/// A worktree whose branch is gone, as after its item was dropped, gets a
/// line that says so, not git's error.
#[test]
fn a_branch_that_is_gone_is_named_as_gone() {
    let scratch = Scratch::new("restart-rebase-gone");
    let top = scratch.dir.join("demo");
    crate::testing::repo(&top, "target 1G\n");
    let worktree = top.display().to_string();
    let said = resumed_lines([(worktree.as_str(), "dropped")]).unwrap();
    assert_eq!(
        said,
        [format!(
            "Branch dropped of {worktree} no longer exists, so builds could not say how many commits of origin/main it lacks."
        )]
    );
}
