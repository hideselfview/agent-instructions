use super::*;
use crate::fail::Fail;
use crate::places::Places;
use crate::testing::{Scratch, demo_with_a_side, git};
use std::path::PathBuf;

/// What `git <args>` prints in <dir>, trimmed.
fn out(dir: &Path, args: &[&str]) -> String {
    crate::git::text(dir, args).unwrap().trim().to_string()
}

/// Commits <file> with <text> on origin/main through the demo's main checkout.
fn land_on_main(scratch: &Scratch, file: &str, text: &str) {
    let main = scratch.dir.join("demo");
    std::fs::write(main.join(file), text).unwrap();
    git(&main, &["add", file]);
    git(&main, &["commit", "-q", "-m", &format!("landed {file}")]);
    git(&main, &["push", "-q", "origin", "main"]);
}

/// Commits <file> with <text> on the branch checked out in <top>.
fn commit(top: &Path, file: &str, text: &str) {
    std::fs::write(top.join(file), text).unwrap();
    git(top, &["add", file]);
    git(top, &["commit", "-q", "-m", &format!("mine {file}")]);
}

/// A side worktree on a branch with one commit of its own, started at the
/// build base, with <files> landed on origin/main after it and the build
/// base moved onto them.
fn branch_behind_the_base(scratch: &Scratch, files: &[(&str, &str)]) -> (Places, PathBuf) {
    let (tool, top) = demo_with_a_side(scratch);
    git(&top, &["switch", "-q", "-c", "work"]);
    commit(&top, "mine.txt", "mine\n");
    for (file, text) in files {
        land_on_main(scratch, file, text);
    }
    git(&top, &["fetch", "-q", "origin"]);
    crate::build_base::move_to_main(&tool.places, "demo", &top).unwrap();
    (tool.places, top)
}

/// A branch behind the build base is rebased onto it in its worktree, the
/// build names the new commit, and the base stays where it was.
#[test]
fn a_branch_behind_the_base_is_rebased_onto_it() {
    let scratch = Scratch::new("app-build-rebase");
    let (places, top) = branch_behind_the_base(&scratch, &[("a.txt", "a\n"), ("b.txt", "b\n")]);
    let base = crate::build_base::current(&places, "demo", &top).unwrap();
    land_on_main(&scratch, "c.txt", "c\n");
    let before = out(&top, &["rev-parse", "HEAD"]);
    let Rebase::Rebased {
        brought,
        commit,
        base: used,
        moved,
    } = rebase(&places, "demo", &top, "work").unwrap()
    else {
        panic!("the branch lacked commits of the base");
    };
    let after = out(&top, &["rev-parse", "HEAD"]);
    assert_ne!(before, after);
    assert_eq!((brought, moved), (2, false));
    assert_eq!((commit, used.as_str()), (after, base.as_str()));
    // The branch sits on the base, not on the newer origin/main.
    assert_eq!(
        out(&top, &["rev-list", "--count", &format!("{base}..work")]),
        "1"
    );
    assert_eq!(
        out(&top, &["rev-list", "--count", &format!("work..{base}")]),
        "0"
    );
    assert_eq!(
        crate::build_base::current(&places, "demo", &top).unwrap(),
        base
    );
    assert_eq!(
        rebase(&places, "demo", &top, "work").unwrap(),
        Rebase::Untouched
    );
}

/// A branch that holds commits of origin/main past the base moves the base
/// to origin/main.
#[test]
fn a_branch_past_the_base_moves_the_base() {
    let scratch = Scratch::new("app-build-rebase-past");
    let (tool, top) = demo_with_a_side(&scratch);
    let old = crate::build_base::current(&tool.places, "demo", &top).unwrap();
    land_on_main(&scratch, "a.txt", "a\n");
    git(&top, &["fetch", "-q", "origin"]);
    git(&top, &["switch", "-q", "-c", "work", "origin/main"]);
    commit(&top, "mine.txt", "mine\n");
    let Rebase::Rebased { moved, base, .. } = rebase(&tool.places, "demo", &top, "work").unwrap()
    else {
        panic!("the branch needs a newer base");
    };
    assert!(moved);
    assert_ne!(base, old);
    assert_eq!(base, out(&top, &["rev-parse", "origin/main"]));
    assert_eq!(
        crate::build_base::current(&tool.places, "demo", &top).unwrap(),
        base
    );
}

/// A branch whose rebase conflicts is refused and left unchanged, and the
/// base stays.
#[test]
fn a_conflicting_branch_is_refused_and_left_unchanged() {
    let scratch = Scratch::new("app-build-rebase-conflict");
    let (tool, top) = demo_with_a_side(&scratch);
    git(&top, &["switch", "-q", "-c", "work"]);
    commit(&top, "a.txt", "mine\n");
    land_on_main(&scratch, "a.txt", "theirs\n");
    git(&top, &["fetch", "-q", "origin"]);
    let base = crate::build_base::move_to_main(&tool.places, "demo", &top).unwrap();
    land_on_main(&scratch, "b.txt", "b\n");
    let before = out(&top, &["rev-parse", "HEAD"]);
    let Err(Fail::Message(message)) = rebase(&tool.places, "demo", &top, "work") else {
        panic!("the rebase conflicts");
    };
    assert!(message.contains("git rebase origin/main"), "{message}");
    assert!(message.contains("resolve the conflicts"), "{message}");
    assert_eq!(out(&top, &["rev-parse", "HEAD"]), before);
    assert_eq!(out(&top, &["branch", "--show-current"]), "work");
    assert_eq!(out(&top, &["status", "--porcelain"]), "");
    assert_eq!(
        crate::build_base::current(&tool.places, "demo", &top).unwrap(),
        base
    );
}

/// A worktree with changes not committed builds as it is, and the line says
/// why.
#[test]
fn a_worktree_with_uncommitted_changes_is_not_rebased() {
    let scratch = Scratch::new("app-build-rebase-dirty");
    let (places, top) = branch_behind_the_base(&scratch, &[("a.txt", "a\n")]);
    std::fs::write(top.join("mine.txt"), "changed\n").unwrap();
    let before = out(&top, &["rev-parse", "HEAD"]);
    let Rebase::Skipped(why) = rebase(&places, "demo", &top, "work").unwrap() else {
        panic!("the worktree has changes");
    };
    assert!(why.contains("changes not committed"), "{why}");
    assert_eq!(out(&top, &["rev-parse", "HEAD"]), before);
}

/// A worktree with a rebase open builds as it is.
#[test]
fn a_worktree_in_the_middle_of_an_operation_is_not_rebased() {
    let scratch = Scratch::new("app-build-rebase-operation");
    let (places, top) = branch_behind_the_base(&scratch, &[("a.txt", "a\n")]);
    let git_dir = out(&top, &["rev-parse", "--absolute-git-dir"]);
    std::fs::create_dir(Path::new(&git_dir).join("rebase-merge")).unwrap();
    let Rebase::Skipped(why) = rebase(&places, "demo", &top, "work").unwrap() else {
        panic!("a rebase is open");
    };
    assert!(why.contains("a rebase is in progress"), "{why}");
}

/// What `rebase` does with <reference> in a worktree whose branch is behind
/// the base.
fn rebase_of_other(reference: &str) -> Rebase {
    let scratch = Scratch::new(&format!(
        "app-build-rebase-refs-{}",
        reference.replace('/', "-")
    ));
    let (places, top) = branch_behind_the_base(&scratch, &[("a.txt", "a\n")]);
    git(&top, &["branch", "unchecked", "HEAD"]);
    rebase(&places, "demo", &top, reference).unwrap()
}

/// A branch no worktree has checked out builds as it is.
#[test]
fn a_branch_no_worktree_has_checked_out_is_not_rebased() {
    assert_eq!(rebase_of_other("unchecked"), Rebase::Untouched);
}

/// A remote ref builds as it is.
#[test]
fn origin_main_is_not_rebased() {
    assert_eq!(rebase_of_other("origin/main"), Rebase::Untouched);
}

/// HEAD, which is no branch name, builds as it is.
#[test]
fn head_is_not_rebased() {
    assert_eq!(rebase_of_other("HEAD"), Rebase::Untouched);
}

/// main builds as it is: no agent changes the person's checkout.
#[test]
fn main_is_not_rebased() {
    assert_eq!(rebase_of_other("main"), Rebase::Untouched);
}

/// A branch that a build of it holds the gate of is not rebased, so no build
/// runs in files that change under it.
#[test]
fn a_branch_that_a_build_holds_is_not_rebased() {
    let scratch = Scratch::new("app-build-rebase-held");
    let (tool, top) = demo_with_a_side(&scratch);
    land_on_main(&scratch, ".app-build", "step mac build ./b\n");
    git(&top, &["fetch", "-q", "origin"]);
    git(&top, &["switch", "-q", "-c", "work", "origin/main"]);
    commit(&top, "mine.txt", "mine\n");
    land_on_main(&scratch, "a.txt", "a\n");
    git(&top, &["fetch", "-q", "origin"]);
    let places = tool.places;
    crate::build_base::move_to_main(&places, "demo", &top).unwrap();
    let lanes = crate::app_config::config_in(&top, "work").unwrap().lanes;
    assert_eq!(lanes.len(), 1);
    let _held: Vec<_> = lanes
        .iter()
        .map(|lane| {
            crate::commit_gate::try_take(
                &places,
                "demo",
                *lane,
                crate::commit_gate::Of::Branch("work"),
                "a build",
            )
            .unwrap()
            .unwrap()
        })
        .collect();
    let before = out(&top, &["rev-parse", "HEAD"]);
    let Rebase::Skipped(why) = rebase(&places, "demo", &top, "work").unwrap() else {
        panic!("a build holds the branch");
    };
    assert!(why.contains("build of work runs"), "{why}");
    assert_eq!(out(&top, &["rev-parse", "HEAD"]), before);
}
