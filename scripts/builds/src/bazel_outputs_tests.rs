use super::*;
use crate::testing::git;

/// Makes an output base in <root> for the checkout <checkout>.
fn base(root: &Path, name: &str, checkout: &Path) -> PathBuf {
    let path = root.join(name);
    std::fs::create_dir_all(path.join("execroot")).unwrap();
    std::fs::write(path.join(MARKER), format!("{}", checkout.display())).unwrap();
    path
}

/// The output bases are the folders with a marker, each naming its
/// checkout; Bazel's install folder and a stray file are none.
#[test]
fn lists_the_folders_that_name_a_checkout() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-list");
    let root = scratch.dir.join("root");
    let live = scratch.dir.join("live");
    std::fs::create_dir_all(&live).unwrap();
    let gone_top = scratch.dir.join("gone");
    let kept = base(&root, "a", &live);
    let dropped = base(&root, "b", &gone_top);
    std::fs::create_dir_all(root.join("install/abc")).unwrap();
    std::fs::write(root.join("stray"), "").unwrap();
    let bases = list_in(&root).unwrap();
    assert_eq!(
        bases,
        [
            OutputBase {
                path: kept.clone(),
                checkout: live.clone()
            },
            OutputBase {
                path: dropped.clone(),
                checkout: gone_top.clone()
            }
        ]
    );
    assert!(list_in(&scratch.dir.join("none")).unwrap().is_empty());
}

/// A repo `demo` pushed to a bare origin, whose main checkout it returns.
fn pushed(scratch: &crate::testing::Scratch) -> PathBuf {
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "");
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", &origin.display().to_string()],
    );
    git(
        &main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&main, &["push", "-q", "origin", "main"]);
    main
}

/// A worktree of <main> at <top>, detached at origin/main.
fn worktree(main: &Path, top: PathBuf) -> PathBuf {
    git(
        main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &top.display().to_string(),
            "origin/main",
        ],
    );
    top
}

/// A side worktree of <main>.
fn side(scratch: &crate::testing::Scratch, main: &Path) -> PathBuf {
    worktree(main, scratch.dir.join("demo-worktrees/side-1"))
}

/// What the cleanup picks of the checkout at <top>.
fn picked(scratch: &crate::testing::Scratch, top: &Path) -> Option<Finished> {
    let retiring = Retiring::read(&scratch.tool(0), &[]).unwrap();
    finished(&retiring, top).unwrap()
}

#[test]
fn picks_the_output_base_of_a_gone_checkout() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-gone");
    let gone = scratch.dir.join("gone");
    assert_eq!(picked(&scratch, &gone), Some(Finished::Gone));
}

#[test]
fn picks_the_output_base_of_a_free_side_worktree() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-free");
    let top = side(&scratch, &pushed(&scratch));
    assert!(matches!(picked(&scratch, &top), Some(Finished::Free(_))));
}

#[test]
fn keeps_the_output_base_of_a_claimed_worktree() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-claimed");
    let top = side(&scratch, &pushed(&scratch));
    let checkout = crate::checkout::Checkout::at(&top).unwrap().unwrap();
    std::fs::write(checkout.claim_file(), "agent\t2026-01-01 10:00\n").unwrap();
    assert_eq!(picked(&scratch, &top), None);
}

#[test]
fn keeps_the_output_base_of_a_worktree_with_an_unlanded_commit() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-ahead");
    let top = side(&scratch, &pushed(&scratch));
    git(&top, &["commit", "-q", "--allow-empty", "-m", "unlanded"]);
    assert_eq!(picked(&scratch, &top), None);
}

#[test]
fn keeps_the_output_base_of_a_dirty_worktree() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-dirty");
    let top = side(&scratch, &pushed(&scratch));
    std::fs::write(top.join("new"), "work").unwrap();
    assert_eq!(picked(&scratch, &top), None);
}

#[test]
fn keeps_the_output_base_of_a_worktree_builds_does_not_manage() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-other");
    let main = pushed(&scratch);
    let top = worktree(&main, scratch.dir.join("demo-worktrees/mac-1"));
    assert_eq!(picked(&scratch, &top), None);
}

#[test]
fn keeps_the_output_base_of_a_main_checkout() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-main");
    let main = pushed(&scratch);
    assert_eq!(picked(&scratch, &main), None);
}

#[test]
fn keeps_the_output_base_of_a_folder_inside_a_checkout() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-inside");
    let top = side(&scratch, &pushed(&scratch));
    std::fs::create_dir_all(top.join("target/head")).unwrap();
    assert_eq!(picked(&scratch, &top.join("target/head")), None);
}
