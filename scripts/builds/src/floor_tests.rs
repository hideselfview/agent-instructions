use super::*;
use crate::checkout::{Checkout, all_roots};
use crate::claim::write_claim;
use crate::lane::Lane;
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
    keep_floor(&tool, &roots, Run::Real, 0).unwrap();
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

/// A cleanup for a new app checkout's room deletes the idle folders of the
/// side worktrees until the volume has that room, though it is above the
/// floor and its margin.
#[test]
fn a_cleanup_for_a_checkouts_room_frees_more_than_the_target() {
    let scratch = Scratch::new("floor-room");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    // No volume is under a floor and margin of 0, and none has 1 EiB free.
    let tool = scratch.tool(0);
    let roots = all_roots(&tool.places).unwrap();
    let root = tool.places.root.join("demo");
    keep_floor(&tool, &roots, Run::Real, 0).unwrap();
    assert!(root.join("side-2/target/blob").exists());
    keep_floor(&tool, &roots, Run::Real, 1 << 50).unwrap();
    assert!(
        !root.join("side-2/target/blob").exists(),
        "the cleanup kept the idle folder short of the checkout's room"
    );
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
    keep_floor(&tool, &roots, Run::Dry, 0).unwrap();
    assert!(
        root.join("side-2/target/blob").exists(),
        "a dry run deleted a folder"
    );
    keep_floor(&tool, &roots, Run::Real, 0).unwrap();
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
fn an_app_checkout_keeps_warm_only_the_folders_its_lane_builds_into() {
    let scratch = Scratch::new("floor-lanes");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    repo(
        &main,
        "target 1G\nxcode 1G lane mac\ngradle 1G lane android\n",
    );
    std::fs::create_dir_all(tool.places.root.join("demo")).unwrap();
    for (side, lane) in [("app-1", Lane::MAC), ("app-2", Lane::ANDROID)] {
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
        std::fs::write(
            tool.places.app_checkouts_file("demo", lane),
            format!("{side}\n"),
        )
        .unwrap();
        let checkout = Checkout::find(&dir.display().to_string()).unwrap();
        crate::setup::setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
        for folder in ["target", "xcode", "gradle"] {
            let path = checkout.build_root(&tool.places).join(folder);
            fill(&path.join("blob"), 2048);
            age_all(&path, 2);
        }
    }
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Real, 0).unwrap();
    let root = tool.places.root.join("demo");
    for (side, own, other) in [("app-1", "xcode", "gradle"), ("app-2", "gradle", "xcode")] {
        assert!(
            root.join(side).join(own).join("blob").exists(),
            "{side}: its lane's folder was deleted"
        );
        assert!(
            root.join(side).join("target/blob").exists(),
            "{side}: the host folder was deleted"
        );
        assert!(
            !root.join(side).join(other).join("blob").exists(),
            "{side}: the other lane's idle folder was kept"
        );
    }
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
    keep_floor(&tool, &roots, Run::Real, 0).unwrap();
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

/// Two app checkouts of demo's mac lane on this Mac, app-1 used an hour
/// before app-2, each with 2 MiB in its lane's folder nothing wrote to for
/// two hours.
fn two_app_checkouts(scratch: &Scratch, tool: &Tool) {
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\nxcode 1G lane mac\n");
    std::fs::create_dir_all(tool.places.root.join("demo")).unwrap();
    std::fs::write(
        tool.places.app_checkouts_file("demo", Lane::MAC),
        "app-1\napp-2\n",
    )
    .unwrap();
    for (n, side) in ["app-1", "app-2"].into_iter().enumerate() {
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
        let checkout = Checkout::find(&dir.display().to_string()).unwrap();
        crate::setup::setup(tool, &crate::testing::no_ssh(), &checkout).unwrap();
        let xcode = checkout.build_root(&tool.places).join("xcode");
        fill(&xcode.join("blob"), 2048);
        age_all(&xcode, 2);
        let ended = tool.places.app_lock_ended_file("demo", Lane::MAC, side);
        std::fs::create_dir_all(ended.parent().unwrap()).unwrap();
        std::fs::write(
            &ended,
            format!("{}\n", tool.now - 48 * 3600 + n as i64 * 3600),
        )
        .unwrap();
    }
}

/// Under the floor, when every folder the floor deleted before is gone or
/// kept warm, prune deletes the shared caches nothing wrote to lately, never
/// sccache's, which counts its own files, then removes the app checkout no build used for longest, and keeps the lane's
/// last one, saying why.
#[test]
fn under_the_floor_prune_shrinks_the_caches_then_removes_an_app_checkout() {
    let scratch = Scratch::new("floor-capacity");
    let tool = scratch.tool(0);
    two_app_checkouts(&scratch, &tool);
    let caches = tool.places.caches();
    fill(&caches.join("gradle/files/blob"), 2048);
    fill(&caches.join("sccache/a/b/old"), 2048);
    age_all(&caches, 2);
    fill(&caches.join("sccache/a/c/new"), 64);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Real, 0).unwrap();
    assert!(
        !caches.join("gradle/files/blob").exists(),
        "an idle shared cache was kept"
    );
    assert!(
        caches.join("sccache/a/b/old").exists(),
        "the floor deleted sccache's output, which the server still counts"
    );
    assert!(caches.join("sccache/a/c/new").exists());
    assert_eq!(
        tool.places.app_checkouts_of("demo", Lane::MAC).unwrap(),
        ["app-2"],
        "the checkout no build used for longest goes, and the lane keeps its last"
    );
    assert!(!scratch.dir.join("demo-worktrees/app-1").exists());
    assert!(!tool.places.root.join("demo/app-1").exists());
    assert!(tool.places.root.join("demo/app-2/xcode/blob").exists());
}
