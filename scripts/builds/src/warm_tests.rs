use std::os::unix::fs::MetadataExt;

use super::*;
use crate::claim::cmd_release;
use crate::flock::lock_creating;
use crate::setup::setup;
use crate::testing::{Scratch, fill as fill_file, git, repo};
use crate::units::GUARD;
use crate::worktree::{cmd_new, cmd_retire};

fn candidate(name: &str, same_lock: bool, finished: i64) -> Candidate {
    Candidate {
        root: PathBuf::from(name),
        kind: Kind::Cargo,
        folders: vec!["target".to_string()],
        top: PathBuf::from(name),
        units: 0,
        same_lock,
        finished,
    }
}

#[test]
fn the_source_has_origin_mains_dependencies_then_the_newest_build() {
    let mut candidates = vec![
        candidate("/v/r/side-1", false, 500),
        candidate("/v/r/side-2", true, 100),
        candidate("/v/r/main", true, 300),
        candidate("/v/r/side-3", true, 300),
    ];
    rank(&mut candidates);
    let names: Vec<_> = candidates
        .iter()
        .map(|c| c.root.display().to_string())
        .collect();
    assert_eq!(
        names,
        ["/v/r/main", "/v/r/side-3", "/v/r/side-2", "/v/r/side-1"]
    );
}

#[test]
fn a_target_holding_more_units_outranks_a_newer_sparse_one() {
    let mut sparse = candidate("/v/r/side-1", true, 900);
    sparse.units = 216;
    let mut warm = candidate("/v/r/side-2", true, 100);
    warm.units = 2000;
    let mut candidates = vec![sparse, warm];
    rank(&mut candidates);
    assert_eq!(candidates[0].root, PathBuf::from("/v/r/side-2"));
}

/// A repo "demo" with a pushed origin and a main checkout whose build root
/// holds a built `target`.
fn warm_main(scratch: &Scratch, tool: &Tool) -> (PathBuf, PathBuf) {
    warm_main_capped(scratch, tool, "1G")
}

/// `warm_main` with <cap> as the `target` folder's cap.
fn warm_main_capped(scratch: &Scratch, tool: &Tool, cap: &str) -> (PathBuf, PathBuf) {
    warm_main_dirs(scratch, tool, &format!("target {cap}\n"))
}

/// `warm_main` with <dirs> as the checkout's `.build-dirs`.
fn warm_main_dirs(scratch: &Scratch, tool: &Tool, dirs: &str) -> (PathBuf, PathBuf) {
    warm_main_with(scratch, tool, dirs, &[])
}

/// `warm_main_dirs` with each of <files> committed, as a path and its text.
fn warm_main_with(
    scratch: &Scratch,
    tool: &Tool,
    dirs: &str,
    files: &[(&str, &str)],
) -> (PathBuf, PathBuf) {
    let main = scratch.dir.join("demo");
    repo(&main, dirs);
    for (path, text) in files {
        let file = main.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        git(&main, &["add", path]);
    }
    if !files.is_empty() {
        git(&main, &["commit", "-q", "-m", "Files"]);
    }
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
    setup(
        tool,
        &crate::testing::no_ssh(),
        &Checkout::find(&main.display().to_string()).unwrap(),
    )
    .unwrap();
    let target = tool.places.root.join("demo/main/target");
    fill_file(&target.join("debug/.fingerprint/dep-1/fingerprint"), 8);
    fill_file(&target.join("debug/deps/libdep-1.rlib"), 64);
    // A side worktree's builds never read incremental output.
    fill_file(&target.join("debug/incremental/crate-1/state"), 8);
    (main, target)
}

#[test]
fn new_fills_the_empty_target_with_a_clone_of_a_warm_one() {
    let scratch = Scratch::new("warm-new");
    let tool = scratch.tool(0);
    let (main, source) = warm_main(&scratch, &tool);

    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            &[main.display().to_string(), "--for".into(), "agent".into()],
        )
        .unwrap(),
    )
    .unwrap();
    let side = scratch.dir.join("demo-worktrees/side-1");
    let target = tool.places.root.join("demo/side-1/target");
    assert!(side.join("target").is_symlink());
    // The root the clone filled is measured, and the dashboard told, once
    // the command ends.
    assert!(
        tool.changed
            .roots()
            .contains(&tool.places.root.join("demo/side-1"))
    );
    let rlib = "debug/deps/libdep-1.rlib";
    assert_eq!(
        std::fs::read(target.join(rlib)).unwrap(),
        std::fs::read(source.join(rlib)).unwrap()
    );
    assert!(
        target
            .join("debug/.fingerprint/dep-1/fingerprint")
            .is_file()
    );
    // The clone is its own folder, not a link to the source's files.
    assert_ne!(
        target.join(rlib).metadata().unwrap().ino(),
        source.join(rlib).metadata().unwrap().ino()
    );
    // The source is as it was.
    assert!(source.join("debug/incremental/crate-1/state").is_file());
    let left_staged = std::fs::read_dir(tool.places.root.join("demo/side-1"))
        .unwrap()
        .any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".target.warm.")
        });
    assert!(!left_staged, "a staged clone was left behind");
}

#[test]
fn a_free_worktree_whose_target_was_deleted_is_filled_and_one_with_a_target_is_not() {
    let scratch = Scratch::new("warm-free");
    let tool = scratch.tool(0);
    let (main, _) = warm_main(&scratch, &tool);
    let side_arg = scratch
        .dir
        .join("demo-worktrees/side-1")
        .display()
        .to_string();
    let main_arg = main.display().to_string();

    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            std::slice::from_ref(&main_arg),
        )
        .unwrap(),
    )
    .unwrap();
    let target = tool.places.root.join("demo/side-1/target");
    cmd_release(
        &scratch.places(),
        &crate::args::Args::of(
            crate::command::Command::Release,
            std::slice::from_ref(&side_arg),
        )
        .unwrap(),
    )
    .unwrap();
    // The agent built there: the folder holds its own state, which a new
    // hand-out leaves alone.
    fill_file(&target.join("debug/own"), 4);
    std::fs::remove_dir_all(target.join("debug/deps")).unwrap();
    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            std::slice::from_ref(&main_arg),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(target.join("debug/own").is_file());
    assert!(!target.join("debug/deps").exists());

    cmd_release(
        &scratch.places(),
        &crate::args::Args::of(
            crate::command::Command::Release,
            std::slice::from_ref(&side_arg),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::remove_dir_all(&target).unwrap();
    std::fs::create_dir(&target).unwrap();
    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            std::slice::from_ref(&main_arg),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        target.join("debug/deps/libdep-1.rlib").is_file(),
        "an emptied folder is filled again"
    );
    cmd_release(
        &scratch.places(),
        &crate::args::Args::of(
            crate::command::Command::Release,
            std::slice::from_ref(&side_arg),
        )
        .unwrap(),
    )
    .unwrap();
    cmd_retire(
        &tool,
        &crate::args::Args::of(crate::command::Command::Retire, &[side_arg]).unwrap(),
    )
    .unwrap();
}

#[test]
fn with_nothing_warm_to_clone_the_target_stays_empty() {
    let scratch = Scratch::new("warm-none");
    let tool = scratch.tool(0);
    let (main, source) = warm_main(&scratch, &tool);
    std::fs::remove_dir_all(source.join("debug")).unwrap();
    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(crate::command::Command::New, &[main.display().to_string()])
            .unwrap(),
    )
    .unwrap();
    let target = tool.places.root.join("demo/side-1/target");
    assert!(target.is_dir() && std::fs::read_dir(&target).unwrap().next().is_none());
}

/// No cap deletes a folder, so a source over its cap is as warm as any.
#[test]
fn a_target_over_its_cap_is_cloned() {
    let scratch = Scratch::new("warm-cap");
    let tool = scratch.tool(0);
    // A 1M cap, so that a file a little over 1M (`fill` takes KiB) passes it.
    let (main, source) = warm_main_capped(&scratch, &tool, "1M");
    fill_file(&source.join("debug/deps/big"), 1024 + 16);
    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(crate::command::Command::New, &[main.display().to_string()])
            .unwrap(),
    )
    .unwrap();
    let target = tool.places.root.join("demo/side-1/target");
    assert!(target.join("debug/deps/big").is_file());
}

#[test]
fn a_source_a_build_holds_is_passed_over_for_an_idle_one() {
    let scratch = Scratch::new("warm-guard");
    let tool = scratch.tool(0);
    let (_, source) = warm_main(&scratch, &tool);
    let root = source.parent().unwrap().to_path_buf();
    let busy = candidate_at(&root);
    // A second checkout's root, built and idle.
    let other = tool.places.root.join("demo/side-9");
    std::fs::create_dir_all(other.join("target/debug/.fingerprint")).unwrap();
    std::fs::write(other.join(".checkout"), "x\n").unwrap();
    let idle = candidate_at(&other);

    // `builds cargo` holds the guard shared while cargo runs.
    let build = lock_creating(&root.join(GUARD), libc::LOCK_SH).unwrap();
    let ranked = [busy.clone(), idle.clone()];
    let held = acquire(&ranked, false).unwrap().expect("one is idle");
    assert_eq!(held.candidate, idle, "the build's checkout was passed over");
    drop(held);
    drop(build);
    assert!(acquire(&[], true).unwrap().is_none());
}

/// `builds new` and `builds setup` wait for no build: an app build that
/// holds its own worktree's guard runs `builds setup` in a job worktree,
/// which would otherwise wait on that guard forever.
#[test]
fn with_every_source_building_a_caller_that_waits_for_none_takes_none() {
    let scratch = Scratch::new("warm-no-wait");
    let tool = scratch.tool(0);
    let (_, source) = warm_main(&scratch, &tool);
    let root = source.parent().unwrap().to_path_buf();
    let build = lock_creating(&root.join(GUARD), libc::LOCK_SH).unwrap();
    assert!(acquire(&[candidate_at(&root)], false).unwrap().is_none());
    drop(build);
}

/// With every candidate building, the clone waits for the best one's build
/// to end and takes it, so the new folder starts warm.
#[test]
fn with_every_source_building_the_clone_waits_for_the_best_one() {
    let scratch = Scratch::new("warm-wait");
    let tool = scratch.tool(0);
    let (_, source) = warm_main(&scratch, &tool);
    let root = source.parent().unwrap().to_path_buf();
    let other = tool.places.root.join("demo/side-9");
    std::fs::create_dir_all(other.join("target/debug/.fingerprint")).unwrap();
    std::fs::write(other.join(".checkout"), "x\n").unwrap();
    let best = candidate_at(&root);
    let next = candidate_at(&other);
    let builds = [
        lock_creating(&root.join(GUARD), libc::LOCK_SH).unwrap(),
        lock_creating(&other.join(GUARD), libc::LOCK_SH).unwrap(),
    ];
    let [best_build, next_build] = builds;
    let held = 300;
    let started = std::time::Instant::now();
    let ends = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(held));
        drop(best_build);
    });
    let taken = acquire(&[best.clone(), next], true)
        .unwrap()
        .expect("the wait ends");
    assert_eq!(taken.candidate, best, "the wait is on the best candidate");
    assert!(
        started.elapsed() >= std::time::Duration::from_millis(held),
        "taken before its build ended"
    );
    ends.join().unwrap();
    drop(next_build);
}

/// A candidate whose folder a cleanup emptied while the clone waited gives
/// way to the next one.
#[test]
fn a_source_emptied_during_the_wait_gives_way_to_the_next() {
    let scratch = Scratch::new("warm-wait-gone");
    let tool = scratch.tool(0);
    let (_, source) = warm_main(&scratch, &tool);
    let root = source.parent().unwrap().to_path_buf();
    let other = tool.places.root.join("demo/side-9");
    std::fs::create_dir_all(other.join("target/debug/.fingerprint")).unwrap();
    std::fs::write(other.join(".checkout"), "x\n").unwrap();
    let best = candidate_at(&root);
    let next = candidate_at(&other);
    let best_build = lock_creating(&root.join(GUARD), libc::LOCK_SH).unwrap();
    let next_build = lock_creating(&other.join(GUARD), libc::LOCK_SH).unwrap();
    let emptied = source.clone();
    let ends = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(200));
        std::fs::remove_dir_all(&emptied).unwrap();
        std::fs::create_dir(&emptied).unwrap();
        drop(best_build);
        std::thread::sleep(std::time::Duration::from_millis(200));
        drop(next_build);
    });
    let taken = acquire(&[best, next.clone()], true)
        .unwrap()
        .expect("the next one is built");
    assert_eq!(taken.candidate, next);
    ends.join().unwrap();
}

/// Runs <name>, one of this file's tests, alone in a new process of the test
/// binary. A process another test spawns holds a copy of every open file of
/// its parent from the fork until the exec, and a lock a file holds stays held
/// while any copy is open, so a test that takes a lock and then checks it came
/// free can only check that in a process where no other test spawns.
fn alone_in_a_process(name: &str, body: impl FnOnce()) {
    const MARK: &str = "BUILDS_TEST_ALONE";
    if std::env::var_os(MARK).is_some() {
        body();
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("warm::tests::{name}"),
            "--test-threads=1",
        ])
        .env(MARK, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_source_a_hand_run_cargo_holds_is_passed_over() {
    alone_in_a_process("a_source_a_hand_run_cargo_holds_is_passed_over", || {
        let scratch = Scratch::new("warm-cargo-lock");
        let tool = scratch.tool(0);
        let (_, source) = warm_main(&scratch, &tool);
        let lock = source.join("debug/.cargo-lock");
        std::fs::write(&lock, "").unwrap();
        let hand = crate::evict::try_lock(&lock).unwrap().expect("free");
        let candidate = candidate_at(source.parent().unwrap());
        assert!(try_hold(&candidate).unwrap().is_none());
        drop(hand);
        assert!(try_hold(&candidate).unwrap().is_some());
    });
}

fn candidate_at(root: &Path) -> Candidate {
    Candidate {
        root: root.to_path_buf(),
        kind: Kind::Cargo,
        folders: vec!["target".to_string()],
        top: root.to_path_buf(),
        units: 0,
        same_lock: true,
        finished: 0,
    }
}

#[test]
fn a_new_tree_takes_the_sources_mtimes_for_the_files_that_match() {
    let scratch = Scratch::new("warm-match-times");
    let (source, dest) = (scratch.dir.join("source"), scratch.dir.join("dest"));
    for top in [&source, &dest] {
        repo(top, "target 1G\n");
        std::fs::write(top.join("same.rs"), "fn main() {}\n").unwrap();
        std::fs::write(top.join("changed.rs"), format!("// {}\n", top.display())).unwrap();
        std::fs::write(top.join("only-here-or-there.rs"), "x\n").unwrap();
        git(
            top,
            &["add", "same.rs", "changed.rs", "only-here-or-there.rs"],
        );
        git(top, &["commit", "-q", "-m", "Files"]);
    }
    std::fs::remove_file(source.join("only-here-or-there.rs")).unwrap();
    let built = std::time::UNIX_EPOCH + std::time::Duration::new(1_000_000, 123_456_789);
    for name in ["same.rs", "changed.rs"] {
        File::open(source.join(name))
            .unwrap()
            .set_modified(built)
            .unwrap();
    }
    match_times(&source, &dest).unwrap();
    let mtime = |name: &str| {
        std::fs::metadata(dest.join(name))
            .unwrap()
            .modified()
            .unwrap()
    };
    assert_eq!(mtime("same.rs"), built);
    assert_ne!(mtime("changed.rs"), built);
    assert_ne!(mtime("only-here-or-there.rs"), built);
}

/// A job worktree's next claim and an app build's switch check a commit out
/// with --force, which rewrites each file whose times git's index does not
/// record. After the times are matched, git's index records them, so a forced
/// checkout of another commit keeps every file it does not change.
#[test]
fn a_forced_checkout_after_the_times_are_matched_keeps_the_unchanged_files() {
    let scratch = Scratch::new("warm-match-index");
    let (source, dest) = (scratch.dir.join("source"), scratch.dir.join("dest"));
    for top in [&source, &dest] {
        repo(top, "target 1G\n");
        std::fs::write(top.join("same.rs"), "fn main() {}\n").unwrap();
        std::fs::write(top.join("moved.rs"), "// one\n").unwrap();
        git(top, &["add", "same.rs", "moved.rs"]);
        git(top, &["commit", "-q", "-m", "Files"]);
    }
    std::fs::write(dest.join("moved.rs"), "// two\n").unwrap();
    git(&dest, &["commit", "-q", "-a", "-m", "Move"]);
    git(&dest, &["checkout", "-q", "--detach", "HEAD~"]);
    let built = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    File::open(source.join("same.rs"))
        .unwrap()
        .set_modified(built)
        .unwrap();
    match_times(&source, &dest).unwrap();
    git(&dest, &["checkout", "-q", "--force", "--detach", "main"]);
    assert_eq!(
        std::fs::metadata(dest.join("same.rs"))
            .unwrap()
            .modified()
            .unwrap(),
        built,
        "the forced checkout rewrote a file it does not change"
    );
}

/// A worktree with an unresolved conflict still has its index refreshed.
#[test]
fn the_index_refreshes_in_a_worktree_with_an_unmerged_file() {
    let scratch = Scratch::new("warm-refresh-unmerged");
    let top = scratch.dir.join("demo");
    repo(&top, "target 1G\n");
    std::fs::write(top.join("both.rs"), "// base\n").unwrap();
    git(&top, &["add", "both.rs"]);
    git(&top, &["commit", "-q", "-m", "Base"]);
    git(&top, &["checkout", "-q", "-b", "other"]);
    std::fs::write(top.join("both.rs"), "// other\n").unwrap();
    git(&top, &["commit", "-q", "-a", "-m", "Other"]);
    git(&top, &["checkout", "-q", "main"]);
    std::fs::write(top.join("both.rs"), "// main\n").unwrap();
    git(&top, &["commit", "-q", "-a", "-m", "Main"]);
    let merged = boards::git(&top)
        .args(["merge", "-q", "other"])
        .output()
        .unwrap();
    assert!(!merged.status.success(), "the merge conflicts");
    refresh_index(&top).unwrap();
}

/// Writes the run of a build script that printed <printed>, in the shared
/// folders layout (build/<package>-<hash>/) when <shared> is set, else in the
/// unit folders layout (build/<package>/<hash>/).
fn build_script_run(profile: &Path, package: &str, hash: &str, shared: bool, printed: &str) {
    if shared {
        let print = profile.join(format!("build/{package}-{hash}/output"));
        std::fs::create_dir_all(print.parent().unwrap()).unwrap();
        std::fs::write(print, printed).unwrap();
        fill_file(
            &profile.join(format!(
                ".fingerprint/{package}-{hash}/run-build-script-build-script-build"
            )),
            1,
        );
    } else {
        let unit = profile.join(format!("build/{package}/{hash}"));
        std::fs::create_dir_all(unit.join("run")).unwrap();
        std::fs::write(unit.join("run/stdout"), printed).unwrap();
        fill_file(
            &unit.join("fingerprint/run-build-script-build-script-build"),
            1,
        );
    }
}

/// Writes into <profile> the runs a clone from <top> must forget and the ones
/// it must keep. Returns the fingerprint folder of each run to forget, then of
/// each to keep.
fn runs_naming(profile: &Path, top: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let top = top.display();
    let dist = format!("cargo:rustc-link-search=native={top}/bae-ffmpeg/dist/lib\n");
    let env = format!("cargo:rustc-env=SOURCE_DIR={top}\n");
    let debug_only = format!("OUT_DIR = Some({top}/target/out)\ncargo:rerun-if-changed=build.rs\n");
    build_script_run(profile, "ffmpeg-sys", "1111111111111111", false, &dist);
    build_script_run(profile, "other-sys", "2222222222222222", false, &env);
    build_script_run(profile, "old-sys", "3333333333333333", true, &dist);
    build_script_run(profile, "quiet-sys", "5555555555555555", false, &debug_only);
    let unit =
        |package: &str, hash: &str| profile.join(format!("build/{package}/{hash}/fingerprint"));
    (
        vec![
            unit("ffmpeg-sys", "1111111111111111"),
            unit("other-sys", "2222222222222222"),
            profile.join(".fingerprint/old-sys-3333333333333333"),
        ],
        vec![unit("quiet-sys", "5555555555555555")],
    )
}

fn assert_runs_forgotten(forgotten: &[PathBuf], kept: &[PathBuf]) {
    for fingerprint in forgotten {
        assert!(
            !fingerprint.exists(),
            "{} names the source checkout's path, so cargo must run its build script again",
            fingerprint.display()
        );
    }
    for fingerprint in kept {
        assert!(
            fingerprint.is_dir(),
            "{} names no path of the source checkout and is still built",
            fingerprint.display()
        );
    }
}

#[test]
fn a_new_target_forgets_the_build_script_runs_that_name_the_sources_paths() {
    let scratch = Scratch::new("warm-forget");
    let tool = scratch.tool(0);
    let (main, source) = warm_main(&scratch, &tool);
    let (forgotten, kept) = runs_naming(&source.join("debug"), &main);
    let new_target = tool.places.root.join("demo/side-1/target");
    let moved = |paths: &[PathBuf]| -> Vec<PathBuf> {
        paths
            .iter()
            .map(|path| new_target.join(path.strip_prefix(&source).unwrap()))
            .collect()
    };

    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            &[main.display().to_string(), "--for".into(), "agent".into()],
        )
        .unwrap(),
    )
    .unwrap();

    assert_runs_forgotten(&moved(&forgotten), &moved(&kept));
    for fingerprint in forgotten.iter().chain(&kept) {
        assert!(
            fingerprint.exists(),
            "the source keeps {}",
            fingerprint.display()
        );
    }
}

#[test]
fn a_new_target_forgets_the_build_script_runs_that_name_any_other_checkout() {
    let scratch = Scratch::new("forget-other-checkouts");
    let tool = scratch.tool(0);
    let (main, source) = warm_main(&scratch, &tool);
    let (trees, builds) = (
        scratch.dir.join("demo-worktrees"),
        tool.places.root.join("demo"),
    );
    let new_root = builds.join("side-1");
    let search = |path: &Path| format!("cargo:rustc-link-search=native={}\n", path.display());
    let runs = [
        (
            "gone-tree",
            true,
            search(&trees.join("side-15/bae-ffmpeg/dist/lib")),
        ),
        (
            "gone-root",
            true,
            search(&builds.join("side-15/target/debug/build/x/out")),
        ),
        ("near-tree", true, search(&trees.join("side-10/dist"))),
        ("main-tree", true, search(&main.join("bae-ffmpeg/dist/lib"))),
        (
            "own-tree",
            false,
            search(&trees.join("side-1/bae-ffmpeg/dist/lib")),
        ),
        (
            "own-root",
            false,
            search(&new_root.join("target/debug/build/x/out")),
        ),
        ("system", false, search(Path::new("/opt/ffmpeg/lib"))),
    ];
    // A unit is named by its hash alone, so each run has its own.
    let hash = |at: usize| format!("{at:016x}");
    for (at, (package, _, printed)) in runs.iter().enumerate() {
        build_script_run(&source.join("debug"), package, &hash(at), false, printed);
    }

    cmd_new(
        &tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            &[main.display().to_string(), "--for".into(), "agent".into()],
        )
        .unwrap(),
    )
    .unwrap();

    for (at, (package, forgotten, _)) in runs.iter().enumerate() {
        let fingerprint = new_root.join(format!(
            "target/debug/build/{package}/{}/fingerprint",
            hash(at)
        ));
        assert_eq!(
            !fingerprint.exists(),
            *forgotten,
            "{package}: a run that names another checkout is forgotten, any other is kept"
        );
    }
}

/// A C library's build script prints a link search into its own OUT_DIR,
/// which in the source's folder names the source checkout. Cargo replaces
/// that OUT_DIR (its `root-output`) with the clone's when it reads the lines,
/// so the clone keeps the run; a run that also names another checkout's
/// sources, or another run's OUT_DIR, is still forgotten.
#[test]
fn a_new_target_keeps_the_runs_that_name_only_their_own_out_dir() {
    let scratch = Scratch::new("warm-own-out-dir");
    let tool = scratch.tool(0);
    let (main, source) = warm_main(&scratch, &tool);
    let profile = source.join("debug");
    // (package, hash, shared layout, OUT_DIR as cargo ran it, lines, forgotten)
    let through_tree = main.join("target/debug/build/aws-lc-sys/1111111111111111/out");
    let in_root = profile.join("build/sqlite-sys-2222222222222222/out");
    let other_run = main.join("target/debug/build/aws-lc-sys/1111111111111111/out/include");
    let runs = [
        (
            "aws-lc-sys",
            "1111111111111111",
            false,
            &through_tree,
            format!(
                "cargo:rustc-link-search=native={0}\ncargo:include={0}/include\n",
                through_tree.display()
            ),
            false,
        ),
        (
            "sqlite-sys",
            "2222222222222222",
            true,
            &in_root,
            format!("cargo:rustc-link-search=native={}\n", in_root.display()),
            false,
        ),
        (
            "ffmpeg-sys",
            "3333333333333333",
            false,
            &main.join("target/debug/build/ffmpeg-sys/3333333333333333/out"),
            format!(
                "cargo:rustc-link-search=native={}/target/debug/build/ffmpeg-sys/3333333333333333/out\ncargo:rustc-link-search=native={}/bae-ffmpeg/dist/lib\n",
                main.display(),
                main.display()
            ),
            true,
        ),
        (
            "uses-aws-lc",
            "4444444444444444",
            false,
            &main.join("target/debug/build/uses-aws-lc/4444444444444444/out"),
            format!("cargo:include={}\n", other_run.display()),
            true,
        ),
    ];
    for (package, hash, shared, out_dir, printed, _) in &runs {
        build_script_run(&profile, package, hash, *shared, printed);
        let root_output = if *shared {
            profile.join(format!("build/{package}-{hash}/root-output"))
        } else {
            profile.join(format!("build/{package}/{hash}/run/root-output"))
        };
        std::fs::write(root_output, out_dir.display().to_string()).unwrap();
    }

    new_worktree(&scratch, &tool, &main);

    let new_profile = tool.places.root.join("demo/side-1/target/debug");
    for (package, hash, shared, _, _, forgotten) in &runs {
        let fingerprint = if *shared {
            new_profile.join(format!(".fingerprint/{package}-{hash}"))
        } else {
            new_profile.join(format!("build/{package}/{hash}/fingerprint"))
        };
        assert_eq!(
            !fingerprint.exists(),
            *forgotten,
            "{package}: only a run that names another checkout outside its own OUT_DIR is forgotten"
        );
    }
}

/// A clone keeps the times of its folders as well as its files, so the build
/// copies in it are as old as their sources say (units' last use is the
/// fingerprint folder's time).
#[test]
fn a_clone_keeps_the_modification_times_of_its_folders() {
    let scratch = Scratch::new("clone-dir-times");
    let from = scratch.dir.join("from");
    let unit = from.join("debug/build/dep/aaaaaaaaaaaaaaaa/fingerprint");
    fill_file(&unit.join("lib-dep"), 1);
    let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for folder in [
        &unit,
        unit.parent().unwrap(),
        &from.join("debug/build/dep"),
        &from,
    ] {
        std::fs::File::open(folder)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
    }
    let to = scratch.dir.join("to");
    clone_dir(&from, &to).unwrap();
    for folder in [
        "debug/build/dep/aaaaaaaaaaaaaaaa/fingerprint",
        "debug/build/dep/aaaaaaaaaaaaaaaa",
        "debug/build/dep",
        "",
    ] {
        assert_eq!(
            std::fs::metadata(to.join(folder))
                .unwrap()
                .modified()
                .unwrap(),
            long_ago,
            "the clone's {folder:?} has a new time"
        );
    }
}

/// Hands a worktree out of <main>, as `builds new` does, and returns its
/// folder.
fn new_worktree(scratch: &Scratch, tool: &Tool, main: &Path) -> PathBuf {
    cmd_new(
        tool,
        &crate::testing::no_ssh(),
        &crate::args::Args::of(crate::command::Command::New, &[main.display().to_string()])
            .unwrap(),
    )
    .unwrap();
    scratch.dir.join("demo-worktrees/side-1")
}

#[test]
fn a_target_the_cleanup_emptied_after_the_hand_out_is_filled_when_a_build_starts() {
    let scratch = Scratch::new("warm-emptied");
    let tool = scratch.tool(0);
    let (main, _) = warm_main(&scratch, &tool);
    let side = new_worktree(&scratch, &tool, &main);
    let target = tool.places.root.join("demo/side-1/target");
    std::fs::remove_dir_all(&target).unwrap();
    std::fs::create_dir(&target).unwrap();

    // What a run of `builds cargo` calls.
    fill(
        &tool,
        &Checkout::find(&side.display().to_string()).unwrap(),
        Waits::For("target"),
    )
    .unwrap();
    assert!(target.join("debug/deps/libdep-1.rlib").is_file());
    assert!(
        target
            .join("debug/.fingerprint/dep-1/fingerprint")
            .is_file()
    );
}

/// A worktree whose Swift build folder holds a build keeps its file times when
/// its emptied `target` is filled: Xcode and SwiftPM read a changed time as a
/// changed file, so matching the source's times would compile every Swift
/// file again.
#[test]
fn a_filled_target_keeps_the_file_times_when_another_folder_holds_a_build() {
    let scratch = Scratch::new("warm-built-swift");
    let tool = scratch.tool(0);
    let (main, _) = warm_main_with(
        &scratch,
        &tool,
        "target 1G\nmac/.build 1G  lane mac\n",
        &[("mac/App.swift", "let app = 1\n")],
    );
    let built = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    File::open(main.join("mac/App.swift"))
        .unwrap()
        .set_modified(built)
        .unwrap();
    let side = new_worktree(&scratch, &tool, &main);
    let side_root = tool.places.root.join("demo/side-1");
    fill_file(&side_root.join("mac/.build/debug/App"), 8);
    let target = side_root.join("target");
    std::fs::remove_dir_all(&target).unwrap();
    std::fs::create_dir(&target).unwrap();
    let own = std::time::UNIX_EPOCH + std::time::Duration::from_secs(2_000_000);
    File::open(side.join("mac/App.swift"))
        .unwrap()
        .set_modified(own)
        .unwrap();

    fill(
        &tool,
        &Checkout::find(&side.display().to_string()).unwrap(),
        Waits::For("target"),
    )
    .unwrap();
    assert!(target.join("debug/deps/libdep-1.rlib").is_file());
    assert_eq!(
        std::fs::metadata(side.join("mac/App.swift"))
            .unwrap()
            .modified()
            .unwrap(),
        own,
        "the Swift build's file took the source's time"
    );
}

/// `builds new` holds the repo's picking lock, and an app build that holds
/// its own worktree's guard runs `builds setup` in a job worktree: neither
/// waits for a busy source, so the folder stays empty for the first `builds
/// cargo` run there.
#[test]
fn new_leaves_the_target_empty_while_every_source_builds() {
    let scratch = Scratch::new("warm-new-busy");
    let tool = scratch.tool(0);
    let (main, source) = warm_main(&scratch, &tool);
    let root = source.parent().unwrap().to_path_buf();
    let build = lock_creating(&root.join(GUARD), libc::LOCK_EX).unwrap();
    new_worktree(&scratch, &tool, &main);
    let target = tool.places.root.join("demo/side-1/target");
    assert!(is_empty_dir(&target).unwrap());
    drop(build);
}

#[test]
fn setup_fills_an_empty_target_and_leaves_a_built_one() {
    let scratch = Scratch::new("warm-setup");
    let tool = scratch.tool(0);
    let (main, _) = warm_main(&scratch, &tool);
    let side = new_worktree(&scratch, &tool, &main);
    let target = tool.places.root.join("demo/side-1/target");
    let checkout = Checkout::find(&side.display().to_string()).unwrap();
    fill_file(&target.join("debug/own"), 4);
    std::fs::remove_dir_all(target.join("debug/deps")).unwrap();
    setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
    assert!(target.join("debug/own").is_file());
    assert!(!target.join("debug/deps").exists());

    std::fs::remove_dir_all(&target).unwrap();
    std::fs::create_dir(&target).unwrap();
    setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
    assert!(target.join("debug/deps/libdep-1.rlib").is_file());
}

/// A Gradle project's `.gradle` and `build` folders read as up to date at a
/// new path, so a new worktree gets them from a sibling; an Xcode or SwiftPM
/// `.build` compiles everything again at a new path, so it stays empty.
#[test]
fn a_gradle_projects_folders_are_cloned_and_an_xcode_build_folder_is_not() {
    let scratch = Scratch::new("warm-gradle");
    let tool = scratch.tool(0);
    let (main, _) = warm_main_with(
        &scratch,
        &tool,
        "target 1G\nandroid/.gradle 1G  lane android\nandroid/app/build 1G  lane android\nandroid/lib/build 1G  lane android\nmac/.build 1G  lane mac\n",
        &[
            ("android/settings.gradle.kts", "include(\":app\")\n"),
            ("android/app/build.gradle.kts", "plugins {}\n"),
            ("android/lib/build.gradle.kts", "plugins {}\n"),
            ("mac/Package.swift", "// swift-tools-version:5.9\n"),
        ],
    );
    let root = tool.places.root.join("demo/main");
    let history = "android/.gradle/8.10.2/executionHistory/executionHistory.bin";
    let output = "android/app/build/intermediates/classes.jar";
    fill_file(&root.join(history), 8);
    fill_file(&root.join(output), 8);
    fill_file(&root.join("mac/.build/debug/App"), 8);
    new_worktree(&scratch, &tool, &main);
    let side_root = tool.places.root.join("demo/side-1");
    assert!(side_root.join(history).is_file());
    assert!(side_root.join(output).is_file());
    assert!(
        is_empty_dir(&side_root.join("android/lib/build")).unwrap(),
        "a folder the source never built stays empty"
    );
    assert!(is_empty_dir(&side_root.join("mac/.build")).unwrap());
    assert!(side_root.join("target/debug/deps/libdep-1.rlib").is_file());
}

#[test]
fn a_folder_is_of_the_gradle_project_whose_scripts_are_beside_it() {
    let scratch = Scratch::new("warm-gradle-project");
    let top = &scratch.dir;
    for script in [
        "android/settings.gradle.kts",
        "android/app/build.gradle.kts",
        "solo/build.gradle",
    ] {
        fill_file(&top.join(script), 1);
    }
    let project = |path: &str| gradle_project(top, path);
    assert_eq!(project("android/.gradle"), Some(PathBuf::from("android")));
    assert_eq!(project("android/app/build"), Some(PathBuf::from("android")));
    assert_eq!(project("solo/build"), Some(PathBuf::from("solo")));
    assert_eq!(project("android/debug-symbols"), None);
    assert_eq!(project("mac/.build"), None);
    assert_eq!(project("target"), None);
}

#[test]
fn an_empty_lane_folder_is_cloned_from_a_siblings_and_other_folders_are_not() {
    let scratch = Scratch::new("warm-lane");
    let tool = scratch.tool(0);
    let (main, _) = warm_main_dirs(
        &scratch,
        &tool,
        "target 1G\ntarget-ios 1G  lane ios\nplain 1G\n",
    );
    let root = tool.places.root.join("demo/main");
    fill_file(
        &root.join("target-ios/aarch64-apple-ios/debug/.fingerprint/dep-2/fingerprint"),
        8,
    );
    fill_file(&root.join("plain/file"), 8);
    let side = new_worktree(&scratch, &tool, &main);
    let side_root = tool.places.root.join("demo/side-1");
    assert!(
        side_root
            .join("target-ios/aarch64-apple-ios/debug/.fingerprint/dep-2/fingerprint")
            .is_file()
    );
    assert!(side_root.join("target/debug/deps/libdep-1.rlib").is_file());
    assert!(!side_root.join("plain/file").exists());
    drop(side);
}
