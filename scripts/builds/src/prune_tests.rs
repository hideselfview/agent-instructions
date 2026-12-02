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

/// A side worktree, whose builds run without incremental compilation, keeps
/// the incremental folders a lint wrapper writes until nothing wrote them for
/// the rules' idle hours, as main does.
#[test]
fn a_side_worktree_keeps_its_incremental_folders_for_the_idle_hours() {
    let scratch = Scratch::new("prune-incremental");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\n");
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
    let checkout = Checkout::find(&side.display().to_string()).unwrap();
    crate::setup::setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
    let profile = checkout.build_root(&tool.places).join("target/debug");
    std::fs::create_dir_all(profile.join(".fingerprint")).unwrap();
    let increment = |name: &str, hours: u64| {
        let dir = profile.join("incremental").join(name);
        fill(&dir.join("s-1/query-cache.bin"), 64);
        age_all(&dir, hours);
        dir
    };
    let recent = increment("linted-1a2b", 1);
    let idle = increment("linted-3c4d", tool.rules.incremental_hours + 1);
    prune_after_build(&tool, &checkout).unwrap();
    assert!(
        recent.exists(),
        "pruning deleted an incremental folder written an hour ago"
    );
    assert!(!idle.exists(), "pruning kept an idle incremental folder");
}

/// A side worktree's build copies of one crate, as many as feature and
/// dependency changes made in three days, shrink to the two newest once the
/// older ones sit idle for the copies' idle hours, whatever the days rule says.
#[test]
fn a_side_worktree_keeps_its_two_newest_build_copies_of_a_crate() {
    let scratch = Scratch::new("prune-side-copies");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\n");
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
    let checkout = Checkout::find(&side.display().to_string()).unwrap();
    crate::setup::setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
    let profile = checkout.build_root(&tool.places).join("target/debug");
    let copies: Vec<_> = [("a", 10), ("b", 9), ("c", 5), ("d", 1)]
        .iter()
        .map(|(hash, hours)| {
            let hash = hash.repeat(16);
            let folder = profile.join("build/dep").join(&hash);
            std::fs::create_dir_all(folder.join("fingerprint")).unwrap();
            std::fs::write(folder.join("fingerprint/lib-dep"), "0000000000000000").unwrap();
            std::fs::write(
                folder.join("fingerprint/lib-dep.json"),
                "{\"rustc\": 1, \"features\": \"x\"}",
            )
            .unwrap();
            fill(&folder.join(format!("out/libdep-{hash}.rlib")), 64);
            age_all(&folder, *hours);
            folder
        })
        .collect();
    prune_after_build(&tool, &checkout).unwrap();
    assert!(
        !copies[0].exists() && !copies[1].exists(),
        "a side worktree kept the older idle copies"
    );
    assert!(
        copies[2].exists() && copies[3].exists(),
        "a side worktree lost one of its two newest copies"
    );
}

/// Pruning deletes an installed tool's version once no live checkout's file
/// names it. It keeps the version that the file of a checkout without the
/// `installed` line names, and an install that a script is still writing.
#[test]
fn pruning_deletes_an_installed_version_once_no_checkout_names_it() {
    let scratch = Scratch::new("prune-installed");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\ninstalled checker scripts/checker.sh\n");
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
    for top in [&main, &side] {
        crate::setup::setup(
            &tool,
            &crate::testing::no_ssh(),
            &Checkout::find(&top.display().to_string()).unwrap(),
        )
        .unwrap();
    }
    std::fs::write(side.join(".build-dirs"), "target 1G\n").unwrap();
    for (top, version) in [(&main, "aaa111"), (&side, "ddd444")] {
        std::fs::create_dir_all(top.join("scripts")).unwrap();
        std::fs::write(
            top.join("scripts/checker.sh"),
            format!("checker_revision=\"{version}\"\n"),
        )
        .unwrap();
    }
    let folder = tool.places.cache_home.join("checker");
    for name in ["aaa111", "ccc333", "ddd444", ".install.x"] {
        fill(&folder.join(name), 1);
    }
    let roots = tool.roots().unwrap();
    prune_installed(&tool, &roots, Run::Dry).unwrap();
    assert!(
        folder.join("ccc333").exists(),
        "a dry run of pruning deleted a version"
    );
    prune_installed(&tool, &roots, Run::Real).unwrap();
    assert!(
        !folder.join("ccc333").exists(),
        "pruning kept a version no checkout names"
    );
    assert!(
        folder.join("aaa111").exists(),
        "pruning deleted the version that main's file names"
    );
    assert!(
        folder.join("ddd444").exists(),
        "pruning deleted the version that a checkout without the installed line names"
    );
    assert!(
        folder.join(".install.x").exists(),
        "pruning deleted an install that a script is still writing"
    );
    for top in [&main, &side] {
        std::fs::remove_file(top.join("scripts/checker.sh")).unwrap();
    }
    prune_installed(&tool, &roots, Run::Real).unwrap();
    assert!(
        folder.join("aaa111").exists() && folder.join("ddd444").exists(),
        "with no file to read, pruning deleted a version"
    );
}

/// Pruning that can't list a tool's folder deletes nothing in it and lets the
/// build go on.
#[test]
fn pruning_deletes_nothing_in_a_folder_it_cannot_list() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new("prune-installed-unlisted");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\ninstalled checker scripts/checker.sh\n");
    crate::setup::setup(
        &tool,
        &crate::testing::no_ssh(),
        &Checkout::find(&main.display().to_string()).unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(main.join("scripts")).unwrap();
    std::fs::write(
        main.join("scripts/checker.sh"),
        "checker_revision=\"aaa111\"\n",
    )
    .unwrap();
    let folder = tool.places.cache_home.join("checker");
    fill(&folder.join("ccc333"), 1);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o000)).unwrap();
    let pruned = prune_installed(&tool, &tool.roots().unwrap(), Run::Real);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    pruned.unwrap();
    assert!(
        folder.join("ccc333").exists(),
        "pruning deleted a version in a folder it could not list"
    );
}

/// A host's app checkouts have no line in a lane's set, which stays on the Mac
/// that sends the host its builds: the host's prune reads the lane that the
/// checkout's git dir names, keeps that lane's folders warm under --idle,
/// and lets the other lane's folders and a job worktree's go.
#[test]
fn a_hosts_prune_keeps_its_app_checkouts_lane_folders_warm() {
    let scratch = Scratch::new("prune-host-app");
    let tool = scratch.tool(0);
    tool.places.mark_host().unwrap();
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "xcode 4M lane mac\ngradle 4M lane android\n");
    let mut roots = Vec::new();
    for name in ["app-1", "remote-side-1"] {
        let dir = scratch.dir.join("demo-worktrees").join(name);
        crate::testing::git(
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
        roots.push((checkout.clone(), checkout.build_root(&tool.places)));
    }
    std::fs::write(roots[0].0.app_lane_file(), "mac\n").unwrap();
    assert_eq!(
        roots[0].0.app_lane(&tool.places).unwrap(),
        Some(crate::lane::Lane::MAC)
    );
    assert_eq!(roots[1].0.app_lane(&tool.places).unwrap(), None);
    for (_, root) in &roots {
        for folder in ["xcode", "gradle"] {
            fill(&root.join(folder).join("blob"), 2048);
            age_all(&root.join(folder), 2);
        }
    }
    for (checkout, root) in &roots {
        prune_root(&tool, root, checkout, Run::Real, 60, 0, Pruner::Prune).unwrap();
    }
    assert!(
        roots[0].1.join("xcode/blob").exists(),
        "the host deleted its mac app checkout's idle mac folder"
    );
    assert!(
        !roots[0].1.join("gradle/blob").exists(),
        "the host kept its mac app checkout's idle android folder"
    );
    assert!(
        !roots[1].1.join("xcode/blob").exists(),
        "the host kept a job worktree's idle folder"
    );
}

/// This Mac's lanes' sets name its app checkouts; a lane file in a checkout's
/// git dir names one only on a host.
#[test]
fn this_mac_reads_its_app_checkouts_from_the_lanes_sets() {
    let scratch = Scratch::new("prune-mac-app");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\n");
    let dir = scratch.dir.join("demo-worktrees/app-1");
    crate::testing::git(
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
    std::fs::write(checkout.app_lane_file(), "mac\n").unwrap();
    assert_eq!(checkout.app_lane(&tool.places).unwrap(), None);
    std::fs::create_dir_all(tool.places.root.join("demo")).unwrap();
    std::fs::write(
        tool.places
            .app_checkouts_file("demo", crate::lane::Lane::ANDROID),
        "app-1\n",
    )
    .unwrap();
    assert_eq!(
        checkout.app_lane(&tool.places).unwrap(),
        Some(crate::lane::Lane::ANDROID)
    );
}

/// `builds prune` runs each host's own prune with its options, and a host
/// that does not answer or whose prune fails leaves the rest to run.
#[test]
fn a_prune_runs_each_hosts_own_prune_with_its_options() {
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
    let options = ["--idle".to_string(), "60".to_string()];
    prune_hosts(&places, &ssh, &options).unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join("runs.txt")).unwrap(),
        "builds prune --idle 60\n"
    );
    crate::testing::host_builds(&home, "echo 'builds: another prune runs' >&2; exit 1");
    prune_hosts(&places, &ssh, &[]).unwrap();
}

/// A repo `demo` whose main checkout and side worktree side-1 each commit a
/// Cargo.lock pinning one git commit (main <main_sha>, side-1 <side_sha>),
/// with a build root marking each, and a checkout in cargo's home for each
/// commit. Returns the roots as `builds setup` lists them, and the side
/// worktree.
fn two_pinning_checkouts(
    scratch: &Scratch,
    tool: &Tool,
    main_sha: &str,
    side_sha: &str,
) -> (Vec<Root>, Checkout) {
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "target 1G\n");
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
    for (top, sha) in [(&main, main_sha), (&side, side_sha)] {
        std::fs::write(top.join("Cargo.lock"), lock(sha)).unwrap();
        crate::testing::git(top, &["add", "Cargo.lock"]);
        let checkout = Checkout::find(&top.display().to_string()).unwrap();
        let root = checkout.build_root(&tool.places);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join(".checkout"),
            format!("{}\n", checkout.top.display()),
        )
        .unwrap();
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
    let roots = tool.roots().unwrap();
    assert!(roots.iter().all(|root| root.live.is_some()));
    (roots, Checkout::find(&side.display().to_string()).unwrap())
}

/// Another builds process removes a worktree while `builds setup` runs (a
/// host's app checkout that no build used for an hour, a retired side
/// worktree): git deletes the worktree's folder, its `.git` among the files,
/// before the build root that names it goes. A worktree that stopped being a
/// checkout after setup listed the live ones pins nothing, and setup goes on.
#[test]
fn a_checkout_removed_after_the_listing_pins_nothing() {
    let scratch = Scratch::new("prune-cargo-git-gone");
    let tool = scratch.tool(0);
    let main_sha = "a".repeat(40);
    let side_sha = "b".repeat(40);
    let (roots, side) = two_pinning_checkouts(&scratch, &tool, &main_sha, &side_sha);
    std::fs::remove_file(side.top.join(".git")).unwrap();
    prune_cargo_git(&tool, &roots, Run::Real).unwrap();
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
    let (roots, side) = two_pinning_checkouts(&scratch, &tool, &main_sha, &side_sha);
    std::fs::write(side.git_dir.join("index"), "not an index").unwrap();
    let error = prune_cargo_git(&tool, &roots, Run::Real)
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

#[test]
fn setup_tries_the_next_folder_and_checks_the_hard_floor_after_a_refused_move() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("prune-refused-alternative");
    let mut tool = scratch.tool(1 << 30);
    tool.rules.hard_floor_kib = u64::MAX;
    let main = scratch.dir.join("demo");
    crate::testing::repo(&main, "guarded/build 1M\nother 1M\n");
    let checkout = Checkout::find(main.to_str().unwrap()).unwrap();
    let root = checkout.build_root(&tool.places);
    let guarded = root.join("guarded");
    let first = guarded.join("build");
    let next = root.join("other");
    fill(&first.join("blob"), 2048);
    fill(&next.join("blob"), 2048);
    let old_scratch = tool
        .places
        .scratch_base()
        .join("project/session/scratchpad/old");
    fill(&old_scratch.join("file"), 1);
    age_all(&old_scratch, 80);
    std::fs::set_permissions(&guarded, std::fs::Permissions::from_mode(0o500)).unwrap();

    let explicit = prune_root(&tool, &root, &checkout, Run::Real, 0, 0, Pruner::Prune);
    let setup = crate::setup::setup_with(
        &tool,
        &crate::testing::no_ssh(),
        &checkout,
        crate::setup::Prepare::No,
    );
    std::fs::set_permissions(&guarded, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert!(matches!(explicit, Err(Fail::Move { .. })));
    assert!(matches!(setup, Err(Fail::Exit(1))), "{setup:?}");
    assert!(first.join("blob").is_file());
    assert!(
        !old_scratch.exists(),
        "setup reached the later scratchpad cleanup"
    );
    assert!(next.is_dir());
    assert!(!next.join("blob").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn a_refused_shared_cache_move_removes_the_staged_settings_and_tries_later_caches() {
    let scratch = Scratch::new("cache-settings-refused");
    let tool = scratch.tool(0);
    let caches = tool.places.caches();
    let first = caches.join("first");
    let next = caches.join("next");
    for cache in [&first, &next] {
        fill(&cache.join("data"), 16);
        std::fs::write(cache.join("settings"), "kept").unwrap();
        age_all(cache, 2);
    }
    let shared = ["first", "next"].map(|name| SharedCache {
        name,
        cap_kib: 1,
        link: None,
        settings: &["settings"],
    });
    let flags = |value: &str| {
        assert!(
            Command::new("/usr/bin/chflags")
                .arg(value)
                .arg(&first)
                .status()
                .unwrap()
                .success()
        );
    };
    // A per-folder flag refuses the rename even though its parent can still
    // hold a staging copy or let the next cache move.
    flags("uchg");
    let pruned = prune_caches(&tool, Run::Real, Pruner::Setup, &shared, copy_preserving);
    flags("nouchg");
    pruned.unwrap();

    assert!(first.join("data").is_file());
    assert!(!next.join("data").exists());
    assert_eq!(
        std::fs::read_to_string(first.join("settings")).unwrap(),
        "kept"
    );
    assert_eq!(
        std::fs::read_to_string(next.join("settings")).unwrap(),
        "kept"
    );
    let mut entries = std::fs::read_dir(caches)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    entries.sort();
    assert_eq!(entries, ["first", "next"]);
}

#[test]
fn a_shared_cache_replacement_needs_no_copy_back_into_its_live_path() {
    let scratch = Scratch::new("cache-settings-live-path");
    let tool = scratch.tool(0);
    let live = tool.places.caches().join("cache");
    fill(&live.join("data"), 16);
    std::fs::create_dir(live.join("settings")).unwrap();
    std::fs::write(live.join("settings/config"), "keep me").unwrap();
    age_all(&live, 2);
    let shared = [SharedCache {
        name: "cache",
        cap_kib: 1,
        link: None,
        settings: &["settings/config"],
    }];

    let pruned = prune_caches(&tool, Run::Real, Pruner::Prune, &shared, |from, to| {
        if to.starts_with(&live) {
            crate::fail!("the test refuses restoring settings into {}", to.display());
        }
        copy_preserving(from, to)
    });

    assert_eq!(
        std::fs::read_to_string(live.join("settings/config")).unwrap(),
        "keep me"
    );
    pruned.unwrap();
    assert!(!live.join("data").exists());
}

#[test]
fn a_failed_replacement_preparation_keeps_all_live_cache_contents() {
    let scratch = Scratch::new("cache-settings-prepare-failed");
    let tool = scratch.tool(0);
    let live = tool.places.caches().join("cache");
    fill(&live.join("data"), 16);
    for setting in ["first", "second"] {
        std::fs::write(live.join(setting), setting).unwrap();
    }
    age_all(&live, 2);
    let shared = [SharedCache {
        name: "cache",
        cap_kib: 1,
        link: None,
        settings: &["first", "second"],
    }];
    let error = prune_caches(&tool, Run::Real, Pruner::Prune, &shared, |from, to| {
        if from.ends_with("second") {
            crate::fail!("the test cannot copy the second setting");
        }
        copy_preserving(from, to)
    })
    .unwrap_err();

    assert_eq!(error.text(), "the test cannot copy the second setting");
    assert!(live.join("data").is_file());
    for setting in ["first", "second"] {
        assert_eq!(
            std::fs::read_to_string(live.join(setting)).unwrap(),
            setting
        );
    }
    assert_eq!(std::fs::read_dir(tool.places.trash()).unwrap().count(), 0);
}

#[test]
fn a_second_shared_cache_prune_leaves_an_in_progress_replacement_alone() {
    let scratch = Scratch::new("cache-settings-concurrent");
    let tool = scratch.tool(0);
    let live = tool.places.caches().join("cache");
    fill(&live.join("data"), 16);
    std::fs::write(live.join("settings"), "keep me").unwrap();
    age_all(&live, 2);
    let shared = [SharedCache {
        name: "cache",
        cap_kib: 1,
        link: None,
        settings: &["settings"],
    }];
    prune_caches(&tool, Run::Real, Pruner::Prune, &shared, |from, to| {
        prune_caches(&tool, Run::Real, Pruner::Setup, &shared, |_, _| {
            panic!("another prune started preparing the same cache");
        })?;
        assert!(live.join("data").is_file());
        copy_preserving(from, to)
    })
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(live.join("settings")).unwrap(),
        "keep me"
    );
    assert!(!live.join("data").exists());
}

#[test]
fn a_setting_written_after_its_copy_keeps_the_live_cache_and_fails_the_prune() {
    let scratch = Scratch::new("cache-settings-written-after-copy");
    let tool = scratch.tool(0);
    let live = tool.places.caches().join("cache");
    fill(&live.join("data"), 16);
    std::fs::write(live.join("settings"), "old").unwrap();
    age_all(&live, 2);
    let shared = [SharedCache {
        name: "cache",
        cap_kib: 1,
        link: None,
        settings: &["settings"],
    }];
    let error = prune_caches(&tool, Run::Real, Pruner::Prune, &shared, |from, to| {
        copy_preserving(from, to)?;
        std::fs::write(from, "new").unwrap();
        Ok(())
    })
    .unwrap_err();

    assert!(error.text().contains("changed while builds copied it"));
    assert!(live.join("data").is_file());
    assert_eq!(
        std::fs::read_to_string(live.join("settings")).unwrap(),
        "new"
    );
}

/// A program may delete its build folder in a temporary folder after the
/// prune listed it: the prune goes on, with nothing to prune there.
#[test]
fn a_listed_temp_build_folder_gone_before_the_prune_acts_is_nothing_to_prune() {
    let scratch = Scratch::new("prune-temp-gone");
    let tool = scratch.tool(0);
    let build = |name: &str| {
        let folder = tool.places.private_tmp.join(name).join("target");
        fill(&folder.join(".rustc_info.json"), 1);
        age_all(&folder, 1);
        folder
    };
    let (gone, left) = (build("probe-gone"), build("probe-left"));
    let listed = temp_build_folders(&tool.places).unwrap();
    assert_eq!(listed.len(), 2, "{listed:?}");
    std::fs::remove_dir_all(gone.parent().unwrap()).unwrap();
    for run in [Run::Dry, Run::Real] {
        prune_listed_temp_builds(&tool, run, listed.clone(), Pruner::Prune).unwrap();
    }
    assert!(
        !left.exists(),
        "the prune stopped at the folder that was gone"
    );
    // Gone between the measuring and the deletion.
    let went = delete_folder(
        &tool,
        &gone,
        Run::Real,
        "idle",
        Recreate::No,
        Removal::Now,
        "",
    );
    assert!(went.unwrap(), "a folder that is gone still takes space");
}
