use super::*;
use crate::checkout::{Checkout, all_roots};
use crate::claim::write_claim;
use crate::prune::Run;
use crate::testing::{Scratch, age_all, fill, git, repo};

/// main, a claimed side-1 and an unclaimed side-2, each with 2 MiB in a
/// target folder nothing wrote to for two hours.
fn three_checkouts(scratch: &Scratch, tool: &Tool) {
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\n");
    for side in ["side-1", "side-2"] {
        let dir = scratch.dir.join("demo-worktrees").join(side);
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &dir.display().to_string(),
            ],
        );
    }
    for top in [
        main.clone(),
        scratch.dir.join("demo-worktrees/side-1"),
        scratch.dir.join("demo-worktrees/side-2"),
    ] {
        let checkout = Checkout::find(&top.display().to_string()).unwrap();
        crate::setup::setup(tool, &crate::testing::no_ssh(), &checkout).unwrap();
        let target = checkout.build_root(&tool.places).join("target");
        fill(&target.join("blob"), 2048);
        age_all(&target, 2);
    }
    let side1 = Checkout::find(
        &scratch
            .dir
            .join("demo-worktrees/side-1")
            .display()
            .to_string(),
    )
    .unwrap();
    write_claim(&side1, "agent A", tool.now, None).unwrap();
}

#[test]
fn under_the_floor_whole_idle_folders_of_side_worktrees_go_but_main_stays() {
    let scratch = Scratch::new("floor");
    // Set up while the floor is out of the way, then raise it past any disk.
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Real).unwrap();
    let root = tool.places.root.join("demo");
    assert!(
        root.join("main/target/blob").exists(),
        "main's folder was deleted"
    );
    for side in ["side-1", "side-2"] {
        assert!(
            !root.join(side).join("target/blob").exists(),
            "the idle folder of {side} was kept"
        );
        assert!(
            root.join(side).join("target").is_dir(),
            "the deleted folder of {side} was not recreated"
        );
    }
}

/// A dry run deletes nothing, and a real run deletes the idle folders of the
/// side worktrees once the volume is under the target (the floor plus its
/// margin), though above the floor.
#[test]
fn a_cleanup_brings_the_volume_up_to_the_target_above_the_floor() {
    let scratch = Scratch::new("floor-target");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    // No volume is under a floor of 0, and none has 1 EiB free.
    let mut tool = scratch.tool(0);
    tool.rules.floor_margin_kib = 1 << 50;
    let roots = all_roots(&tool.places).unwrap();
    let root = tool.places.root.join("demo");
    keep_floor(&tool, &roots, Run::Dry).unwrap();
    assert!(
        root.join("side-2/target/blob").exists(),
        "a dry run deleted a folder"
    );
    keep_floor(&tool, &roots, Run::Real).unwrap();
    assert!(
        !root.join("side-2/target/blob").exists(),
        "the cleanup kept the idle folder under the target"
    );
    assert!(
        root.join("main/target/blob").exists(),
        "main's folder was deleted"
    );
}

#[test]
fn under_the_floor_a_job_worktree_goes_unless_a_job_claims_it() {
    let scratch = Scratch::new("floor-jobs");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\n");
    for name in ["remote-side-1", "remote-side-2"] {
        let dir = scratch.dir.join("demo-worktrees").join(name);
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &dir.display().to_string(),
            ],
        );
        let checkout = Checkout::find(&dir.display().to_string()).unwrap();
        crate::setup::setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
        let target = checkout.build_root(&tool.places).join("target");
        fill(&target.join("blob"), 2048);
        age_all(&target, 2);
    }
    // A job claims remote-side-2, as the claim script does.
    std::fs::create_dir(scratch.dir.join("demo-worktrees/remote-side-2.job")).unwrap();
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Real).unwrap();
    let root = tool.places.root.join("demo");
    assert!(
        !root.join("remote-side-1/target/blob").exists(),
        "the idle folder of a job worktree no job claims was kept"
    );
    assert!(
        root.join("remote-side-2/target/blob").exists(),
        "the folder of a job worktree a job claims was deleted"
    );
}

/// Under the floor, when every folder the floor deleted before is gone or
/// kept warm, the floor deletes the shared caches nothing wrote to lately,
/// never sccache's, which counts its own files.
#[test]
fn under_the_floor_the_idle_shared_caches_go_but_sccaches_stays() {
    let scratch = Scratch::new("floor-capacity");
    let tool = scratch.tool(0);
    repo(&scratch.dir.join("demo"), "target 1G\n");
    let caches = tool.places.caches();
    fill(&caches.join("gradle/files/blob"), 2048);
    fill(&caches.join("sccache/a/b/old"), 2048);
    age_all(&caches, 2);
    fill(&caches.join("sccache/a/c/new"), 64);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Real).unwrap();
    assert!(
        !caches.join("gradle/files/blob").exists(),
        "an idle shared cache was kept"
    );
    assert!(
        caches.join("sccache/a/b/old").exists(),
        "the floor deleted sccache's output, which the server still counts"
    );
    assert!(caches.join("sccache/a/c/new").exists());
}
