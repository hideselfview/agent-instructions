use super::*;
use crate::host::{self, tests::fake_ssh};
use crate::testing::{Scratch, git, host_builds};
use std::os::unix::fs::PermissionsExt;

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
    // A stored step's outputs that this Mac sends are unpacked into
    // `received` in the folder the command runs in.
    host_builds(
        &home,
        r#"case "$1" in
__hold-guard) echo "$2" >> "$HOME/guards.txt"; echo held; cat >/dev/null ;;
__stored-step) echo "builds $* in $(pwd)" >> "$HOME/runs.txt"; mkdir -p received && tar -xf - -C received ;;
*) echo "builds $*" >> "$HOME/runs.txt" ;;
esac"#,
    );
    let ssh = fake_ssh(&scratch, &home);
    let places = scratch.places();
    host::add(&places, &ssh, "m1", "user@m1").unwrap();
    Setup {
        _scratch: scratch,
        source,
        home,
        places,
        ssh,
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

/// The claim of a job worktree on m1 for <s>'s lane's build of the source's
/// commit.
fn remote_app(s: &Setup) -> RemoteApp {
    let host = host::named(&s.places, "m1").unwrap();
    RemoteApp::claim(
        &s.places,
        &s.ssh,
        ("demo", s.lane),
        &host,
        (&s.source, &head_of(&s.source)),
    )
    .unwrap()
    .unwrap()
}

/// The job worktree `remote_app` claims first on m1.
fn job_worktree(s: &Setup) -> PathBuf {
    s.home.join("dev/demo-worktrees/remote-demo")
}

#[test]
fn a_claim_makes_the_job_worktree_as_a_side_worktree_is_made() {
    let s = setup("remote-app-make", Lane::ANDROID);
    let mut app = remote_app(&s);
    let sha = head_of(&s.source);
    let wt = job_worktree(&s);
    assert_eq!(app.locate(), wt.display().to_string());
    assert_eq!(head_of(&wt), sha, "the worktree is on the commit");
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
    drop(app);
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
    let _app = remote_app(&s);
    assert!(!job_worktree(&s).join("droid/local.properties").exists());
}

#[test]
fn a_claim_has_the_host_hold_the_guard_of_the_worktree_it_claimed() {
    let s = setup("remote-app-guard", Lane::ANDROID);
    let _app = remote_app(&s);
    let wt = job_worktree(&s);
    let guards = std::fs::read_to_string(s.home.join("guards.txt")).unwrap();
    assert_eq!(guards.trim(), wt.display().to_string());
}

#[test]
fn a_switch_moves_the_worktree_and_keeps_its_ignored_files() {
    let s = setup("remote-app-switch", Lane::ANDROID);
    let mut app = remote_app(&s);
    let wt = job_worktree(&s);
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
    assert!(wt.join("kept").exists(), "ignored files stay");
}

#[test]
fn a_claim_on_a_host_without_an_android_sdk_says_so() {
    let s = setup("remote-app-nosdk", Lane::ANDROID);
    std::fs::remove_dir_all(s.home.join("Library/Android/sdk")).unwrap();
    let host = host::named(&s.places, "m1").unwrap();
    let Err(said) = RemoteApp::claim(
        &s.places,
        &s.ssh,
        ("demo", Lane::ANDROID),
        &host,
        (&s.source, &head_of(&s.source)),
    )
    .unwrap() else {
        panic!("no SDK fails");
    };
    assert!(said.contains("no Android SDK"), "{said}");
}

#[test]
fn a_host_without_a_clone_says_so() {
    let s = setup("remote-app-noclone", Lane::MAC);
    std::fs::remove_dir_all(s.home.join("dev/demo")).unwrap();
    let host = host::named(&s.places, "m1").unwrap();
    let Err(said) = RemoteApp::claim(
        &s.places,
        &s.ssh,
        ("demo", Lane::MAC),
        &host,
        (&s.source, &head_of(&s.source)),
    )
    .unwrap() else {
        panic!("no clone fails");
    };
    // The push to the missing clone fails first, naming the host.
    assert!(said.contains("m1"), "{said}");
}

#[test]
fn results_come_back_to_the_trees_folder_on_this_mac() {
    let s = setup("remote-app-pull", Lane::ANDROID);
    let mut app = remote_app(&s);
    let wt = job_worktree(&s);
    // As in a real checkout, the results folder is a link into the builds
    // root.
    let real = s.home.join("builds-root.noindex/demo/remote-demo/shots");
    std::fs::create_dir_all(real.join("android")).unwrap();
    std::fs::write(real.join("android/a.png"), "pixels").unwrap();
    std::os::unix::fs::symlink(&real, wt.join("shots")).unwrap();
    let local = app.local_folder();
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
}

#[test]
fn a_copy_of_built_folders_matches_the_hosts_folders() {
    let s = setup("remote-app-copy-folders", Lane::IOS);
    let mut app = remote_app(&s);
    let products = job_worktree(&s).join("out/Products");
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
    let wt = job_worktree(&s);
    let bundle = wt.join("out/Demo.app/Contents/Frameworks/F.framework/Versions");
    std::fs::create_dir_all(bundle.join("A")).unwrap();
    std::fs::write(bundle.join("A/F"), "code").unwrap();
    std::os::unix::fs::symlink("A", bundle.join("Current")).unwrap();
    let local = app.local_folder();
    app.pull_bundle("out/Demo.app").unwrap();
    let copied = local.join("out/Demo.app/Contents/Frameworks/F.framework/Versions");
    assert_eq!(
        std::fs::read_link(copied.join("Current")).unwrap(),
        Path::new("A"),
        "a link the bundle holds stays a link"
    );
    assert_eq!(std::fs::read_to_string(copied.join("A/F")).unwrap(), "code");
}

/// Lays out in <top> the outputs `cfg/Features.xcconfig`, `out/F.framework`
/// and `gen` of a stored step as a worktree holds them: the first a link to
/// a file of the main checkout <main>, the second a folder with a link
/// inside, and the third a link to a folder of the build volume <volume>
/// with a link inside.
fn lay_out_outputs(top: &Path, main: &Path, volume: &Path) -> Vec<String> {
    std::fs::create_dir_all(main).unwrap();
    std::fs::write(main.join("Features.xcconfig"), "CONDITIONS = CAST\n").unwrap();
    std::fs::create_dir_all(top.join("cfg")).unwrap();
    std::os::unix::fs::symlink(
        main.join("Features.xcconfig"),
        top.join("cfg/Features.xcconfig"),
    )
    .unwrap();
    let versions = top.join("out/F.framework/Versions");
    std::fs::create_dir_all(versions.join("A")).unwrap();
    std::fs::write(versions.join("A/F"), "code").unwrap();
    std::os::unix::fs::symlink("A", versions.join("Current")).unwrap();
    std::fs::create_dir_all(volume.join("gen")).unwrap();
    std::fs::write(volume.join("gen/a.swift"), "swift").unwrap();
    std::os::unix::fs::symlink("a.swift", volume.join("gen/b.swift")).unwrap();
    std::os::unix::fs::symlink(volume.join("gen"), top.join("gen")).unwrap();
    ["cfg/Features.xcconfig", "out/F.framework", "gen"]
        .map(str::to_string)
        .to_vec()
}

/// Checks that <top> holds the outputs `lay_out_outputs` laid out as what
/// their paths name: no output is a link, and the links inside them stay
/// links.
fn assert_outputs_arrived(top: &Path) {
    let cfg = top.join("cfg/Features.xcconfig");
    assert!(
        !cfg.is_symlink(),
        "an output that is a link arrives as the file it names"
    );
    assert_eq!(
        std::fs::read_to_string(&cfg).unwrap(),
        "CONDITIONS = CAST\n"
    );
    assert_eq!(
        std::fs::read_link(top.join("out/F.framework/Versions/Current")).unwrap(),
        Path::new("A"),
        "a link inside an output stays a link"
    );
    assert!(
        !top.join("gen").is_symlink(),
        "an output that links to a folder arrives as the folder"
    );
    assert_eq!(
        std::fs::read_to_string(top.join("gen/a.swift")).unwrap(),
        "swift"
    );
    assert_eq!(
        std::fs::read_link(top.join("gen/b.swift")).unwrap(),
        Path::new("a.swift")
    );
}

/// The wrapped command of a stored step `bridge` whose outputs are
/// <outputs>.
fn stored_step(outputs: &[String]) -> Vec<String> {
    crate::step_store::Stored {
        inputs: vec!["src".to_string()],
        outputs: outputs.to_vec(),
        env: Vec::new(),
        deps: Vec::new(),
    }
    .wrap("bridge", &["./make.sh".to_string()])
}

#[test]
fn a_stored_steps_outputs_reach_the_hosts_store_command_as_what_their_paths_name() {
    let s = setup("remote-app-send-outputs", Lane::MAC);
    let mut app = remote_app(&s);
    let here = s.places.root.join("copy");
    let outputs = lay_out_outputs(
        &here,
        &s.places.root.join("main"),
        &s.places.root.join("volume"),
    );
    let wrapped = stored_step(&outputs);
    app.send_outputs(&wrapped, &here).unwrap();
    let wt = job_worktree(&s);
    assert_outputs_arrived(&wt.join("received"));
    let runs = std::fs::read_to_string(s.home.join("runs.txt")).unwrap();
    let words = crate::step_store::Stored::receiving(&wrapped);
    assert!(
        runs.contains(&format!(
            "builds {} in {}",
            words[1..].join(" "),
            wt.display()
        )),
        "the host's builds takes the outputs in the worktree: {runs}"
    );
    assert!(
        here.join("cfg/Features.xcconfig").is_symlink(),
        "the copy leaves the tree the step ran in as it was"
    );
}

#[test]
fn a_stored_steps_outputs_reach_this_mac_as_what_their_paths_name() {
    let s = setup("remote-app-bring-outputs", Lane::MAC);
    let mut app = remote_app(&s);
    let wt = job_worktree(&s);
    let outputs = lay_out_outputs(&wt, &s.home.join("dev/demo/main"), &s.home.join("volume"));
    let into = s.places.root.join("received");
    std::fs::create_dir_all(&into).unwrap();
    app.bring_outputs(&outputs, &into).unwrap();
    assert_outputs_arrived(&into);
}

#[test]
fn an_output_that_links_to_nothing_fails_its_copy_naming_it() {
    let s = setup("remote-app-send-dangling", Lane::MAC);
    let mut app = remote_app(&s);
    let here = s.places.root.join("copy");
    std::fs::create_dir_all(here.join("cfg")).unwrap();
    std::os::unix::fs::symlink(
        s.places.root.join("gone/Features.xcconfig"),
        here.join("cfg/Features.xcconfig"),
    )
    .unwrap();
    let error = app
        .send_outputs(&stored_step(&["cfg/Features.xcconfig".to_string()]), &here)
        .unwrap_err()
        .text();
    assert!(error.contains("cfg/Features.xcconfig"), "{error}");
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
        units: None,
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
    let worktree = app.locate();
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
