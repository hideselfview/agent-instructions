use super::*;
use crate::checkout::{Checkout, all_roots};
use crate::claim::write_claim;
use crate::prune::Run;
use crate::testing::{Scratch, age_all, fill, git, live_checkouts, repo};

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
        crate::setup::setup(tool, &checkout).unwrap();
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

/// Under the floor, the floor retires the free side-2 whole, and keeps the
/// claimed side-1 and main.
#[test]
fn under_the_floor_free_worktrees_go_but_claimed_ones_and_main_stay() {
    let scratch = Scratch::new("floor");
    // Set up while the floor is out of the way, then raise it past any disk.
    let tool = scratch.tool(0);
    three_checkouts(&scratch, &tool);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, &live_checkouts(&roots), Run::Real).unwrap();
    let root = tool.places.root.join("demo");
    for checkout in ["main", "side-1"] {
        assert!(
            root.join(checkout).join("target/blob").exists(),
            "the floor deleted {checkout}'s folder"
        );
    }
    assert!(
        !scratch.dir.join("demo-worktrees/side-2").exists() && !root.join("side-2").exists(),
        "the free side-2 was not retired"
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
    keep_floor(&tool, &roots, &live_checkouts(&roots), Run::Real).unwrap();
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
    keep_floor(&tool, &roots, &live_checkouts(&roots), Run::Dry).unwrap();
    let root = tool.places.root.join("demo");
    for checkout in ["main", "side-1", "side-2"] {
        assert!(
            root.join(checkout).join("target/blob").exists(),
            "a dry run deleted {checkout}'s folder"
        );
    }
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
            what: What::Folder { path: path.clone() },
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
    };
    let users = Users {
        retiring: &retiring,
        roots: &[],
    };
    delete_lru(&tool, &users, &mut free, 2048, candidates).unwrap();
    assert!(!oldest.exists(), "the least recently used folder was kept");
    assert!(older.exists(), "the floor deleted past its target");
    assert!(recent.exists());
}

/// Under the floor, the floor deletes the shared caches' entries that nothing
/// wrote to lately, and keeps the rest of each cache, such as Gradle's
/// settings and an entry written lately.
#[test]
fn under_the_floor_idle_cache_entries_go_but_settings_stay() {
    let scratch = Scratch::new("floor-capacity");
    let tool = scratch.tool(0);
    repo(&scratch.dir.join("demo"), "target 1G\n");
    let caches = tool.places.caches();
    let module = caches.join("gradle/caches/modules-2/files-2.1/g/m/1.0/sha");
    fill(&module.join("m.jar"), 2048);
    fill(&caches.join("gradle/gradle.properties"), 1);
    age_all(&caches, 2);
    let fresh = caches.join("gradle/caches/build-cache-1/0123");
    fill(&fresh, 64);
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, &live_checkouts(&roots), Run::Real).unwrap();
    assert!(!module.exists(), "an idle cache entry was kept");
    assert!(
        caches.join("gradle/gradle.properties").exists(),
        "the floor deleted a cache's settings"
    );
    assert!(fresh.exists(), "the floor deleted an entry written lately");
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
    keep_floor(&tool, &roots, &live_checkouts(&roots), Run::Real).unwrap();
    assert!(
        main.join("Build/blob").exists(),
        "the floor deleted main's DerivedData"
    );
    assert!(
        !side.exists(),
        "the floor kept a side worktree's idle DerivedData"
    );
}

/// Under the floor, the step store loses its units that no build used
/// lately, each whole, and a unit that a reader holds stays.
#[test]
fn under_the_floor_idle_units_of_the_step_store_go() {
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
    let reader = std::fs::File::open(read.join("used")).unwrap();
    assert!(crate::flock::try_lock(&reader, libc::LOCK_SH, &read.join("used")).unwrap());
    let tool = scratch.tool(1 << 30);
    let roots = all_roots(&tool.places).unwrap();
    keep_floor(&tool, &roots, &live_checkouts(&roots), Run::Real).unwrap();
    assert!(
        !idle.exists(),
        "the floor kept an idle key of the step store"
    );
    assert!(
        read.join("files/blob").exists(),
        "the floor deleted a key a reader holds"
    );
    drop(reader);
}
