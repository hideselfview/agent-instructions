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

/// The cleanup deletes the output base of a checkout that is gone and of a
/// free worktree, and keeps that of a main checkout, of a folder inside one,
/// and of a worktree with a claim or work origin/main lacks.
#[test]
fn picks_the_output_bases_of_gone_checkouts_and_free_worktrees() {
    let scratch = crate::testing::Scratch::new("bazel-outputs-finished");
    let tool = scratch.tool(0);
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
    let worktree = |name: &str| {
        let top = scratch.dir.join("demo-worktrees").join(name);
        git(
            &main,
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
    };
    let free = worktree("side-1");
    let claimed = worktree("side-2");
    let ahead = worktree("side-3");
    let dirty = worktree("side-4");
    let checkout = crate::checkout::Checkout::at(&claimed).unwrap().unwrap();
    std::fs::write(checkout.claim_file(), "agent\t2026-01-01 10:00\n").unwrap();
    git(&ahead, &["commit", "-q", "--allow-empty", "-m", "unlanded"]);
    std::fs::write(dirty.join("new"), "work").unwrap();
    std::fs::create_dir_all(main.join("target/head")).unwrap();

    let retiring = Retiring::read(&tool, &[]).unwrap();
    let picked = |top: &Path| finished(&retiring, top).unwrap();
    assert_eq!(picked(&scratch.dir.join("gone")), Some(Finished::Gone));
    assert!(matches!(picked(&free), Some(Finished::Free(_))));
    for kept in [&claimed, &ahead, &dirty, &main, &main.join("target/head")] {
        assert_eq!(picked(kept), None, "{}", kept.display());
    }
}
