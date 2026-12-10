use super::*;
use crate::testing::{Scratch, demo_with_a_side, git};

/// A branch that lacks commits of origin/main gets a line that names how
/// many, and a current one gets none.
#[test]
fn only_a_branch_behind_main_is_told_to_rebase() {
    assert_eq!(
        line("/w/side-3", "work", 1).unwrap(),
        "Branch work in /w/side-3 lacks 1 commit of origin/main: rebase it on origin/main before your first build or test run, so its builds reuse the cache of main's builds."
    );
    assert_eq!(line("/w/side-3", "work", 0), None);
}

/// The count reads origin/main as origin has it now, so it takes in what
/// landed after the worktree last fetched.
#[test]
fn a_worktree_lacks_what_landed_on_origin_since_it_branched() {
    let scratch = Scratch::new("restart-rebase");
    let (_tool, top) = demo_with_a_side(&scratch);
    git(&top, &["switch", "-q", "-c", "work"]);
    assert_eq!(lacking(&top, "work").unwrap(), 0);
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
    assert_eq!(lacking(&top, "work").unwrap(), 2);
}
