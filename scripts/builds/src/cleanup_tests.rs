use super::*;
use crate::checkout::Checkout;
use crate::testing::{Scratch, age_all, fill, git, repo};

/// The service manager's program for this OS as a stand-in that logs each
/// call to <log> and reports the job loaded and not running.
fn manager(scratch: &Scratch, log: &std::path::Path) {
    let name = match crate::host_platform::Os::here() {
        crate::host_platform::Os::Mac => "launchctl",
        crate::host_platform::Os::Linux => "systemctl",
    };
    scratch.stand_in(
        name,
        &format!(
            "echo \"$@\" >> {}\nprintf '\\tstate = not running\\nLoadState=loaded\\nSubState=dead\\nMainPID=0\\n'\n",
            log.display()
        ),
    );
}

/// demo's main, and a side worktree whose target folder holds 2 MiB nothing
/// wrote to for two hours.
fn idle_side(scratch: &Scratch, tool: &Tool) -> std::path::PathBuf {
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\n");
    let dir = scratch.dir.join("demo-worktrees/side-2");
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
    let target = checkout.build_root(&tool.places).join("target");
    fill(&target.join("blob"), 2048);
    age_all(&target, 2);
    target.join("blob")
}

#[test]
fn setup_under_the_floor_deletes_nothing_and_asks_the_service() {
    let scratch = Scratch::new("cleanup-setup");
    let tool = scratch.tool(0);
    let blob = idle_side(&scratch, &tool);
    let log = scratch.dir.join("manager.log");
    manager(&scratch, &log);
    // A floor past any disk, and a hard floor of 0.
    let tool = scratch.tool(1 << 30);
    let checkout = Checkout::find(
        &scratch
            .dir
            .join("demo-worktrees/side-2")
            .display()
            .to_string(),
    )
    .unwrap();
    crate::setup::setup_with(
        &tool,
        &crate::testing::no_ssh(),
        &checkout,
        crate::setup::Prepare::No,
    )
    .unwrap();
    assert!(blob.exists(), "setup deleted a file");
    let asked = std::fs::read_to_string(&log).unwrap();
    assert!(
        asked.contains("kickstart") || asked.contains("start"),
        "{asked}"
    );
}

#[test]
fn setup_under_the_hard_floor_fails_and_names_the_service() {
    let scratch = Scratch::new("cleanup-hard");
    let tool = scratch.tool(0);
    let blob = idle_side(&scratch, &tool);
    manager(&scratch, &scratch.dir.join("manager.log"));
    let mut tool = scratch.tool(1 << 30);
    tool.rules.hard_floor_kib = u64::MAX;
    let checkout = Checkout::find(
        &scratch
            .dir
            .join("demo-worktrees/side-2")
            .display()
            .to_string(),
    )
    .unwrap();
    let failed = crate::setup::setup_with(
        &tool,
        &crate::testing::no_ssh(),
        &checkout,
        crate::setup::Prepare::No,
    )
    .expect_err("setup went on under the hard floor")
    .text();
    assert!(failed.contains("hard floor"), "{failed}");
    assert!(failed.contains("cleanup service"), "{failed}");
    assert!(blob.exists(), "setup deleted a file");
}

#[test]
fn a_request_while_a_cleanup_runs_starts_nothing() {
    let scratch = Scratch::new("cleanup-busy-ask");
    let tool = scratch.tool(0);
    let log = scratch.dir.join("manager.log");
    manager(&scratch, &log);
    let running = hold(&tool.places).unwrap().expect("the lock is free");
    assert_eq!(
        ask(&tool, Request::default()).unwrap(),
        Asked::AlreadyRunning
    );
    drop(running);
    assert!(!log.exists(), "the manager was called");
}

#[test]
fn a_request_with_no_cleanup_running_starts_the_job() {
    let scratch = Scratch::new("cleanup-ask");
    let tool = scratch.tool(0);
    let log = scratch.dir.join("manager.log");
    manager(&scratch, &log);
    assert_eq!(ask(&tool, Request::default()).unwrap(), Asked::Started);
    assert!(std::fs::read_to_string(&log).unwrap().contains("start"));
}

#[test]
fn a_second_cleanup_exits_without_deleting_or_recording() {
    let scratch = Scratch::new("cleanup-twice");
    let tool = scratch.tool(0);
    let blob = idle_side(&scratch, &tool);
    let tool = scratch.tool(1 << 30);
    let running = hold(&tool.places).unwrap().expect("the lock is free");
    cmd_cleanup(
        &tool,
        &crate::args::Args::of(crate::command::Command::Cleanup, &[]).unwrap(),
    )
    .unwrap();
    drop(running);
    assert!(blob.exists(), "the second cleanup deleted");
    assert_eq!(last(&tool.places).unwrap(), None);
}

#[test]
fn a_cleanup_deletes_a_free_worktrees_folders_whole_and_records_what_it_did() {
    let scratch = Scratch::new("cleanup-run");
    let tool = scratch.tool(0);
    let blob = idle_side(&scratch, &tool);
    // Prune reads each side worktree's work against origin/main first.
    git(
        &scratch.dir.join("demo"),
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    let tool = scratch.tool(1 << 30);
    cmd_cleanup(
        &tool,
        &crate::args::Args::of(crate::command::Command::Cleanup, &[]).unwrap(),
    )
    .unwrap();
    assert!(!blob.exists(), "the idle folder was kept");
    let last = last(&tool.places).unwrap().expect("a record");
    assert!(last.folders >= 1, "{last:?}");
}

#[test]
fn a_worktree_whose_build_dirs_do_not_read_stops_no_cleanup() {
    let scratch = Scratch::new("cleanup-unreadable");
    let tool = scratch.tool(0);
    let pruned = idle_side(&scratch, &tool);
    let main = scratch.dir.join("demo");
    git(&main, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let old = scratch.dir.join("demo-worktrees/side-3");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &old.display().to_string(),
        ],
    );
    let checkout = Checkout::find(&old.display().to_string()).unwrap();
    crate::setup::setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
    let kept = checkout.build_root(&tool.places).join("target/blob");
    fill(&kept, 2048);
    age_all(&checkout.build_root(&tool.places).join("target"), 2);
    // A line that the format of the commit it came from allowed and this one
    // does not.
    std::fs::write(old.join(".build-dirs"), "target 1G app 1G\n").unwrap();
    let tool = scratch.tool(1 << 30);
    cmd_cleanup(
        &tool,
        &crate::args::Args::of(crate::command::Command::Cleanup, &[]).unwrap(),
    )
    .unwrap();
    assert!(
        last(&tool.places).unwrap().is_some(),
        "the cleanup did not finish"
    );
    assert!(kept.exists(), "the unreadable worktree's folder was pruned");
    assert!(!pruned.exists(), "the readable worktree's folder was kept");
    assert_eq!(
        left_alone(&tool.places).unwrap(),
        [checkout.build_root(&tool.places).display().to_string()]
    );
    assert!(state(&tool).contains("left the build folders of"));
}

#[test]
fn a_record_round_trips_and_a_damaged_one_is_an_error() {
    let scratch = Scratch::new("cleanup-record");
    let places = scratch.places();
    let done = Last {
        at: 5,
        seconds: 6,
        folders: 7,
        free_before_kib: 8,
        free_after_kib: 9,
    };
    std::fs::create_dir_all(places.daemon_dir()).unwrap();
    record(&places, &done).unwrap();
    assert_eq!(last(&places).unwrap(), Some(done));
    std::fs::write(places.cleanup_record(), "soon\n").unwrap();
    assert!(last(&places).unwrap_err().text().contains("cleanup-last"));
}
