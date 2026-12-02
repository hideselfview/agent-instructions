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
fn under_the_floor_only_an_unclaimed_side_worktree_goes() {
    let scratch = Scratch::new("floor");
    // Set up while the floor is out of the way, then raise it past any disk.
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Pruner::Setup, Run::Real).unwrap();
    let root = tool.places.root.join("demo");
    assert!(
        root.join("main/target/blob").exists(),
        "main's folder was deleted"
    );
    assert!(
        root.join("side-1/target/blob").exists(),
        "a claimed worktree's folder was deleted"
    );
    assert!(
        !root.join("side-2/target/blob").exists(),
        "the idle unclaimed folder was kept"
    );
    assert!(
        root.join("side-2/target").is_dir(),
        "the deleted folder was not recreated"
    );
}

/// Above the floor but under the target (the floor plus its margin), setup
/// deletes nothing, and prune deletes the idle folders of unclaimed
/// worktrees, as it does under the floor.
#[test]
fn prune_brings_the_volume_up_to_the_target_above_the_floor() {
    let scratch = Scratch::new("floor-target");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    // No volume is under a floor of 0, and none has 1 EiB free.
    let mut tool = scratch.tool(0);
    tool.rules.floor_margin_kib = 1 << 50;
    let roots = all_roots(&tool.places).unwrap();
    let root = tool.places.root.join("demo");
    keep_floor(&tool, &roots, Pruner::Setup, Run::Real).unwrap();
    assert!(
        root.join("side-2/target/blob").exists(),
        "setup deleted a folder above the floor"
    );
    // Prune reads each side worktree's work against origin/main first.
    git(
        &scratch.dir.join("demo"),
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    crate::prune::cmd_prune(
        &tool,
        &crate::args::Args::of(crate::command::Command::Prune, &["--dry-run".to_string()]).unwrap(),
    )
    .unwrap();
    assert!(
        root.join("side-2/target/blob").exists(),
        "a dry run deleted a folder"
    );
    crate::prune::cmd_prune(
        &tool,
        &crate::args::Args::of(crate::command::Command::Prune, &[]).unwrap(),
    )
    .unwrap();
    assert!(
        !root.join("side-2/target/blob").exists(),
        "prune kept the idle unclaimed folder under the target"
    );
    assert!(
        root.join("main/target/blob").exists(),
        "main's folder was deleted"
    );
    assert!(
        root.join("side-1/target/blob").exists(),
        "a claimed worktree's folder was deleted"
    );
}

#[test]
fn under_the_hard_floor_the_build_stops() {
    let scratch = Scratch::new("hard-floor");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let mut tool = scratch.tool(1 << 30);
    tool.rules.hard_floor_kib = u64::MAX;
    let roots = all_roots(&tool.places).unwrap();
    assert!(matches!(
        keep_floor(&tool, &roots, Pruner::Setup, Run::Real),
        Err(Fail::Exit(1))
    ));
}

/// An incremental folder in <profile>, with a file in a session folder as
/// rustc lays it out, nothing written in it for <hours> (0: just written).
fn increment(profile: &std::path::Path, name: &str, hours: u64) -> std::path::PathBuf {
    std::fs::create_dir_all(profile.join(".fingerprint")).unwrap();
    let dir = profile.join("incremental").join(name);
    fill(&dir.join("s-1/query-cache.bin"), 64);
    if hours > 0 {
        age_all(&dir, hours);
    }
    dir
}

#[test]
fn under_the_floor_idle_incremental_folders_go_in_every_checkout() {
    let scratch = Scratch::new("floor-incremental");
    scratch.with_lsof();
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let root = tool.places.root.join("demo");
    let claimed = root.join("side-1/target/debug");
    let idle = increment(&claimed, "idle-1a2b", 2);
    let fresh = increment(&claimed, "fresh-3c4d", 0);
    let held = increment(&claimed, "held-5e6f", 2);
    let main_idle = increment(&root.join("main/target/debug"), "idle-7a8b", 2);
    // A build holds the release profile's cargo lock, as cargo does for a
    // whole build.
    let locked_profile = root.join("side-1/target/release");
    let locked = increment(&locked_profile, "locked-9c0d", 2);
    let lock = locked_profile.join(".cargo-lock");
    std::fs::write(&lock, "").unwrap();
    let mut build = std::process::Command::new("lockf")
        .arg("-k")
        .arg(&lock)
        .args(["sh", "-c", "echo held; exec sleep 60"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(build.stdout.take().unwrap()),
        &mut said,
    )
    .unwrap();
    assert_eq!(said, "held\n");
    let mut sleeper = std::process::Command::new("sleep")
        .arg("60")
        .current_dir(held.join("s-1"))
        .spawn()
        .unwrap();

    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    let kept = keep_floor(&tool, &roots, Pruner::Setup, Run::Real);
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    build.kill().unwrap();
    build.wait().unwrap();
    kept.unwrap();
    assert!(
        !idle.exists(),
        "a claimed worktree's idle incremental folder was kept"
    );
    assert!(
        !main_idle.exists(),
        "main's idle incremental folder was kept"
    );
    assert!(
        fresh.exists(),
        "an incremental folder written just now was deleted"
    );
    assert!(
        held.exists(),
        "an incremental folder a process works in was deleted"
    );
    assert!(
        locked.exists(),
        "an incremental folder whose profile a build holds was deleted"
    );
    assert!(
        root.join("side-1/target/blob").exists(),
        "a claimed worktree's folder was deleted"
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
    keep_floor(&tool, &roots, Pruner::Setup, Run::Real).unwrap();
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
    keep_floor(&tool, &roots, Pruner::Setup, Run::Real).unwrap();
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
        std::fs::write(&ended, format!("{}\n", tool.now - 7200 + n as i64 * 3600)).unwrap();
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
    keep_floor(&tool, &roots, Pruner::Prune, Run::Real).unwrap();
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

/// Setup never removes an app checkout: only prune takes lane capacity away.
#[test]
fn setup_under_the_floor_keeps_every_app_checkout() {
    let scratch = Scratch::new("floor-capacity-setup");
    let tool = scratch.tool(0);
    two_app_checkouts(&scratch, &tool);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Pruner::Setup, Run::Real).unwrap();
    assert_eq!(
        tool.places.app_checkouts_of("demo", Lane::MAC).unwrap(),
        ["app-1", "app-2"]
    );
}

/// Makes the copy <hash> of a crate `dep` in <profile>, whose fingerprint
/// record says it has features x, last used <hours> hours ago.
fn copy_used(profile: &std::path::Path, hash: &str, hours: u64) -> std::path::PathBuf {
    let folder = profile.join("build/dep").join(hash);
    std::fs::create_dir_all(folder.join("fingerprint")).unwrap();
    std::fs::write(folder.join("fingerprint/lib-dep"), "0000000000000000").unwrap();
    std::fs::write(
        folder.join("fingerprint/lib-dep.json"),
        "{\"rustc\": 1, \"features\": \"x\"}",
    )
    .unwrap();
    fill(&folder.join(format!("out/libdep-{hash}.rlib")), 64);
    age_all(&folder, hours);
    folder
}

#[test]
fn under_the_floor_older_build_copies_go_in_a_claimed_worktree_but_the_newest_two_stay() {
    let scratch = Scratch::new("floor-surplus");
    scratch.with_lsof();
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let claimed = tool.places.root.join("demo/side-1/target/debug");
    let copies: Vec<_> = [("a", 10), ("b", 9), ("c", 5), ("d", 1)]
        .iter()
        .map(|(hash, hours)| copy_used(&claimed, &hash.repeat(16), *hours))
        .collect();
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Pruner::Setup, Run::Real).unwrap();
    assert!(
        !copies[0].exists() && !copies[1].exists(),
        "a claimed worktree kept the older build copies"
    );
    assert!(
        copies[2].exists() && copies[3].exists(),
        "the floor deleted one of the two newest copies"
    );
    assert!(
        tool.places.root.join("demo/side-1/target/blob").exists(),
        "a claimed worktree's folder was deleted"
    );
}

#[test]
fn an_app_checkout_keeps_one_copy_of_each_product_in_its_lanes_folders_but_another_checkout_keeps_both()
 {
    let scratch = Scratch::new("app-one-copy");
    scratch.with_lsof();
    let tool = scratch.tool(0);
    two_app_checkouts(&scratch, &tool);
    let app = Checkout::find(
        &scratch
            .dir
            .join("demo-worktrees/app-1")
            .display()
            .to_string(),
    )
    .unwrap();
    let main = Checkout::find(&scratch.dir.join("demo").display().to_string()).unwrap();
    let mut folders = Vec::new();
    for checkout in [&app, &main] {
        let profile = checkout.build_root(&tool.places).join("target/debug");
        folders.push((
            copy_used(&profile, &"a".repeat(16), 4),
            copy_used(&profile, &"b".repeat(16), 1),
        ));
    }
    for checkout in [&app, &main] {
        crate::prune::prune_root(
            &tool,
            &checkout.build_root(&tool.places),
            checkout,
            Run::Real,
            0,
            0,
            Pruner::Prune,
        )
        .unwrap();
    }
    let (older, newer) = &folders[0];
    assert!(
        !older.exists(),
        "an app checkout kept an older copy of a product"
    );
    assert!(newer.exists(), "an app checkout lost its newest copy");
    let (older, newer) = &folders[1];
    assert!(
        older.exists() && newer.exists(),
        "main's older copy went, though no build used it for under 3 days"
    );
}
