use super::*;
use crate::testing::{Scratch, repo};
use std::os::unix::fs::PermissionsExt;

fn mode(path: &Path, bits: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
}

/// What reading the build roots says while <path> has no permissions, with
/// the permissions restored after.
fn roots_while_closed(tool: &crate::tool::Tool, path: &Path) -> String {
    mode(path, 0o000);
    let roots = tool.roots();
    mode(path, 0o755);
    match roots {
        Err(error) => error.text(),
        Ok(_) => panic!(
            "reading the roots did not fail while {} was closed",
            path.display()
        ),
    }
}

/// A claimed worktree whose git dir (which holds its claim) git cannot open is
/// not a gone checkout: `tool.roots()`, which `builds fix` and the volume
/// floor read, fails and names the worktree. A gone root's build folders are
/// what the floor deletes.
#[test]
fn a_worktree_whose_git_dir_git_cannot_open_fails_the_read_of_the_roots() {
    let scratch = Scratch::new("checkout-unreadable-git-dir");
    let (tool, top) = crate::testing::demo_with_a_side(&scratch);
    let text = roots_while_closed(&tool, &scratch.dir.join("demo/.git/worktrees/side-1"));
    assert!(text.contains(&top.display().to_string()), "{text}");
}

/// A worktree folder that cannot be searched is not a gone checkout either.
#[test]
fn a_worktree_folder_that_cannot_be_searched_fails_the_read_of_the_roots() {
    let scratch = Scratch::new("checkout-unsearchable-folder");
    let (tool, top) = crate::testing::demo_with_a_side(&scratch);
    let text = roots_while_closed(&tool, &top);
    assert!(text.contains(&top.display().to_string()), "{text}");
}

/// A worktree inside main's folder whose git dir is gone is a gone checkout:
/// its own `.git` file decides, not main's `.git` above it.
#[test]
fn a_nested_worktree_whose_git_dir_is_gone_is_not_a_checkout() {
    let scratch = Scratch::new("checkout-nested-gone");
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\n");
    let nested = main.join(".claude/worktrees/one");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(
        nested.join(".git"),
        format!("gitdir: {}/.git/worktrees/one\n", main.display()),
    )
    .unwrap();
    assert!(Checkout::at(&nested).unwrap().is_none());
}

/// The listing has every worktree of every repo of every project, with no
/// build folder anywhere: each repo's main checkout first. A repo with no main
/// checkout on this Mac, a worktree whose folder is gone and a folder in main
/// whose `.git` file is gone are left out.
#[test]
fn the_projects_worktrees_are_listed_from_git() {
    let scratch = Scratch::new("checkout-listing");
    let places = scratch.places();
    let dev = places.home.join("dev");
    let add = |main: &Path, top: &Path| {
        let top = top.display().to_string();
        crate::testing::git(main, &["worktree", "add", "-q", "--detach", &top]);
    };
    let (app, tools) = (dev.join("app"), dev.join("tools"));
    repo(&app, "target 1G\n");
    repo(&tools, "target 1G\n");
    let side = dev.join("app-worktrees/side-1");
    add(&app, &side);
    add(&app, &dev.join("elsewhere/gone"));
    std::fs::remove_dir_all(dev.join("elsewhere/gone")).unwrap();
    // Its folder reads as main once its `.git` file is gone.
    let nested = app.join("nested");
    add(&app, &nested);
    std::fs::remove_file(nested.join(".git")).unwrap();
    let outside = dev.join("other/scratch-tree");
    add(&tools, &outside);
    crate::lists::fixtures::make_store_named(&places, "one", &["app", "absent"]);
    crate::lists::fixtures::make_store_named(&places, "two", &["tools", "app"]);
    let listed: Vec<(String, String, PathBuf)> = project_checkouts(&places)
        .unwrap()
        .into_iter()
        .map(|checkout| (checkout.repo(), checkout.name(), checkout.top))
        .collect();
    let real = |path: &Path| std::fs::canonicalize(path).unwrap();
    let entry = |repo: &str, name: &str, top: &Path| (repo.into(), name.into(), real(top));
    assert_eq!(
        listed,
        [
            entry("app", "main", &app),
            entry("app", "side-1", &side),
            entry("tools", "main", &tools),
            entry("tools", "scratch-tree", &outside),
        ]
    );
}
