use super::*;
use crate::host::tests::fake_ssh;
use crate::testing::{Scratch, git, host_builds};
use std::os::unix::fs::PermissionsExt;

#[test]
fn an_entry_names_its_host_and_its_checkout() {
    assert_eq!(entry_of("m1", "app-1"), "m1:app-1");
    assert_eq!(split("m1:app-1"), Some(("m1", "app-1")));
    assert_eq!(split("side-1"), None);
}

#[test]
fn a_hosts_checkout_path_names_its_repo_and_its_name() {
    assert_eq!(
        name_in("/Users/dima/dev/bae-worktrees/app-1").unwrap(),
        ("bae".to_string(), "app-1".to_string())
    );
    assert_eq!(
        name_in("dev/coven-worktrees/droid_2").unwrap(),
        ("coven".to_string(), "droid_2".to_string())
    );
    for refused in [
        "app-1",
        "/Users/dima/bae-worktrees/app-1",
        "/Users/dima/dev/bae/app-1",
        "/Users/dima/dev/-worktrees/app-1",
        "/Users/dima/dev/bae-worktrees/remote-1",
        "/Users/dima/dev/bae-worktrees/a b",
    ] {
        assert!(name_in(refused).is_err(), "{refused} is refused");
    }
}

/// A source repo `demo` with a post-checkout hook, a Gradle project and a
/// `.app-build`, a clone of it as the remote home's `dev/demo`, a recorded
/// host `m1` that reaches the remote home through a fake ssh, the host's
/// Android SDK folder, and the host's `builds`. The hook and that `builds`
/// each add a line to the remote home's `runs.txt` when they run.
struct Setup {
    // Held so the scratch folder stays until the test ends.
    _scratch: Scratch,
    source: PathBuf,
    home: PathBuf,
    places: Places,
    ssh: Ssh,
    lock: std::fs::File,
    lane: Lane,
}

fn setup(name: &str, lane: Lane) -> Setup {
    let scratch = Scratch::new(name);
    let source = scratch.dir.join("source/demo");
    crate::testing::repo(&source, "target 1G\n");
    std::fs::create_dir_all(source.join("scripts/hooks")).unwrap();
    std::fs::create_dir_all(source.join("droid")).unwrap();
    std::fs::write(
        source.join("scripts/hooks/post-checkout"),
        "#!/bin/sh\necho \"$BUILDS_ROOT\" > hook-ran\necho \"hook $(pwd)\" >> \"$HOME/runs.txt\"\n",
    )
    .unwrap();
    std::fs::set_permissions(
        source.join("scripts/hooks/post-checkout"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(source.join("droid/gradlew"), "#!/bin/sh\n").unwrap();
    std::fs::write(source.join("version"), "one\n").unwrap();
    // A repo ignores what its setup and builds write, as bae's does.
    let ignore = source.join(".gitignore");
    let ignored = std::fs::read_to_string(&ignore).unwrap();
    std::fs::write(
        &ignore,
        format!("{ignored}hook-ran\nlocal.properties\nkept\n"),
    )
    .unwrap();
    git(
        &source,
        &["add", ".gitignore", "scripts", "droid", "version"],
    );
    git(&source, &["commit", "-q", "-m", "Add the hook"]);
    let home = scratch.dir.join("remote-home");
    std::fs::create_dir_all(home.join("dev")).unwrap();
    std::fs::create_dir_all(home.join("Library/Android/sdk")).unwrap();
    git(
        &scratch.dir,
        &[
            "clone",
            "-q",
            &source.display().to_string(),
            &home.join("dev/demo").display().to_string(),
        ],
    );
    // The checkout's guard is held by a `builds __hold-guard` that says so
    // and runs until the connection ends.
    host_builds(
        &home,
        r#"case "$1" in
__hold-guard) echo "$2" >> "$HOME/guards.txt"; echo held; cat >/dev/null ;;
*) echo "builds $*" >> "$HOME/runs.txt" ;;
esac"#,
    );
    let ssh = fake_ssh(&scratch, &home);
    let places = scratch.places();
    host::add(&places, &ssh, "m1", "user@m1").unwrap();
    let lock = crate::lock::take_unrecorded_checkout(&places, "demo", lane, "m1:app-1").unwrap();
    Setup {
        _scratch: scratch,
        source,
        home,
        places,
        ssh,
        lock,
        lane,
    }
}

fn head_of(dir: &Path) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn remote_app(s: &Setup) -> RemoteApp<'_> {
    RemoteApp::find(
        &s.places,
        &s.ssh,
        "demo",
        s.lane,
        "m1:app-1",
        CheckoutLock::new(&s.places.root, s.lock.as_fd(), None),
    )
    .unwrap()
    .unwrap()
}

#[test]
fn a_local_entry_is_no_remote_checkout() {
    let s = setup("remote-app-local", Lane::ANDROID);
    let checkout = CheckoutLock::new(&s.places.root, s.lock.as_fd(), None);
    assert!(
        RemoteApp::find(&s.places, &s.ssh, "demo", Lane::ANDROID, "side-1", checkout)
            .unwrap()
            .is_none()
    );
    let error = RemoteApp::find(
        &s.places,
        &s.ssh,
        "demo",
        Lane::ANDROID,
        "gone:app-1",
        checkout,
    )
    .expect_err("an unknown host fails");
    let text = error.text();
    assert!(text.contains("host gone"), "{text}");
}

#[test]
fn the_first_switch_makes_the_checkout_as_a_side_worktree_is_made() {
    let s = setup("remote-app-make", Lane::ANDROID);
    let mut app = remote_app(&s);
    let sha = head_of(&s.source);
    app.switch_to(&s.source, &sha).unwrap();
    let wt = s.home.join("dev/demo-worktrees/app-1");
    assert_eq!(head_of(&wt), sha, "the checkout is on the commit");
    assert_eq!(app.head().unwrap(), sha);
    assert_eq!(
        std::fs::read_to_string(wt.join("hook-ran")).unwrap().trim(),
        s.home.join("builds-root.noindex").display().to_string(),
        "the post-checkout ran with the host's builds root"
    );
    // The host's `builds setup` links the build folders first, since a repo
    // without a post-checkout has nothing else that links them.
    assert_eq!(
        std::fs::read_to_string(s.home.join("runs.txt")).unwrap(),
        format!("builds setup {wt}\nhook {wt}\n", wt = wt.display())
    );
    assert_eq!(
        std::fs::read_to_string(wt.join("droid/local.properties"))
            .unwrap()
            .trim(),
        format!("sdk.dir={}/Library/Android/sdk", s.home.display()),
        "Gradle finds the host's SDK"
    );
    let refs = Command::new("git")
        .arg("-C")
        .arg(s.home.join("dev/demo"))
        .args(["for-each-ref", "refs/builds"])
        .output()
        .unwrap();
    assert!(refs.stdout.is_empty(), "the job's ref is deleted");
}

#[test]
fn the_mac_lane_gets_no_local_properties() {
    let s = setup("remote-app-mac", Lane::MAC);
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    assert!(
        !s.home
            .join("dev/demo-worktrees/app-1/droid/local.properties")
            .exists()
    );
}

#[test]
fn a_switch_has_the_host_hold_the_guard_of_the_checkout_it_made() {
    let s = setup("remote-app-guard", Lane::ANDROID);
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    let wt = s.home.join("dev/demo-worktrees/app-1");
    let guards = std::fs::read_to_string(s.home.join("guards.txt")).unwrap();
    assert_eq!(guards.trim(), wt.display().to_string());
}

#[test]
fn a_later_switch_moves_the_checkout_and_keeps_its_files() {
    let s = setup("remote-app-switch", Lane::ANDROID);
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    let wt = s.home.join("dev/demo-worktrees/app-1");
    std::fs::write(wt.join("kept"), "").unwrap();
    std::fs::write(s.source.join("version"), "two\n").unwrap();
    git(&s.source, &["commit", "-q", "-a", "-m", "Two"]);
    let two = head_of(&s.source);
    app.switch_to(&s.source, &two).unwrap();
    assert_eq!(head_of(&wt), two);
    assert_eq!(
        std::fs::read_to_string(wt.join("version")).unwrap(),
        "two\n"
    );
    assert!(wt.join("kept").exists(), "ignored or untracked files stay");
}

#[test]
fn a_checkout_with_changes_is_not_switched() {
    let s = setup("remote-app-dirty", Lane::ANDROID);
    let mut app = remote_app(&s);
    let one = head_of(&s.source);
    app.switch_to(&s.source, &one).unwrap();
    let wt = s.home.join("dev/demo-worktrees/app-1");
    std::fs::write(wt.join("version"), "edited\n").unwrap();
    std::fs::write(s.source.join("version"), "two\n").unwrap();
    git(&s.source, &["commit", "-q", "-a", "-m", "Two"]);
    let error = app
        .switch_to(&s.source, &head_of(&s.source))
        .expect_err("changes stop the switch");
    let text = error.text();
    assert!(text.contains("has changes"), "{text}");
    assert_eq!(head_of(&wt), one, "the checkout did not move");
}

#[test]
fn a_checkout_whose_setup_fails_is_removed() {
    let s = setup("remote-app-nosdk", Lane::ANDROID);
    std::fs::remove_dir_all(s.home.join("Library/Android/sdk")).unwrap();
    let mut app = remote_app(&s);
    let error = app
        .switch_to(&s.source, &head_of(&s.source))
        .expect_err("no SDK fails");
    let text = error.text();
    assert!(text.contains("no Android SDK"), "{text}");
    assert!(
        !s.home.join("dev/demo-worktrees/app-1").exists(),
        "the next build sets it up again"
    );
}

#[test]
fn a_host_without_a_clone_says_so() {
    let s = setup("remote-app-noclone", Lane::MAC);
    std::fs::remove_dir_all(s.home.join("dev/demo")).unwrap();
    let mut app = remote_app(&s);
    let error = app
        .switch_to(&s.source, &head_of(&s.source))
        .expect_err("no clone fails");
    // The push to the missing clone fails first, naming the host.
    let text = error.text();
    assert!(text.contains("m1"), "{text}");
}

#[test]
fn results_come_back_to_the_checkouts_folder_on_this_mac() {
    let s = setup("remote-app-pull", Lane::ANDROID);
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    let wt = s.home.join("dev/demo-worktrees/app-1");
    // As in a real checkout, the results folder is a link into the builds
    // root.
    let real = s.home.join("builds-root.noindex/demo/app-1/shots");
    std::fs::create_dir_all(real.join("android")).unwrap();
    std::fs::write(real.join("android/a.png"), "pixels").unwrap();
    std::os::unix::fs::symlink(&real, wt.join("shots")).unwrap();
    let local = s.places.root.join("demo/m1:app-1");
    std::fs::create_dir_all(local.join("shots")).unwrap();
    std::fs::write(local.join("shots/stale"), "").unwrap();
    app.pull(&["shots".to_string(), "never-written".to_string()])
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(local.join("shots/android/a.png")).unwrap(),
        "pixels"
    );
    assert!(
        !local.join("shots/stale").exists(),
        "an old copy does not mix with the new"
    );
    assert!(!local.join("never-written").exists());
    // The link the build made is no change to the checkout.
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
}

#[test]
fn a_copy_of_built_folders_matches_the_hosts_folders() {
    let s = setup("remote-app-copy-folders", Lane::IOS);
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    let products = s.home.join("dev/demo-worktrees/app-1/out/Products");
    std::fs::create_dir_all(products.join("Demo.app")).unwrap();
    std::fs::write(products.join("Demo.app/Demo"), "code").unwrap();
    std::os::unix::fs::symlink("Demo", products.join("Demo.app/Current")).unwrap();
    let copy = s.places.root.join("copy");
    std::fs::create_dir_all(copy.join("out/Products")).unwrap();
    std::fs::write(copy.join("out/Products/gone"), "").unwrap();
    app.copy_folders(&["out/Products".to_string()], &copy)
        .unwrap();
    let copied = copy.join("out/Products");
    assert_eq!(
        std::fs::read_to_string(copied.join("Demo.app/Demo")).unwrap(),
        "code"
    );
    assert_eq!(
        std::fs::read_link(copied.join("Demo.app/Current")).unwrap(),
        Path::new("Demo"),
        "a link stays a link"
    );
    assert!(
        !copied.join("gone").exists(),
        "a file the host's folder lacks is deleted"
    );
}

#[test]
fn a_copy_of_a_folder_the_host_lacks_fails_naming_it() {
    let s = setup("remote-app-copy-missing", Lane::IOS);
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    let error = app
        .copy_folders(&["out/Products".to_string()], &s.places.root.join("copy"))
        .unwrap_err()
        .text();
    assert!(
        error.contains("out/Products") && error.contains("m1"),
        "{error}"
    );
}

#[test]
fn a_built_app_comes_back_with_its_links_as_links() {
    let s = setup("remote-app-pull-bundle", Lane::MAC);
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    let wt = s.home.join("dev/demo-worktrees/app-1");
    let bundle = wt.join("out/Demo.app/Contents/Frameworks/F.framework/Versions");
    std::fs::create_dir_all(bundle.join("A")).unwrap();
    std::fs::write(bundle.join("A/F"), "code").unwrap();
    std::os::unix::fs::symlink("A", bundle.join("Current")).unwrap();
    let local = s.places.root.join("demo/m1:app-1");
    app.pull_bundle("out/Demo.app").unwrap();
    let copied = local.join("out/Demo.app/Contents/Frameworks/F.framework/Versions");
    assert_eq!(
        std::fs::read_link(copied.join("Current")).unwrap(),
        Path::new("A"),
        "a link the bundle holds stays a link"
    );
    assert_eq!(std::fs::read_to_string(copied.join("A/F")).unwrap(), "code");
}

/// The lane a switch wrote in the checkout's git dir.
fn lane_mark(wt: &Path) -> String {
    let git_dir = crate::testing::git_out(wt, &["rev-parse", "--absolute-git-dir"]);
    std::fs::read_to_string(Path::new(git_dir.trim()).join(crate::checkout::APP_LANE_FILE)).unwrap()
}

#[test]
fn a_new_checkout_gets_its_lane_file_before_the_hosts_setup_runs() {
    let s = setup("remote-app-lane", Lane::ANDROID);
    // The host's builds says which lane the checkout's git dir names when
    // its setup runs.
    host_builds(
        &s.home,
        r#"case "$1" in
__hold-guard) echo held; cat >/dev/null ;;
*) echo "builds $* $(cat "$(git -C "$2" rev-parse --absolute-git-dir)/builds-app-lane")" >> "$HOME/runs.txt" ;;
esac"#,
    );
    let mut app = remote_app(&s);
    app.switch_to(&s.source, &head_of(&s.source)).unwrap();
    let wt = s.home.join("dev/demo-worktrees/app-1");
    assert_eq!(lane_mark(&wt), "android\n");
    assert_eq!(
        std::fs::read_to_string(s.home.join("runs.txt")).unwrap(),
        format!("builds setup {wt} android\nhook {wt}\n", wt = wt.display())
    );
}

#[test]
fn marking_or_unmarking_a_checkout_git_cannot_read_fails() {
    let s = setup("remote-app-badmark", Lane::ANDROID);
    let app = remote_app(&s);
    let wt = s.home.join("dev/demo-worktrees/app-1");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), "gitdir: /nowhere\n").unwrap();
    let marked = mark(&s.places, &s.ssh, "demo", Lane::ANDROID, "m1", "app-1")
        .expect_err("a checkout git cannot read")
        .text();
    assert!(marked.contains("m1"), "{marked}");
    let unmarked = app.unmark().expect_err("a checkout git cannot read").text();
    assert!(unmarked.contains("m1"), "{unmarked}");
}

#[test]
fn marking_says_whether_the_host_had_the_worktree() {
    let s = setup("remote-app-marked", Lane::MAC);
    let mark = || mark(&s.places, &s.ssh, "demo", Lane::MAC, "m1", "app-1");
    assert!(!mark().unwrap(), "the host has no worktree yet");
    let wt = s.home.join("dev/demo-worktrees/app-1");
    git(
        &s.home.join("dev/demo"),
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &wt.display().to_string(),
        ],
    );
    assert!(mark().unwrap());
    assert!(mark().unwrap(), "marking again marks again");
    assert_eq!(lane_mark(&wt), "mac\n");
}

#[test]
fn marking_reads_only_the_hosts_two_answers() {
    assert!(marked_in("lane-file=written\n").unwrap());
    assert!(!marked_in("lane-file=no-worktree\n").unwrap());
    assert!(
        marked_in("motd from the host\nlane-file=written\n").unwrap(),
        "the last answer counts"
    );
    for said in ["", "marked\n", "lane-file=\n", "lane-file=maybe\n"] {
        let error = marked_in(said).expect_err("not an answer").text();
        assert!(error.contains("lane file"), "{error}");
    }
}

/// The folder where the host keeps the board pictures it was sent.
fn host_boards(s: &Setup) -> PathBuf {
    s.home.join(".cache/builds-pictures/demo/boards")
}

#[test]
fn board_pictures_go_to_a_host_once_and_a_step_brings_back_only_what_it_made() {
    let s = setup("remote-app-pictures", Lane::MAC);
    let mut app = remote_app(&s);
    let local = s.places.root.join("pictures");
    std::fs::create_dir_all(local.join("boards")).unwrap();
    std::fs::write(local.join("boards/h.png"), "png").unwrap();
    std::fs::write(local.join("boards/h.json"), "{}").unwrap();
    std::fs::create_dir_all(local.join("mac/tree1")).unwrap();
    std::fs::write(local.join("mac/tree1/cached.png"), "cached").unwrap();
    std::fs::create_dir_all(local.join("android/other")).unwrap();
    std::fs::write(local.join("android/other/x.png"), "x").unwrap();

    let there = app.put_pictures(&local, "mac/tree1").unwrap();
    let there_path = Path::new(&there);
    assert_eq!(
        std::fs::read_to_string(host_boards(&s).join("h.png")).unwrap(),
        "png"
    );
    assert!(there_path.join("boards/h.json").is_file());
    assert!(there_path.join("mac/tree1/cached.png").is_file());
    assert!(
        !there_path.join("android").exists(),
        "only the tree named goes"
    );
    app.remove_temporary(&there).unwrap();
    assert!(!there_path.exists());
    assert!(
        host_boards(&s).join("h.png").is_file(),
        "the host keeps them"
    );

    // The host's copy is what the next step finds: a picture the host
    // already has is not sent again, a new one is, and one this Mac no longer
    // holds goes.
    std::fs::write(host_boards(&s).join("h.png"), "HOST").unwrap();
    let old = host_boards(&s).join("old.png");
    std::fs::write(&old, "old").unwrap();
    std::fs::write(local.join("boards/n.png"), "new").unwrap();
    let there = app.put_pictures(&local, "mac/tree1").unwrap();
    let there_path = Path::new(&there);
    assert_eq!(
        std::fs::read_to_string(host_boards(&s).join("h.png")).unwrap(),
        "HOST",
        "a picture the host has was sent again"
    );
    assert_eq!(
        std::fs::read_to_string(host_boards(&s).join("n.png")).unwrap(),
        "new"
    );
    assert!(!host_boards(&s).join("old.png").exists());

    // The step makes a board picture and a shot; only they come back.
    std::fs::write(there_path.join("boards/made.png"), "made").unwrap();
    std::fs::write(there_path.join("boards/made.json"), "{}").unwrap();
    std::fs::write(there_path.join("mac/tree1/shot.png"), "shot").unwrap();
    let back = s.places.root.join("back");
    app.fetch_pictures(&there, &back).unwrap();
    assert_eq!(
        std::fs::read_to_string(back.join("boards/made.png")).unwrap(),
        "made"
    );
    assert!(back.join("boards/made.json").is_file());
    assert!(back.join("mac/tree1/shot.png").is_file());
    assert!(
        !back.join("boards/h.png").exists() && !back.join("boards/n.png").exists(),
        "a picture this Mac holds came back"
    );
    app.remove_temporary(&there).unwrap();

    // The Mac keeps what came back, so a step that makes no board picture
    // brings none back.
    for made in ["made.png", "made.json"] {
        std::fs::copy(
            back.join("boards").join(made),
            local.join("boards").join(made),
        )
        .unwrap();
    }
    let there = app.put_pictures(&local, "mac/tree1").unwrap();
    let again = s.places.root.join("again");
    app.fetch_pictures(&there, &again).unwrap();
    assert_eq!(std::fs::read_dir(again.join("boards")).unwrap().count(), 0);
    app.remove_temporary(&there).unwrap();
}

/// Two steps overlap on a host. The first sent a picture and its step still
/// runs; this Mac has since dropped the picture, and the second step's
/// cleanup must leave it and the picture another build made. Once the first
/// step ends, a later step's cleanup deletes them.
#[test]
fn a_steps_cleanup_leaves_the_pictures_while_another_step_runs() {
    let s = setup("remote-app-pictures-overlap", Lane::MAC);
    let mut first = remote_app(&s);
    let mut second = remote_app(&s);
    let local = s.places.root.join("pictures");
    std::fs::create_dir_all(local.join("boards")).unwrap();
    std::fs::write(local.join("boards/used.png"), "used").unwrap();
    let running = first.put_pictures(&local, "mac/tree1").unwrap();
    // Another build's step made a picture the first step has not brought back.
    std::fs::write(host_boards(&s).join("made.png"), "made").unwrap();

    std::fs::remove_file(local.join("boards/used.png")).unwrap();
    let other = second.put_pictures(&local, "mac/tree1").unwrap();
    assert!(
        host_boards(&s).join("used.png").is_file(),
        "a step's cleanup deleted a picture a running step uses"
    );
    assert!(
        host_boards(&s).join("made.png").is_file(),
        "a step's cleanup deleted a picture a running step made"
    );
    first.remove_temporary(&running).unwrap();
    second.remove_temporary(&other).unwrap();

    // A folder a dead step left a day ago holds nothing back.
    let left = s.home.join(".cache/builds-pictures/demo/steps/left");
    std::fs::create_dir_all(&left).unwrap();
    crate::testing::age(&left, 48);
    let last = second.put_pictures(&local, "mac/tree1").unwrap();
    assert!(!host_boards(&s).join("used.png").exists());
    assert!(!host_boards(&s).join("made.png").exists());
    second.remove_temporary(&last).unwrap();
}

/// A lane's step on a host runs this build's programs there: the first step
/// copies this version's folder to the host, and each step runs under
/// `builds programs hold` from that folder.
#[test]
fn a_step_on_a_host_runs_under_this_builds_programs_there() {
    let s = setup("remote-app-programs", Lane::MAC);
    let version = env!("BUILDS_SOURCE");
    let bin = s.places.home.join("bin");
    let pinned = crate::testing::pinned_programs(&bin, &s.places.home);
    let mut app = remote_app(&s);
    let there = s.home.join(crate::programs::FOLDER).join(version);
    let words = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let held = app
        .with_programs(&pinned, &words(&["builds", "shots", "run"]))
        .unwrap();
    assert_eq!(
        held,
        words(&[
            &there.join("builds").display().to_string(),
            "programs",
            "hold",
            "--",
            "builds",
            "shots",
            "run"
        ])
    );
    assert_eq!(
        std::fs::read(there.join("builds")).unwrap(),
        std::fs::read(bin.join("builds")).unwrap()
    );
    // The next step finds the folder there and copies nothing.
    std::fs::write(there.join("builds"), "kept").unwrap();
    app.with_programs(&pinned, &words(&["true"])).unwrap();
    assert_eq!(
        std::fs::read_to_string(there.join("builds")).unwrap(),
        "kept"
    );
}

/// A step on a host runs under `builds programs hold` of the host's folder of
/// this version, and the rows of the step's `builds cargo` runs come back
/// once, each to the project's store as a run on the host.
#[test]
fn a_step_on_a_host_brings_back_its_cargo_rows() {
    let s = setup("remote-app-measured", Lane::MAC);
    let bin = s.places.home.join("bin");
    let pinned = crate::testing::pinned_programs(&bin, &s.places.home);
    let mut app = remote_app(&s);
    let there = s
        .home
        .join(crate::programs::FOLDER)
        .join(env!("BUILDS_SOURCE"));
    let words = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let (held, files) = app
        .with_programs_and_files(&pinned, &words(&["true"]))
        .unwrap();
    let builds = there.join("builds").display().to_string();
    assert_eq!(held, words(&[&builds, "programs", "hold", "--", "true"]));
    // The host's builds is a stand-in that appends a cargo run's row to the
    // step's file, as a `builds cargo` run in the step does.
    let (name, variable) = files.cargo_runs_variable();
    assert_eq!(name, crate::cargo_run_return::FILE_VARIABLE);
    let row = crate::cargo_run_return::Returned {
        run: crate::cargo_run::CargoRun {
            granted: None,
            worktree: "/h/dev/demo-worktrees/app-1".to_string(),
            started_at: 1_790_000_000,
            subcommand: Some("check".to_string()),
            host: crate::host::LOCAL.to_string(),
            load: crate::host::Load {
                cores: 10,
                one_minute: 2.0,
            },
            lock_wait: None,
            took: std::time::Duration::from_millis(900),
            hook_check: None,
            usage: None,
        },
        crates: vec!["demo".to_string()],
        outcome: crate::cargo_run_outcome::Outcome::passed(),
    };
    std::fs::write(
        there.join("builds"),
        format!(
            "#!/bin/sh\necho '{}' >> \"${name}\"\n",
            serde_json::to_string(&row).unwrap()
        ),
    )
    .unwrap();
    std::fs::set_permissions(there.join("builds"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let worktree = app.locate().unwrap();
    std::fs::create_dir_all(format!("{worktree}.job")).unwrap();
    let database = crate::lists::store::Store::named(&s.places, "demo")
        .unwrap()
        .database();
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    app.take_results(&files, Some(&database)).unwrap();
    assert!(!database.exists(), "no row, so nothing recorded");
    let held = [vec!["env".to_string(), format!("{name}={variable}")], held].concat();
    app.on_host(&shell_line(&held), "running the step").unwrap();
    app.take_results(&files, Some(&database)).unwrap();
    let conn = crate::db::open_reader(&database).unwrap().unwrap();
    let recorded: Vec<(String, String)> = conn
        .prepare("SELECT host, worktree FROM builds_cargo_runs")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        recorded,
        [("m1".to_string(), "/h/dev/demo-worktrees/app-1".to_string())]
    );
    // The first read deleted the files, so the next step cannot read them.
    app.take_results(&files, Some(&database)).unwrap();
    let conn = crate::db::open_reader(&database).unwrap().unwrap();
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM builds_cargo_runs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
}

/// `builds shots chrome` starts Chrome on the host from the host's folder of
/// this version, in no checkout: `builds programs hold` refuses a directory
/// that is in none, and the shell a host command starts in is in the home
/// directory.
#[test]
fn chrome_starts_on_a_host_without_a_checkout_or_programs_hold() {
    let s = setup("remote-app-chrome", Lane::MAC);
    let bin = s.places.home.join("bin");
    let pinned = crate::testing::pinned_programs(&bin, &s.places.home);
    let builds = pinned.dir().join("builds");
    crate::testing::executable(
        &builds,
        "#!/bin/sh\ncase \"$1 $2\" in\n\"programs hold\") echo \"builds: $PWD is in no git checkout\" >&2; exit 1;;\n\"shots chrome\") echo \"chrome=started Chrome/1\";;\nesac\n",
    );
    let mut app = remote_app(&s);
    let said = app.start_chrome(&pinned).unwrap();
    assert_eq!(said.trim(), "chrome=started Chrome/1");
}

/// The mac lane's window steps run under `caffeinate -d -u`, which holds a
/// display assertion on the host while the step runs; the android lane's run
/// as they are.
#[test]
fn a_mac_lane_step_runs_under_a_display_assertion() {
    let scratch = crate::testing::Scratch::new("display-assertion");
    let caffeinate = scratch.stand_in("caffeinate", "exec \"$@\"");
    let system = scratch.system();
    let command = vec!["xcodebuild".to_string(), "test".to_string()];
    assert_eq!(
        keeping_display_on(&system, Lane::MAC, &command).unwrap(),
        [
            &caffeinate.display().to_string(),
            "-d",
            "-u",
            "xcodebuild",
            "test"
        ]
    );
    assert_eq!(
        keeping_display_on(&system, Lane::ANDROID, &command).unwrap(),
        command
    );
}

#[test]
fn marking_the_pictures_a_step_uses_fails_when_one_is_missing_on_the_host() {
    let s = setup("remote-app-pictures-missing", Lane::MAC);
    let mut app = remote_app(&s);
    let there = app
        .put_pictures(&s.places.root.join("none"), "mac/tree1")
        .unwrap();
    let name = "gone.png".to_string();
    let error = app
        .send_names(
            &[&name],
            &host_boards(&s).display().to_string(),
            &format!("{there}/.sent"),
        )
        .unwrap_err()
        .text();
    assert!(error.contains("gone.png"), "{error}");
    assert!(
        !host_boards(&s).join("gone.png").exists(),
        "touch made a picture"
    );
}

#[test]
fn the_run_a_step_compares_with_goes_to_the_host_with_its_shots() {
    let s = setup("remote-app-before", Lane::MAC);
    let mut app = remote_app(&s);
    let report = s.places.root.join("before/report");
    std::fs::create_dir_all(report.join("img")).unwrap();
    let files = [
        "findings.json",
        "img/mac.a.b.shot.png",
        "img/mac.a.b.shot.json",
        "img/mac.a.b.board.png",
        "index.html",
    ];
    for file in files {
        std::fs::write(report.join(file), file).unwrap();
    }
    let there = app.put_before(&report.join("findings.json")).unwrap();
    let there_path = Path::new(&there);
    for (file, sent) in files.into_iter().zip([true, true, true, false, false]) {
        assert_eq!(there_path.join(file).is_file(), sent, "{file}");
    }
    app.remove_temporary(&there).unwrap();
    assert!(!there_path.exists());
}
