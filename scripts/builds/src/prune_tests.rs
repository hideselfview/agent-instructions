use super::*;
use crate::testing::{Scratch, age, age_all, fill};

#[test]
fn test_temps_go_after_a_day_and_scratch_entries_after_three() {
    let scratch = Scratch::new("prune-ages");
    let mut tool = scratch.tool(0);
    let tmpdir = scratch.dir.join("T");
    tool.places.tmpdir = Some(tmpdir.clone());
    for (name, hours) in [
        (".tmpOld", 25),
        (".tmpNew", 23),
        ("TemporaryDirectory.Old", 25),
        ("TemporaryDirectory.New", 23),
        ("other", 48),
    ] {
        fill(&tmpdir.join(name).join("f"), 1);
        age(&tmpdir.join(name), hours);
    }
    let pad = tool
        .places
        .scratch_base()
        .join("project/session/scratchpad");
    for (name, hours) in [("old", 73), ("new", 71)] {
        fill(&pad.join(name), 1);
        age(&pad.join(name), hours);
    }
    prune_test_temps(&tool, Run::Real).unwrap();
    prune_scratchpads(&tool, Run::Real).unwrap();
    assert!(
        !tmpdir.join(".tmpOld").exists(),
        "a test temp folder a day old was kept"
    );
    assert!(
        !tmpdir.join("TemporaryDirectory.Old").exists(),
        "a Swift tool's temporary folder a day old was kept"
    );
    assert!(
        tmpdir.join(".tmpNew").exists()
            && tmpdir.join("TemporaryDirectory.New").exists()
            && tmpdir.join("other").exists()
    );
    assert!(
        !pad.join("old").exists(),
        "a scratch entry three days old was kept"
    );
    assert!(pad.join("new").exists());
}

#[test]
fn a_scratch_entry_goes_only_when_its_session_ended_and_nothing_inside_changed_for_three_days() {
    let scratch = Scratch::new("prune-scratch");
    let tool = scratch.tool(0);
    let ended = tool.places.scratch_base().join("project/ended/scratchpad");
    let running = tool
        .places
        .scratch_base()
        .join("project/running/scratchpad");
    // A copy refreshed in place: the folder's own time is old, a file inside is new.
    fill(&ended.join("refreshed/inner/f"), 1);
    age_all(&ended.join("refreshed"), 80);
    age(&ended.join("refreshed"), 80);
    fill(&ended.join("refreshed/inner/g"), 1);
    age(&ended.join("refreshed/inner"), 80);
    age(&ended.join("refreshed"), 80);
    fill(&ended.join("idle/f"), 1);
    age_all(&ended.join("idle"), 80);
    age(&ended.join("idle"), 80);
    fill(&running.join("idle/f"), 1);
    age_all(&running.join("idle"), 80);
    age(&running.join("idle"), 80);
    crate::testing::running_session(&tool.places, "running");
    prune_scratchpads(&tool, Run::Real).unwrap();
    assert!(
        !ended.join("idle").exists(),
        "an ended session's entry idle three days was kept"
    );
    assert!(
        ended.join("refreshed").exists(),
        "an entry written inside lately was deleted"
    );
    assert!(
        running.join("idle").exists(),
        "a running session's entry was deleted"
    );
}

/// A dry `builds prune` runs each host's own prune dry, and a host that does
/// not answer or whose prune fails leaves the rest to run.
#[test]
fn a_prune_runs_each_hosts_own_prune_dry_when_it_is_dry() {
    let scratch = Scratch::new("prune-hosts");
    let places = scratch.places();
    let home = scratch.dir.join("remote-home");
    let ssh = crate::host::tests::fake_ssh(&scratch, &home);
    crate::testing::host_builds(
        &home,
        r#"echo "builds $*" >> "$HOME/runs.txt"
echo "builds: deleted a folder" >&2"#,
    );
    std::fs::write(
        crate::host::hosts_file(&places),
        "gone unreachable 4\nm1 user@m1 10\n",
    )
    .unwrap();
    prune_hosts(&places, &ssh, Run::Dry).unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join("runs.txt")).unwrap(),
        "builds prune --dry-run\n"
    );
    crate::testing::host_builds(&home, "echo 'builds: another prune runs' >&2; exit 1");
    prune_hosts(&places, &ssh, Run::Real).unwrap();
}

/// A repo `demo` whose main checkout and side worktree side-1 each commit a
/// Cargo.lock pinning one git commit (main <main_sha>, side-1 <side_sha>),
/// and a checkout in cargo's home for each commit. Returns both checkouts,
/// and the side worktree.
fn two_pinning_checkouts(
    scratch: &Scratch,
    tool: &Tool,
    main_sha: &str,
    side_sha: &str,
) -> (Vec<Checkout>, Checkout) {
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main);
    let side = scratch.dir.join("demo-worktrees/side-1");
    crate::testing::git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &side.display().to_string(),
        ],
    );
    let lock = |sha: &str| {
        format!("[[package]]\nname = \"dep\"\nsource = \"git+https://example.com/dep#{sha}\"\n")
    };
    let mut checkouts = Vec::new();
    for (top, sha) in [(&main, main_sha), (&side, side_sha)] {
        std::fs::write(top.join("Cargo.lock"), lock(sha)).unwrap();
        crate::testing::git(top, &["add", "Cargo.lock"]);
        let checkout = Checkout::find(&top.display().to_string()).unwrap();
        checkouts.push(checkout);
        fill(
            &tool
                .places
                .cargo_home
                .join("git/checkouts/dep-1/")
                .join(&sha[..7])
                .join("f"),
            1,
        );
    }
    (
        checkouts,
        Checkout::find(&side.display().to_string()).unwrap(),
    )
}

/// Another builds process removes a worktree while a cleanup runs (a
/// host's app checkout that no build used for an hour, a retired side
/// worktree): git deletes the worktree's folder, its `.git` among the files,
/// among them. A worktree that stopped being a checkout after the cleanup
/// listed it pins nothing, and the cleanup goes on.
#[test]
fn a_checkout_removed_after_the_listing_pins_nothing() {
    let scratch = Scratch::new("prune-cargo-git-gone");
    let tool = scratch.tool(0);
    let main_sha = "a".repeat(40);
    let side_sha = "b".repeat(40);
    let (checkouts, side) = two_pinning_checkouts(&scratch, &tool, &main_sha, &side_sha);
    std::fs::remove_file(side.top.join(".git")).unwrap();
    prune_cargo_git(&tool, &checkouts, Run::Real).unwrap();
    let checkouts = tool.places.cargo_home.join("git/checkouts/dep-1");
    assert!(
        checkouts.join(&main_sha[..7]).exists(),
        "the checkout main's Cargo.lock pins was deleted"
    );
    assert!(
        !checkouts.join(&side_sha[..7]).exists(),
        "the removed worktree's Cargo.lock still pinned its checkout"
    );
}

/// A checkout that is still one, but whose files git cannot list, fails the
/// prune: builds cannot tell what it pins.
#[test]
fn a_live_checkout_git_cannot_list_fails_the_prune() {
    let scratch = Scratch::new("prune-cargo-git-broken");
    let tool = scratch.tool(0);
    let main_sha = "a".repeat(40);
    let side_sha = "b".repeat(40);
    let (checkouts, side) = two_pinning_checkouts(&scratch, &tool, &main_sha, &side_sha);
    std::fs::write(side.git_dir.join("index"), "not an index").unwrap();
    let error = prune_cargo_git(&tool, &checkouts, Run::Real)
        .unwrap_err()
        .text();
    assert!(error.contains("list Cargo.lock files"), "{error}");
    let checkouts = tool.places.cargo_home.join("git/checkouts/dep-1");
    assert!(checkouts.join(&side_sha[..7]).exists());
}

/// Registers the agents "a1" and the session's main agent in <session>.
fn register_agents(tool: &Tool, session: &str) {
    crate::ack::agent::register(&tool.places, session, session).unwrap();
    crate::ack::agent::register(&tool.places, session, "a1").unwrap();
}

#[test]
fn the_folder_of_an_ended_session_goes_and_a_running_sessions_stays() {
    use crate::ack::agent::{dir, is_registered};
    let scratch = Scratch::new("prune-agents");
    let tool = scratch.tool(0);
    register_agents(&tool, "running");
    register_agents(&tool, "ended");
    for session in ["running", "ended"] {
        age(&dir(&tool.places).unwrap().join(session), 1);
    }
    crate::testing::running_session(&tool.places, "running");
    // A run that writes nothing.
    prune_agents(&tool, Run::Dry).unwrap();
    assert!(is_registered(&tool.places, "ended", "a1").unwrap());
    prune_agents(&tool, Run::Real).unwrap();
    assert!(!dir(&tool.places).unwrap().join("ended").exists());
    assert!(is_registered(&tool.places, "running", "a1").unwrap());
    assert!(is_registered(&tool.places, "running", "running").unwrap());
}

/// When builds cannot read Claude Code's record of its sessions, it cannot
/// tell which sessions run, so it deletes none.
#[test]
fn a_record_of_sessions_builds_cannot_read_deletes_no_registration() {
    let scratch = Scratch::new("prune-agents-unreadable");
    let tool = scratch.tool(0);
    register_agents(&tool, "ended");
    age(
        &crate::ack::agent::dir(&tool.places).unwrap().join("ended"),
        1,
    );
    let sessions = tool.places.claude_sessions();
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(sessions.join("1.json"), "not json").unwrap();
    prune_agents(&tool, Run::Real).unwrap();
    assert!(crate::ack::agent::is_registered(&tool.places, "ended", "a1").unwrap());
}
