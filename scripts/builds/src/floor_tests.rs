use super::*;
use crate::checkout::{Checkout, all_roots};
use crate::claim::write_claim;
use crate::prune::Run;
use crate::testing::{Scratch, age_all, fill, git, repo};

/// A repo `demo` at <main> with <manifest> as its `.build-dirs`, pushed to a
/// bare origin, so builds can tell which of its worktrees are free.
fn pushed_repo(scratch: &Scratch, main: &std::path::Path, manifest: &str) {
    repo(main, manifest);
    let origin = scratch.dir.join("origin.git");
    git(
        &scratch.dir,
        &["init", "-q", "--bare", &origin.display().to_string()],
    );
    git(
        main,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(main, &["push", "-q", "origin", "main"]);
}

/// main, a claimed side-1 and a free side-2, each with 2 MiB in a target
/// folder nothing wrote to for two hours.
fn three_checkouts(scratch: &Scratch, tool: &Tool) {
    let main = scratch.dir.join("demo");
    pushed_repo(scratch, &main, "target 1G\n");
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

/// Under the floor, the floor retires the free side-2 whole and deletes the
/// idle folder of side-1, which stays as the repo's long-lived worktree, but
/// keeps main's.
#[test]
fn under_the_floor_free_worktrees_go_and_idle_folders_of_side_worktrees_but_main_stays() {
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
    assert!(
        !scratch.dir.join("demo-worktrees/side-2").exists() && !root.join("side-2").exists(),
        "the free side-2 was not retired"
    );
    assert!(
        !root.join("side-1/target/blob").exists(),
        "the idle folder of side-1 was kept"
    );
    assert!(
        root.join("side-1/target").is_dir(),
        "the deleted folder of side-1 was not recreated"
    );
}

/// Above the floor the floor deletes nothing, even under the floor plus its
/// margin: builds keeps build output until the volume is under the floor.
#[test]
fn above_the_floor_nothing_goes() {
    let scratch = Scratch::new("floor-target");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    // No volume is under a floor of 0, and none has 1 EiB free.
    let mut tool = scratch.tool(0);
    tool.rules.floor_margin_kib = 1 << 50;
    let roots = all_roots(&tool.places).unwrap();
    let root = tool.places.root.join("demo");
    keep_floor(&tool, &roots, Run::Real).unwrap();
    for checkout in ["main", "side-1", "side-2"] {
        assert!(
            root.join(checkout).join("target/blob").exists(),
            "the floor deleted {checkout}'s folder above the floor"
        );
    }
}

/// A dry run under the floor deletes nothing.
#[test]
fn a_dry_run_deletes_nothing() {
    let scratch = Scratch::new("floor-dry");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Dry).unwrap();
    let root = tool.places.root.join("demo");
    for checkout in ["main", "side-1", "side-2"] {
        assert!(
            root.join(checkout).join("target/blob").exists(),
            "a dry run deleted {checkout}'s folder"
        );
    }
}

/// Two job worktrees, remote-side-1 and remote-side-2, each with an idle
/// target folder; a job claims remote-side-2.
fn job_worktrees(scratch: &Scratch, tool: &Tool) {
    let main = scratch.dir.join("demo");
    pushed_repo(scratch, &main, "target 1G\n");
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
        crate::setup::setup(tool, &crate::testing::no_ssh(), &checkout).unwrap();
        let target = checkout.build_root(&tool.places).join("target");
        fill(&target.join("blob"), 2048);
        age_all(&target, 2);
    }
    // A job claims remote-side-2, as the claim script does.
    std::fs::create_dir(scratch.dir.join("demo-worktrees/remote-side-2.job")).unwrap();
}

/// The floor counts a job worktree that a job claims, and a side worktree
/// that an agent claims, as held, and deletes their build output only after
/// everything that nothing holds; a free worktree is retired whole instead.
#[test]
fn claimed_worktrees_come_after_the_rest() {
    let scratch = Scratch::new("floor-claimed");
    let tool = scratch.tool(0);
    job_worktrees(&scratch, &tool);
    let roots = all_roots(&tool.places).unwrap();
    let retiring = Retiring::read(&tool, &roots).unwrap();
    let worktrees = Worktrees::read(&roots, &retiring).unwrap();
    let root = tool.places.root.join("demo");
    assert_eq!(worktrees.unclaimed, [root.join("remote-side-1/target")]);
    assert_eq!(worktrees.claimed, [root.join("remote-side-2/target")]);
}

/// `delete_lru` deletes the least recently used candidate first, skips one
/// used in the last FLOOR_IDLE_MINUTES, and stops once the volume has the
/// target free.
#[test]
fn the_least_recently_used_goes_first_and_the_floor_stops_at_the_target() {
    let scratch = Scratch::new("floor-lru");
    let tool = scratch.tool(0);
    let folder = |name: &str, hours: u64| {
        let path = scratch.dir.join(name);
        fill(&path.join("blob"), 2048);
        age_all(&path, hours);
        path
    };
    let (oldest, older, recent) = (folder("oldest", 3), folder("older", 2), folder("recent", 0));
    let candidates: Vec<Candidate> = [&recent, &older, &oldest]
        .into_iter()
        .zip([0, 2, 3])
        .map(|(path, hours)| Candidate {
            what: What::Folder {
                path: path.clone(),
                recreate: Recreate::No,
            },
            kib: 2048,
            used: tool.now - hours * 3600,
        })
        .collect();
    let retiring = Retiring::read(&tool, &[]).unwrap();
    // Any volume has 2 MiB free once the first deletion is read.
    let mut free = Free {
        tool: &tool,
        run: Run::Real,
        kib: 0,
        counted: BTreeMap::new(),
    };
    let users = Users {
        retiring: &retiring,
        roots: &[],
        gradle_daemons: &|| Ok(false),
    };
    delete_lru(&tool, &users, &mut free, 2048, candidates).unwrap();
    assert!(!oldest.exists(), "the least recently used folder was kept");
    assert!(older.exists(), "the floor deleted past its target");
    assert!(recent.exists());
}

/// A dry run counts a build copy once: a folder deleted whole after its
/// copies takes only the rest of its measure, as a real run would read it.
#[test]
fn a_dry_run_counts_a_folders_copies_once() {
    let scratch = Scratch::new("floor-dry-count");
    let tool = scratch.tool(0);
    let folder = scratch.dir.join("side-3/target");
    let copy = Candidate {
        what: What::Copy {
            folder: folder.clone(),
            paths: vec![folder.join("debug/.fingerprint/a-0123")],
        },
        kib: 600,
        used: 0,
    };
    let whole = Candidate {
        what: What::Folder {
            path: folder.clone(),
            recreate: Recreate::Yes,
        },
        kib: 1000,
        used: 0,
    };
    let mut free = Free {
        tool: &tool,
        run: Run::Dry,
        kib: 0,
        counted: BTreeMap::new(),
    };
    assert_eq!(free.takes(&copy), 600);
    assert_eq!(free.takes(&whole), 400, "the folder counted its copy again");
    let mut real = Free {
        tool: &tool,
        run: Run::Real,
        kib: 0,
        counted: BTreeMap::new(),
    };
    assert_eq!(real.takes(&copy), 600);
    assert_eq!(real.takes(&whole), 1000, "a real run measures what is left");
}

/// A cargo folder loses its least recently used build copies one by one, and
/// a copy used in the last FLOOR_IDLE_MINUTES stays, with its folder.
#[test]
fn build_copies_go_one_by_one_and_a_recent_one_stays() {
    let scratch = Scratch::new("floor-copies");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    pushed_repo(&scratch, &main, "target 1G\n");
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
    crate::setup::setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
    write_claim(&checkout, "agent A", tool.now, None).unwrap();
    let debug = checkout.build_root(&tool.places).join("target/debug");
    let copy = |name: &str, hash: &str, hours: u64| {
        let fingerprint = debug.join(format!(".fingerprint/{name}-{hash}"));
        fill(&fingerprint.join(format!("lib-{name}")), 1);
        let rlib = debug.join(format!("deps/lib{name}-{hash}.rlib"));
        fill(&rlib, 2048);
        age_all(&fingerprint, hours);
        crate::testing::age(&rlib, hours);
        rlib
    };
    let old = copy("old", "0123456789abcdef", 2);
    let new = copy("new", "fedcba9876543210", 0);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Real).unwrap();
    assert!(!old.exists(), "an idle build copy was kept");
    assert!(new.exists(), "a build copy used lately was deleted");
}

/// Under the floor, the floor deletes the shared caches' entries that nothing
/// wrote to lately, and keeps the rest of each cache, such as Gradle's
/// settings, an entry written lately, and sccache's cache, which counts its
/// own files.
#[test]
fn under_the_floor_idle_cache_entries_go_but_settings_and_sccache_stay() {
    let scratch = Scratch::new("floor-capacity");
    let tool = scratch.tool(0);
    repo(&scratch.dir.join("demo"), "target 1G\n");
    let caches = tool.places.caches();
    let module = caches.join("gradle/caches/modules-2/files-2.1/g/m/1.0/sha");
    fill(&module.join("m.jar"), 2048);
    fill(&caches.join("gradle/gradle.properties"), 1);
    fill(&caches.join("sccache/a/b/old"), 2048);
    age_all(&caches, 2);
    let fresh = caches.join("gradle/caches/build-cache-1/0123");
    fill(&fresh, 64);
    fill(&caches.join("sccache/a/c/new"), 64);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor_with(&tool, &roots, Run::Real, &|| Ok(false)).unwrap();
    assert!(!module.exists(), "an idle cache entry was kept");
    assert!(
        caches.join("gradle/gradle.properties").exists(),
        "the floor deleted a cache's settings"
    );
    assert!(fresh.exists(), "the floor deleted an entry written lately");
    assert!(
        caches.join("sccache/a/b/old").exists(),
        "the floor deleted sccache's output, which the server still counts"
    );
}

/// Under the floor, a DerivedData entry whose `info.plist` names a workspace
/// in a main checkout stays, and one of a side worktree's workspace goes.
#[cfg(target_os = "macos")]
#[test]
fn main_checkouts_derived_data_stays() {
    let scratch = Scratch::new("floor-derived");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let entry = |name: &str, workspace: &std::path::Path| {
        let path = tool.places.derived_data().join(name);
        fill(&path.join("Build/blob"), 2048);
        std::fs::write(
            path.join("info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>WorkspacePath</key>\n\t<string>{}</string>\n</dict>\n</plist>\n",
                workspace.display()
            ),
        )
        .unwrap();
        age_all(&path, 2);
        path
    };
    let top = |name: &str| {
        Checkout::find(&scratch.dir.join(name).display().to_string())
            .unwrap()
            .top
    };
    let main = entry("demo-main", &top("demo").join("demo.xcodeproj"));
    let side = entry(
        "demo-side",
        &top("demo-worktrees/side-1").join("demo.xcodeproj"),
    );
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, Run::Real).unwrap();
    assert!(
        main.join("Build/blob").exists(),
        "the floor deleted main's DerivedData"
    );
    assert!(
        !side.exists(),
        "the floor kept a side worktree's idle DerivedData"
    );
}

/// Under the floor, an idle shared cache entry stays while any build on the
/// host holds its checkout's guard, since the build may read it in a later
/// step, and goes once no build does.
#[test]
fn cache_entries_stay_while_a_build_runs() {
    let scratch = Scratch::new("floor-entry-guard");
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\n");
    let checkout = Checkout::find(&main.display().to_string()).unwrap();
    crate::setup::setup(&tool, &crate::testing::no_ssh(), &checkout).unwrap();
    let module = tool
        .places
        .caches()
        .join("gradle/caches/modules-2/files-2.1/g/m/1.0/sha");
    fill(&module.join("m.jar"), 2048);
    age_all(&module, 2);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    let guard = crate::units::hold_guard(&tool.places, Some(&checkout)).unwrap();
    assert!(guard.is_some());
    keep_floor_with(&tool, &roots, Run::Real, &|| Ok(false)).unwrap();
    assert!(
        module.exists(),
        "the floor deleted an entry while a build ran"
    );
    drop(guard);
    keep_floor_with(&tool, &roots, Run::Real, &|| Ok(false)).unwrap();
    assert!(
        !module.exists(),
        "the floor kept an idle entry once no build ran"
    );
}

/// A free side worktree's build folders are parts of the floor's second step
/// like any unclaimed worktree's, so its old builds go one by one, and the
/// floor retires the worktree only in a later step.
#[test]
fn a_free_worktrees_builds_go_before_the_worktree() {
    let scratch = Scratch::new("floor-free-parts");
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let roots = all_roots(&tool.places).unwrap();
    let retiring = Retiring::read(&tool, &roots).unwrap();
    let free = retiring.free_worktrees(&tool, &roots).unwrap();
    assert_eq!(free.len(), 1, "side-2 is free");
    let worktrees = Worktrees::read(&roots, &retiring).unwrap();
    let side2 = tool.places.root.join("demo/side-2/target");
    assert!(worktrees.unclaimed.contains(&side2));
    let parts = unclaimed_parts(&tool, &worktrees, &[]).unwrap();
    assert!(
        parts
            .iter()
            .any(|part| matches!(&part.what, What::Folder { path, .. } if *path == side2)),
        "side-2's folder is no part of the second step"
    );
    assert!(
        !parts.iter().any(|part| matches!(part.what, What::Free(_))),
        "the second step retires a worktree"
    );
    let retired = to_retire(&tool, free).unwrap();
    assert!(matches!(
        &retired[..],
        [Candidate {
            what: What::Free(_),
            ..
        }]
    ));
}

/// Under the floor, Gradle's cache keeps its entries while a Gradle daemon of
/// builds runs on the host, and another cache's idle entry goes.
#[test]
fn gradle_entries_stay_while_a_gradle_daemon_of_builds_runs() {
    let scratch = Scratch::new("floor-gradle-daemons");
    let tool = scratch.tool(0);
    repo(&scratch.dir.join("demo"), "target 1G\n");
    let caches = tool.places.caches();
    let module = caches.join("gradle/caches/modules-2/files-2.1/g/m/1.0/sha");
    fill(&module.join("m.jar"), 2048);
    let packages = caches.join("swift-packages/demo-0123");
    fill(&packages.join("p"), 2048);
    age_all(&caches, 2);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor_with(&tool, &roots, Run::Real, &|| Ok(true)).unwrap();
    assert!(
        module.exists(),
        "the floor deleted Gradle's entry under a daemon"
    );
    assert!(
        !packages.exists(),
        "the floor kept another cache's idle entry"
    );
}

/// Sets the access and modification times of the file <path> <hours> back.
fn used_hours_ago(path: &std::path::Path, hours: u64) {
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(hours * 3600);
    let times = std::fs::FileTimes::new()
        .set_accessed(when)
        .set_modified(when);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(times)
        .unwrap();
}

/// Under the floor, the shared compile cache loses its files that no
/// compile used lately, and keeps one used lately.
#[test]
fn under_the_floor_idle_files_of_the_shared_compile_cache_go() {
    let scratch = Scratch::new("floor-shared-cache");
    let tool = scratch.tool(0);
    repo(&scratch.dir.join("demo"), "target 1G\n");
    let dir = crate::shared_cache::data_dir(&tool.places.caches());
    let (old, new) = (dir.join("a/b/old"), dir.join("a/c/new"));
    fill(&old, 2048);
    fill(&new, 64);
    used_hours_ago(&old, 2);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor_with(&tool, &roots, Run::Real, &|| Ok(false)).unwrap();
    assert!(
        !old.exists(),
        "the floor kept an idle file of the shared cache"
    );
    assert!(
        new.exists(),
        "the floor deleted a file a compile used lately"
    );
}

/// Under the floor, a compile mirror loses its files that no compile read
/// lately, and the floor leaves a staging folder to the prune.
#[test]
fn under_the_floor_idle_files_of_the_compile_mirrors_go() {
    let scratch = Scratch::new("floor-compile-mirror");
    let tool = scratch.tool(0);
    repo(&scratch.dir.join("demo"), "target 1G\n");
    let mirror = crate::rustc_wrapper::compile_mirror::mirror(&tool.places, "mac");
    let (old, new) = (mirror.join("u/a/old.rlib"), mirror.join("u/a/new.rlib"));
    let staged = mirror.join(".staging-1-2/u/a/half.rlib");
    for (path, kib) in [(&old, 2048), (&new, 64), (&staged, 2048)] {
        fill(path, kib);
    }
    used_hours_ago(&old, 2);
    used_hours_ago(&staged, 2);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor_with(&tool, &roots, Run::Real, &|| Ok(false)).unwrap();
    assert!(!old.exists(), "the floor kept an idle file of a mirror");
    assert!(
        new.exists(),
        "the floor deleted a file a compile read lately"
    );
    assert!(
        staged.exists(),
        "the floor deleted a file of a staging folder"
    );
}

/// Under the floor, the step store and the hit store lose their units that
/// no build used lately, each whole, and a unit that a reader holds stays.
#[test]
fn under_the_floor_idle_units_of_the_step_and_hit_stores_go() {
    let scratch = Scratch::new("floor-store-units");
    let tool = scratch.tool(0);
    repo(&scratch.dir.join("demo"), "target 1G\n");
    let steps = crate::step_store::root(&tool.places);
    let unit = |folder: std::path::PathBuf, file: &str| {
        fill(&folder.join("files/blob"), 2048);
        fill(&folder.join(file), 1);
        age_all(&folder, 2);
        folder
    };
    let idle = unit(steps.join("bridge/0123456789abcdef"), "used");
    let read = unit(steps.join("bridge/fedcba9876543210"), "used");
    let record = unit(
        crate::rustc_wrapper::compile_hits::root(&tool.places).join("ab/abcdef/012345"),
        "compile.json",
    );
    let reader = std::fs::File::open(read.join("used")).unwrap();
    assert!(crate::flock::try_lock(&reader, libc::LOCK_SH, &read.join("used")).unwrap());
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor_with(&tool, &roots, Run::Real, &|| Ok(false)).unwrap();
    assert!(
        !idle.exists(),
        "the floor kept an idle key of the step store"
    );
    assert!(
        !record.exists(),
        "the floor kept an idle record of the hit store"
    );
    assert!(
        read.join("files/blob").exists(),
        "the floor deleted a key a reader holds"
    );
    drop(reader);
}
