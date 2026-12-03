use super::*;
use crate::lock::{Where, take_where};
use crate::testing::Scratch;
use std::os::unix::fs::PermissionsExt;
use std::sync::mpsc::channel;
use std::time::Duration;

/// A host m1 whose answer to builds' question about its cores, load and disk
/// is the file `probe` in the scratch folder, and whose other commands run in
/// the folder `host-home` as its home, with no build volume.
struct World {
    scratch: Scratch,
    places: Places,
    ssh: Ssh,
}

impl World {
    fn new(name: &str, android: &str) -> World {
        let scratch = Scratch::new(name);
        let places = scratch.places();
        std::fs::create_dir_all(places.root.join("demo")).unwrap();
        std::fs::create_dir_all(&places.home).unwrap();
        std::fs::create_dir_all(scratch.dir.join("host-home/dev")).unwrap();
        std::fs::write(places.app_checkouts_file("demo", Lane::ANDROID), android).unwrap();
        let program = scratch.dir.join("ssh");
        std::fs::write(
            &program,
            format!(
                r#"#!/bin/sh
while [ $# -gt 0 ]; do
  case "$1" in
    -o) shift 2;;
    -*) shift;;
    *) break;;
  esac
done
shift
case "$*" in
  *hw.ncpu*) cat '{probe}'; exit 0;;
esac
cd '{home}' && HOME='{home}' BUILDS_VOLUME='{home}/no-volume' exec sh -c "$*"
"#,
                probe = scratch.dir.join("probe").display(),
                home = scratch.dir.join("host-home").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ssh = crate::testing::ssh_at(&program);
        let world = World {
            scratch,
            places,
            ssh,
        };
        world.host_has(10, 2.0, 900_000_000);
        crate::host::add(&world.places, &world.ssh, "m1", "user@m1").unwrap();
        world
    }

    /// Makes m1 say it has <cores>, a one-minute load of <load> and
    /// <free_kib> of disk free.
    fn host_has(&self, cores: u32, load: f64, free_kib: u64) {
        let idle = (100.0 - 100.0 * load / f64::from(cores)).max(0.0);
        std::fs::write(
            self.scratch.dir.join("probe"),
            format!("os=Darwin\narch=arm64\ncores={cores}\nload={load} 0 0\nfree_kib={free_kib}\ncpu_idle_percent={idle}\nmemory_free_percent=80\nmemory_available_kib=33554432\nswap_used_mib=0\nmemory_pressure_level=1\nprocs=300\nmax_procs=8000\n"),
        )
        .unwrap();
    }

    /// Reserves <cores> of <host> (reservations.rs) as a build step of this
    /// process does, until the returned value drops.
    fn reserve(&self, host: &str, cores: u32) -> Reserved {
        let dir = crate::reservations::dir_of(&self.places);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("reserved.{}.{}", std::process::id(), cores));
        std::fs::write(&path, format!("{host}\t{cores}\t0\ta test's step\n")).unwrap();
        Reserved(path)
    }

    fn at(&self, lane: Lane) -> RepoLane<'_> {
        RepoLane {
            places: &self.places,
            ssh: &self.ssh,
            repo: "demo",
            lane,
        }
    }

    fn set(&self) -> Vec<AppCheckout> {
        self.places
            .app_checkouts_recorded("demo", Lane::ANDROID)
            .unwrap()
    }

    fn entries(&self) -> Vec<String> {
        self.set()
            .into_iter()
            .map(AppCheckout::into_entry)
            .collect()
    }

    /// Takes a lock of the android lane on a thread of its own, as a build
    /// that may take a checkout on a host; sends the checkout once it holds
    /// it, and frees it when told to.
    fn build_on_thread(
        &self,
        said: std::sync::mpsc::Sender<String>,
    ) -> std::sync::mpsc::Sender<()> {
        let (free, freed) = channel::<()>();
        let (places, ssh) = (self.places.clone(), self.ssh.clone());
        std::thread::spawn(move || {
            let held =
                take_where(&places, &ssh, "demo", Lane::ANDROID, Where::Anywhere, 0).unwrap();
            said.send(held.checkout.clone()).unwrap();
            freed.recv().unwrap();
            held.release();
        });
        free
    }
}

/// A reservation a test made, which ends when dropped.
struct Reserved(std::path::PathBuf);

impl Drop for Reserved {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).unwrap();
    }
}

/// What `fitting_hosts` is told of <unreserved> cores on hosts, with
/// `Room::Required`, and no host refusing or cloning.
fn judged(unreserved: &[(String, u32)]) -> Judged<'_> {
    Judged {
        refusing: &[],
        cloning: &[],
        unreserved,
        room: Room::Required,
    }
}

/// Whether `grow` added a checkout.
fn grow(at: RepoLane, floor_kib: u64, now: i64) -> Result<bool> {
    Ok(super::grow(at, floor_kib, now)? == Grew::Added)
}

/// The time the sizing tests pass as now, in seconds since 1970.
const NOW: i64 = 1_800_000_000;

fn hours_ago(hours: i64) -> i64 {
    NOW - hours * 3600
}

#[test]
fn a_build_that_waits_adds_a_checkout_on_a_host_with_room_and_builds_there() {
    let world = World::new("size-grow", "m1:app-1\n");
    let first = take_where(
        &world.places,
        &world.ssh,
        "demo",
        Lane::ANDROID,
        Where::Anywhere,
        0,
    )
    .unwrap();
    assert_eq!(first.checkout, "m1:app-1");
    let (said, heard) = channel();
    let free = world.build_on_thread(said);
    let took = heard.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(took, "m1:builds-android-1");
    let set = world.set();
    assert_eq!(set[0], AppCheckout::by_person("m1:app-1").unwrap());
    let AddedBy::Builds { why, .. } = &set[1].added_by else {
        panic!("builds added it: {set:?}");
    };
    assert!(
        why.contains("1 build waited") && why.contains("host m1 had 10 of 10 cores unreserved"),
        "{why}"
    );
    free.send(()).unwrap();
    first.release();
}

#[test]
fn two_builds_that_wait_at_once_each_add_a_checkout_of_their_own() {
    let world = World::new("size-race", "m1:app-1\n");
    // One build holds m1:app-1, and two wait behind it.
    let dir = world.places.root.join("demo/app-android.queue");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("order"), "1-1\n2-1\n3-1\n").unwrap();
    let start = std::sync::Barrier::new(2);
    let (said, heard) = channel();
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let (start, said, at) = (&start, said.clone(), world.at(Lane::ANDROID));
            scope.spawn(move || {
                start.wait();
                said.send(grow(at, 0, NOW).unwrap()).unwrap();
            });
        }
    });
    assert_eq!([heard.recv().unwrap(), heard.recv().unwrap()], [true, true]);
    let mut entries = world.entries();
    entries.sort();
    assert_eq!(
        entries,
        ["m1:app-1", "m1:builds-android-1", "m1:builds-android-2"]
    );
    let queue = Queue::of(&world.places, "demo", Lane::ANDROID);
    assert!(
        queue.order().unwrap().len() <= queue.pool_size().unwrap(),
        "the lane has a checkout for each build in line"
    );
}

#[test]
fn a_lane_at_its_cap_or_a_host_with_no_room_gets_no_checkout() {
    let full: String = (1..=LANE_CAP).map(|n| format!("m1:app-{n}\n")).collect();
    let world = World::new("size-cap", &full);
    let queue = Queue::of(&world.places, "demo", Lane::ANDROID);
    std::fs::create_dir_all(world.places.root.join("demo/app-android.queue")).unwrap();
    let order: String = (1..=LANE_CAP + 2).map(|n| format!("{n}-1\n")).collect();
    std::fs::write(
        world.places.root.join("demo/app-android.queue/order"),
        order,
    )
    .unwrap();
    assert_eq!(queue.order().unwrap().len() - queue.pool_size().unwrap(), 2);
    let grown = grow(world.at(Lane::ANDROID), 0, NOW).unwrap();
    assert!(!grown, "the lane has its cap");
    assert_eq!(world.entries().len(), LANE_CAP);

    std::fs::write(
        world.places.app_checkouts_file("demo", Lane::ANDROID),
        "m1:app-1\n",
    )
    .unwrap();
    {
        let _busy = world.reserve("m1", 10);
        let grown = grow(world.at(Lane::ANDROID), 0, NOW).unwrap();
        assert!(!grown, "every core of the host is reserved");
    }
    world.host_has(10, 2.0, 35 * 1024 * 1024);
    let grown = grow(world.at(Lane::ANDROID), 30 * 1024 * 1024, NOW).unwrap();
    assert!(!grown, "a checkout would take the host under its floor");
    assert_eq!(world.entries(), ["m1:app-1"]);
}

#[test]
fn two_lanes_that_add_at_once_never_pass_the_host_cap() {
    let world = World::new("size-host-cap", "");
    let places = &world.places;
    for round in 0..5 {
        // m1 holds one checkout under its cap, and builds wait in both lanes.
        std::fs::write(
            places.app_checkouts_file("demo", Lane::ANDROID),
            "m1:app-1\nm1:app-2\n",
        )
        .unwrap();
        let mac: String = (1..HOST_CAP - 2).map(|n| format!("m1:mac-{n}\n")).collect();
        std::fs::write(places.app_checkouts_file("demo", Lane::MAC), mac).unwrap();
        for lane in [Lane::MAC, Lane::ANDROID] {
            let dir = places.root.join("demo").join(lane.queue_dir_name());
            std::fs::create_dir_all(&dir).unwrap();
            let order: String = (1..=HOST_CAP).map(|n| format!("{n}-{round}\n")).collect();
            std::fs::write(dir.join("order"), order).unwrap();
        }
        let start = std::sync::Barrier::new(2);
        let grown: Vec<bool> = std::thread::scope(|scope| {
            let threads: Vec<_> = [Lane::MAC, Lane::ANDROID]
                .into_iter()
                .map(|lane| {
                    let start = &start;
                    let at = world.at(lane);
                    scope.spawn(move || {
                        start.wait();
                        grow(at, 0, NOW).unwrap()
                    })
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(
            grown.iter().filter(|added| **added).count(),
            1,
            "round {round}: {grown:?}"
        );
        assert_eq!(checkouts_on(places, "m1").unwrap(), HOST_CAP);
    }
}

#[test]
fn a_host_that_cannot_build_the_mac_lane_takes_no_mac_checkout() {
    let probes = vec![(
        Host {
            band: None,
            name: "m1".to_string(),
            target: Some("user@m1".to_string()),
            cores: 10,
            speed: None,
        },
        Ok(Probe {
            platform: crate::host_platform::Platform::here(),
            memory: crate::host_memory::Memory::at_rest(),
            cores: 10,
            load: [0.0; 3],
            free_kib: 900_000_000,
            cpu_idle_percent: 100.0,
            git_fails: None,
            nextest: crate::cargo_program::Has::Nothing,
            mutants: crate::cargo_program::Has::Nothing,
            node: crate::cargo_program::Has::Nothing,
            processes: crate::proc_limit::ProcessUse {
                count: 100,
                limit: 10_000,
            },
        }),
    )];
    let free = [("m1".to_string(), 10)];
    let (fits, _) = fitting_hosts(Lane::MAC, 0, &probes, judged(&free));
    assert_eq!(fits.len(), 1);
    let (fits, lacks) = fitting_hosts(
        Lane::MAC,
        0,
        &probes,
        Judged {
            refusing: &["m1".to_string()],
            ..judged(&free)
        },
    );
    assert!(fits.is_empty());
    assert!(lacks[0].contains("cannot build the mac lane"), "{lacks:?}");
    let mut linux = probes.clone();
    if let Ok(probe) = &mut linux[0].1 {
        probe.platform.os = crate::host_platform::Os::Linux;
    }
    for lane in [Lane::MAC, Lane::ANDROID] {
        let (fits, lacks) = fitting_hosts(lane, 0, &linux, judged(&free));
        assert!(fits.is_empty(), "a Linux host takes no {lane:?} checkout");
        assert!(lacks[0].contains("m1 runs Linux"), "{lacks:?}");
    }
}

#[test]
fn an_idle_checkout_builds_added_goes_and_a_persons_and_a_used_one_stay() {
    let idle_since = hours_ago(3);
    let world = World::new(
        "size-shrink",
        &format!(
            "m1:app-1\nm1:builds-android-1 builds {idle_since} 2 builds waited\nm1:builds-android-2 builds {idle_since} 3 builds waited\n"
        ),
    );
    let places = &world.places;
    // builds-android-2 had a build that ended a minute ago.
    std::fs::create_dir_all(places.app_locks_dir("demo", Lane::ANDROID)).unwrap();
    std::fs::write(
        places.app_lock_ended_file("demo", Lane::ANDROID, "m1:builds-android-2"),
        (NOW - 60).to_string(),
    )
    .unwrap();
    std::fs::write(
        places.app_lock_ended_file("demo", Lane::ANDROID, "m1:builds-android-1"),
        hours_ago(2).to_string(),
    )
    .unwrap();
    let host_home = world.scratch.dir.join("host-home");
    let worktree = host_home.join("dev/demo-worktrees/builds-android-1");
    let built = host_home.join("builds-root.noindex/demo/builds-android-1/target");
    for dir in [&worktree, &built] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::create_dir_all(places.root.join("demo/m1:builds-android-1/out")).unwrap();

    shrink(world.at(Lane::ANDROID), Run::Dry, NOW).unwrap();
    assert_eq!(world.entries().len(), 3, "a dry run removes nothing");

    shrink(world.at(Lane::ANDROID), Run::Real, NOW).unwrap();
    assert_eq!(
        world.entries(),
        ["m1:app-1", "m1:builds-android-2"],
        "the person's checkout and the one used a minute ago stay"
    );
    assert!(!worktree.exists() && !built.parent().unwrap().exists());
    assert!(!places.root.join("demo/m1:builds-android-1").exists());
    assert!(
        !places
            .app_lock_file("demo", Lane::ANDROID, "m1:builds-android-1")
            .exists()
    );
    let removed = places.app_checkouts_removed("demo", Lane::ANDROID).unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].entry, "m1:builds-android-1");
    assert_eq!(removed[0].why, "no build used it for 120 minutes");
}

#[test]
fn shrink_keeps_the_warmest_checkout_of_a_host_that_has_run_the_lanes_builds() {
    let idle_since = hours_ago(5);
    let world = World::new(
        "size-shrink-warmest",
        &format!(
            "m1:builds-android-1 builds {idle_since} 2 builds waited\nm1:builds-android-2 builds {idle_since} 2 builds waited\nm1:builds-android-3 builds {idle_since} 2 builds waited\n"
        ),
    );
    std::fs::create_dir_all(world.places.app_locks_dir("demo", Lane::ANDROID)).unwrap();
    for (n, hours) in [(1, 3), (2, 2)] {
        std::fs::write(
            world.places.app_lock_ended_file(
                "demo",
                Lane::ANDROID,
                &format!("m1:builds-android-{n}"),
            ),
            hours_ago(hours).to_string(),
        )
        .unwrap();
    }
    shrink(world.at(Lane::ANDROID), Run::Real, NOW).unwrap();
    assert_eq!(
        world.entries(),
        ["m1:builds-android-2"],
        "the checkout a build used last stays, and the one no build used goes"
    );
    shrink(world.at(Lane::ANDROID), Run::Real, NOW + 24 * 3600).unwrap();
    assert_eq!(
        world.entries(),
        ["m1:builds-android-2"],
        "however long it idles"
    );
}

#[test]
fn a_checkout_whose_host_removal_fails_stays_in_the_set() {
    let world = World::new(
        "size-kept",
        &format!(
            "m1:builds-android-1 builds {} 2 builds waited\n",
            hours_ago(3)
        ),
    );
    // The host has no clone of demo, so git cannot remove the worktree there.
    let host_home = world.scratch.dir.join("host-home");
    std::fs::create_dir_all(host_home.join("dev/demo-worktrees/builds-android-1/.git")).unwrap();
    shrink(world.at(Lane::ANDROID), Run::Real, NOW).unwrap();
    assert_eq!(world.entries(), ["m1:builds-android-1"]);
    assert!(
        world
            .places
            .app_checkouts_removed("demo", Lane::ANDROID)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_host_with_a_checkout_to_clone_needs_only_what_the_clone_does_not_share() {
    const GIB: u64 = 1024 * 1024;
    assert_eq!(new_checkout_kib(Lane::MAC, false), 22 * GIB);
    assert_eq!(new_checkout_kib(Lane::ANDROID, false), 10 * GIB);
    let ios_whole = new_checkout_kib(Lane::IOS, false);
    assert!(ios_whole > 26 * GIB && ios_whole < 27 * GIB, "{ios_whole}");
    let mac = new_checkout_kib(Lane::MAC, true);
    let ios = new_checkout_kib(Lane::IOS, true);
    let android = new_checkout_kib(Lane::ANDROID, true);
    assert!(mac > 12 * GIB && mac < 13 * GIB, "{mac}");
    assert!(ios > 8 * GIB && ios < 9 * GIB, "{ios}");
    assert!(android > GIB && android < 2 * GIB, "{android}");
}

/// A host under the floor after its own prune loses the app checkout no
/// build used for longest, a person's as well as one builds added, and keeps
/// its lane's last; a host over the floor loses none.
#[test]
fn a_host_under_the_floor_loses_its_least_used_app_checkout_but_a_lanes_last() {
    const GIB: u64 = 1024 * 1024;
    let world = World::new("size-floor", "m1:app-1\nm1:app-2\n");
    let places = &world.places;
    std::fs::create_dir_all(places.app_locks_dir("demo", Lane::ANDROID)).unwrap();
    for (entry, hours) in [("m1:app-1", 3), ("m1:app-2", 1)] {
        std::fs::write(
            places.app_lock_ended_file("demo", Lane::ANDROID, entry),
            hours_ago(hours).to_string(),
        )
        .unwrap();
    }
    let host_home = world.scratch.dir.join("host-home");
    let worktree = host_home.join("dev/demo-worktrees/app-1");
    std::fs::create_dir_all(&worktree).unwrap();
    let host = crate::host::read_remote(places).unwrap().remove(0);

    world.host_has(10, 2.0, 40 * GIB);
    let lines = relieve_host(places, &world.ssh, &host, (30 * GIB, NOW), Run::Real).unwrap();
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(world.entries(), ["m1:app-1", "m1:app-2"]);

    world.host_has(10, 2.0, 10 * GIB);
    let lines = relieve_host(places, &world.ssh, &host, (30 * GIB, NOW), Run::Dry).unwrap();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("would remove m1:app-1"), "{lines:?}");
    assert_eq!(world.entries(), ["m1:app-1", "m1:app-2"]);

    let lines = relieve_host(places, &world.ssh, &host, (30 * GIB, NOW), Run::Real).unwrap();
    assert_eq!(world.entries(), ["m1:app-2"]);
    assert!(!worktree.exists());
    assert!(lines[0].starts_with("removed m1:app-1"), "{lines:?}");
    assert_eq!(
        lines[1],
        "kept m1:app-2 from demo's android app checkouts: it is the lane's last app checkout"
    );
}

#[test]
fn a_lane_at_its_cap_adds_no_checkout_whether_or_not_agents_own_them() {
    let full: String = (1..=LANE_CAP).map(|n| format!("m1:app-{n}\n")).collect();
    let world = World::new("size-owned-cap", &full);
    let agent = crate::app_owner::tests::owner_in(&world.scratch, "agent");
    let other = crate::app_owner::tests::owner_in(&world.scratch, "other");
    {
        let _guard = Queue::of(&world.places, "demo", Lane::ANDROID)
            .guard()
            .unwrap();
        for (owner, checkout) in [(&agent, "m1:app-1"), (&other, "m1:app-2")] {
            crate::app_owner::give(&world.places, "demo", Lane::ANDROID, owner, checkout).unwrap();
        }
    }
    // Three builds wait for the pool's two checkouts, and the lane has the
    // most checkouts it may have.
    std::fs::create_dir_all(world.places.root.join("demo/app-android.queue")).unwrap();
    std::fs::write(
        world.places.root.join("demo/app-android.queue/order"),
        "1-1\n2-1\n3-1\n",
    )
    .unwrap();
    let grown = grow(world.at(Lane::ANDROID), 0, NOW).unwrap();
    assert!(
        !grown,
        "the lane has {LANE_CAP} checkouts, two of them owned"
    );
    assert_eq!(world.entries().len(), LANE_CAP);
}

#[test]
fn the_host_cap_and_this_macs_cap_count_the_checkouts_agents_own() {
    let scratch_entries: String = (1..=HOST_CAP).map(|n| format!("m1:app-{n}\n")).collect();
    let world = World::new("size-owned-host-cap", &scratch_entries);
    let agent = crate::app_owner::tests::owner_in(&world.scratch, "agent");
    {
        let _guard = Queue::of(&world.places, "demo", Lane::ANDROID)
            .guard()
            .unwrap();
        crate::app_owner::give(&world.places, "demo", Lane::ANDROID, &agent, "m1:app-1").unwrap();
    }
    assert_eq!(checkouts_on(&world.places, "m1").unwrap(), HOST_CAP);
}

#[test]
fn this_mac_takes_no_checkout_past_the_lane_cap_or_its_own_cap() {
    let local: String = (1..=LANE_CAP).map(|n| format!("app-{n}\n")).collect();
    let world = World::new("size-local-cap", &local);
    let lack = local_cap_lack(&world.places, "demo", Lane::ANDROID)
        .unwrap()
        .expect("the lane is at its cap");
    assert!(lack.contains("the most a lane has"), "{lack}");
    let fewer: String = (1..LANE_CAP).map(|n| format!("app-{n}\n")).collect();
    let world = World::new("size-local-room", &fewer);
    assert_eq!(
        local_cap_lack(&world.places, "demo", Lane::ANDROID).unwrap(),
        None
    );
}

#[test]
fn an_idle_checkout_an_agent_owns_stays_until_its_claim_ends() {
    let idle_since = hours_ago(3);
    let world = World::new(
        "size-shrink-owned",
        &format!("m1:app-1\nm1:builds-android-1 builds {idle_since} 2 builds waited\n"),
    );
    let agent = crate::app_owner::tests::owner_in(&world.scratch, "agent");
    {
        let _guard = Queue::of(&world.places, "demo", Lane::ANDROID)
            .guard()
            .unwrap();
        crate::app_owner::give(
            &world.places,
            "demo",
            Lane::ANDROID,
            &agent,
            "m1:builds-android-1",
        )
        .unwrap();
    }
    shrink(world.at(Lane::ANDROID), Run::Real, NOW).unwrap();
    assert_eq!(world.entries().len(), 2, "its agent's session still runs");
    crate::app_owner::tests::end_session(&world.scratch, "agent");
    shrink(world.at(Lane::ANDROID), Run::Real, NOW).unwrap();
    assert_eq!(world.entries(), ["m1:app-1"]);
}

#[test]
fn removing_a_checkout_an_agent_owns_tells_the_agent_why() {
    let world = World::new("size-take-owned", "m1:app-1\nm1:app-2\n");
    let agent = crate::app_owner::tests::owner_in(&world.scratch, "agent");
    {
        let _guard = Queue::of(&world.places, "demo", Lane::ANDROID)
            .guard()
            .unwrap();
        crate::app_owner::give(&world.places, "demo", Lane::ANDROID, &agent, "m1:app-2").unwrap();
    }
    let lock = lock_checkout(&world.places, "demo", Lane::ANDROID, "m1:app-2")
        .unwrap()
        .unwrap();
    let removal = Removed {
        at: NOW,
        entry: "m1:app-2".to_string(),
        why: "the host went under its free-space floor".to_string(),
    };
    take_out(&world.places, "demo", Lane::ANDROID, &lock, Some(removal)).unwrap();
    let owners = crate::app_owner::read(&world.places, "demo", Lane::ANDROID).unwrap();
    assert_eq!(owners.checkout_of(&agent), None);
    let said = crate::app_owner::take_notice(&world.places, "demo", Lane::ANDROID, &agent)
        .unwrap()
        .unwrap();
    assert!(
        said.contains("m1:app-2") && said.contains("free-space floor"),
        "{said}"
    );
}

#[test]
fn the_floor_removes_a_checkout_an_agent_owns_after_the_others_and_only_while_no_build_holds_it() {
    let world = World::new("size-floor-owned", "m1:app-1\nm1:app-2\nm1:app-3\n");
    let agent = crate::app_owner::tests::owner_in(&world.scratch, "agent");
    let other = crate::app_owner::tests::owner_in(&world.scratch, "other");
    {
        let _guard = Queue::of(&world.places, "demo", Lane::ANDROID)
            .guard()
            .unwrap();
        crate::app_owner::give(&world.places, "demo", Lane::ANDROID, &agent, "m1:app-1").unwrap();
        crate::app_owner::give(&world.places, "demo", Lane::ANDROID, &other, "m1:app-3").unwrap();
    }
    // The first agent's checkout went unused for longest.
    std::fs::create_dir_all(world.places.app_locks_dir("demo", Lane::ANDROID)).unwrap();
    for (entry, ago) in [("m1:app-1", 9), ("m1:app-2", 1), ("m1:app-3", 2)] {
        std::fs::write(
            world
                .places
                .app_lock_ended_file("demo", Lane::ANDROID, entry),
            hours_ago(ago).to_string(),
        )
        .unwrap();
    }
    let found = removable(&world.places, &world.ssh, &|_| true).unwrap();
    let order: Vec<(&str, bool)> = found
        .iter()
        .map(|removable| (removable.entry.as_str(), removable.owned))
        .collect();
    assert_eq!(
        order,
        [("m1:app-2", false), ("m1:app-1", true), ("m1:app-3", true)]
    );
    // Under the floor on host m1, with every checkout free, the owned one
    // goes after the others; a build that holds one keeps it.
    const GIB: u64 = 1024 * 1024;
    world.host_has(10, 2.0, 10 * GIB);
    let host = crate::host::read_remote(&world.places).unwrap().remove(0);
    let lines = relieve_host(&world.places, &world.ssh, &host, (30 * GIB, NOW), Run::Real).unwrap();
    assert_eq!(world.entries(), ["m1:app-3"], "{lines:?}");
    assert!(
        lines.iter().any(|line| line.starts_with("removed m1:app-1")
            && line.contains("an agent owned it, and takes another checkout")),
        "{lines:?}"
    );
    let said = crate::app_owner::take_notice(&world.places, "demo", Lane::ANDROID, &agent).unwrap();
    assert!(said.is_some_and(|said| said.contains("m1:app-1")));
    // The lane's last checkout stays, owned or not.
    assert_eq!(
        crate::app_owner::take_notice(&world.places, "demo", Lane::ANDROID, &other).unwrap(),
        None
    );
}

#[test]
fn a_lock_on_the_file_of_a_checkout_removed_and_added_again_is_gone() {
    let world = World::new("size-wait-regrown", "m1:builds-android-1\n");
    let places = &world.places;
    let lock = lock_checkout(places, "demo", Lane::ANDROID, "m1:builds-android-1")
        .unwrap()
        .unwrap();
    // A waiter that blocked on the lock file gets its lock after builds
    // removes the checkout, which deletes the file, and adds one of the same
    // name for a build that waits.
    take_out(places, "demo", Lane::ANDROID, &lock, None).unwrap();
    std::fs::write(
        places.app_checkouts_file("demo", Lane::ANDROID),
        "m1:builds-android-1\n",
    )
    .unwrap();
    assert!(matches!(
        taken_or_gone(places, "demo", Lane::ANDROID, lock).unwrap(),
        Waited::Gone
    ));
}

/// This Mac's answer to a probe: <cores>, a one-minute load of <load> and
/// <free_kib> of disk free.
fn this_mac(cores: u32, load: f64, free_kib: u64) -> std::result::Result<Probe, String> {
    let idle = (100.0 - 100.0 * load / f64::from(cores)).max(0.0);
    crate::host::parse_probe(&format!(
        "os=Darwin\narch=arm64\ncores={cores}\nload={load} 0 0\nfree_kib={free_kib}\ncpu_idle_percent={idle}\nmemory_free_percent=80\nmemory_available_kib=33554432\nswap_used_mib=0\nmemory_pressure_level=1\nprocs=300\nmax_procs=8000\n"
    ))
    .map_err(|error| error.text())
}

/// Runs `grow_here` for the android lane of <world>, whose only checkout a
/// build holds, for a build that joined the line behind it, with this Mac
/// answering <probes> one after another and the floor's deletions made as
/// <rooms> counts; returns what it did and the entries its `add` made.
fn grow_here_while_a_build_holds_the_lane(
    world: &World,
    probes: Vec<std::result::Result<Probe, String>>,
    rooms: &std::cell::Cell<usize>,
) -> (Option<Vec<String>>, Vec<String>) {
    let (said, heard) = channel();
    let free = world.build_on_thread(said);
    heard.recv_timeout(Duration::from_secs(30)).unwrap();
    // The build that asks has joined the line behind it.
    let (_ticket, _) = Queue::of(&world.places, "demo", Lane::ANDROID)
        .join(Where::Anywhere)
        .unwrap();
    let asked = std::cell::Cell::new(0);
    let added = std::cell::RefCell::new(Vec::new());
    let here = Here {
        probe: &|| {
            let at = asked.get();
            asked.set(at + 1);
            probes[at.min(probes.len() - 1)].clone()
        },
        make_room: &|| {
            rooms.set(rooms.get() + 1);
            Ok(())
        },
        add: &|added_by| {
            let entry = "builds-android-1".to_string();
            let mut set = world.set();
            set.push(AppCheckout::new(&entry, added_by).unwrap());
            world
                .places
                .write_app_checkouts("demo", Lane::ANDROID, &set)
                .unwrap();
            added.borrow_mut().push(entry.clone());
            Ok(entry)
        },
    };
    let did = grow_here(
        world.at(Lane::ANDROID),
        30 << 20,
        NOW,
        "1 build waited for the android lane's 1 checkout",
        Room::Required,
        &here,
    )
    .unwrap();
    free.send(()).unwrap();
    (did, added.into_inner())
}

#[test]
fn this_mac_takes_a_checkout_when_every_host_is_full_and_it_has_room() {
    let world = World::new("size-here", "m1:app-1\n");
    // Every core of m1 is reserved.
    let _busy = world.reserve("m1", 10);
    let rooms = std::cell::Cell::new(0);
    let (did, added) = grow_here_while_a_build_holds_the_lane(
        &world,
        vec![this_mac(14, 6.0, 900_000_000)],
        &rooms,
    );
    assert_eq!(did, None);
    assert_eq!(added, ["builds-android-1"]);
    assert_eq!(rooms.get(), 0, "the disk was enough");
    let set = world.set();
    let AddedBy::Builds { why, .. } = &set[1].added_by else {
        panic!("builds added it");
    };
    assert!(
        why.contains("this Mac had 14 of 14 cores unreserved"),
        "{why}"
    );
}

#[test]
fn this_mac_takes_none_when_every_core_is_reserved() {
    let world = World::new("size-here-none", "m1:app-1\n");
    let _busy = (world.reserve("m1", 10), world.reserve(host::LOCAL, 14));
    let rooms = std::cell::Cell::new(0);
    let (did, added) = grow_here_while_a_build_holds_the_lane(
        &world,
        vec![this_mac(14, 14.0, 900_000_000)],
        &rooms,
    );
    assert!(did.is_some(), "{did:?}");
    assert!(added.is_empty());
}

#[test]
fn a_waiting_build_asks_this_mac_only_when_no_host_can_take_a_checkout() {
    let world = World::new("size-grow-no-host", "m1:app-1\n");
    let (said, heard) = channel();
    let free = world.build_on_thread(said);
    heard.recv_timeout(Duration::from_secs(30)).unwrap();
    let (_ticket, _) = Queue::of(&world.places, "demo", Lane::ANDROID)
        .join(Where::Anywhere)
        .unwrap();
    // Every core of m1 is reserved.
    let busy = world.reserve("m1", 10);
    let Grew::NoHost { reason, .. } = super::grow(world.at(Lane::ANDROID), 0, NOW).unwrap() else {
        panic!("no host has room");
    };
    assert_eq!(reason, "1 build waited for the android lane's 1 checkout");
    assert_eq!(world.entries(), ["m1:app-1"]);
    // m1 has room: grow adds the checkout there.
    drop(busy);
    assert!(matches!(
        super::grow(world.at(Lane::ANDROID), 0, NOW).unwrap(),
        Grew::Added
    ));
    free.send(()).unwrap();
}

#[test]
fn this_mac_deletes_what_the_floor_may_once_when_its_disk_is_short_for_a_checkout() {
    let world = World::new("size-here-room", "m1:app-1\n");
    let _busy = world.reserve("m1", 10);
    let rooms = std::cell::Cell::new(0);
    // 33 GiB free, with a 30 GiB floor, is short of a checkout; the floor's
    // deletions bring it to 60 GiB.
    let (did, _) = grow_here_while_a_build_holds_the_lane(
        &world,
        vec![this_mac(14, 6.0, 33 << 20), this_mac(14, 6.0, 60 << 20)],
        &rooms,
    );
    assert_eq!(did, None);
    assert_eq!(rooms.get(), 1);
    // The deletions free too little.
    let world = World::new("size-here-room-short", "m1:app-1\n");
    let _busy = world.reserve("m1", 10);
    let rooms = std::cell::Cell::new(0);
    let (did, added) =
        grow_here_while_a_build_holds_the_lane(&world, vec![this_mac(14, 6.0, 33 << 20)], &rooms);
    assert!(did.is_some(), "{did:?}");
    assert_eq!((rooms.get(), added.len()), (1, 0));
}

/// A probe of a Mac with <cores>, a load average of <load> that counts
/// processes that wait on the disk, and <idle> percent of its CPU idle.
fn mac_probe(cores: u32, load: f64, idle: f64) -> Probe {
    Probe {
        platform: crate::host_platform::Platform::here(),
        memory: crate::host_memory::Memory::at_rest(),
        cores,
        load: [load, load, load],
        free_kib: 900_000_000,
        cpu_idle_percent: idle,
        git_fails: None,
        nextest: crate::cargo_program::Has::Nothing,
        mutants: crate::cargo_program::Has::Nothing,
        node: crate::cargo_program::Has::Nothing,
        processes: crate::proc_limit::ProcessUse {
            count: 100,
            limit: 10_000,
        },
    }
}

fn host_named(name: &str) -> Host {
    Host {
        band: None,
        name: name.to_string(),
        target: Some(format!("user@{name}")),
        cores: 14,
        speed: None,
    }
}

/// Growth places a checkout by the cores no reservation holds: a Mac with
/// its CPU idle and every core reserved takes none, and a Mac at load 37 on
/// 14 cores with 10 unreserved takes one. A host under memory pressure takes
/// none. Of two hosts that fit, the one with more unreserved cores comes first.
#[test]
fn a_hosts_room_is_its_unreserved_cores_never_its_idle_cpu_or_load_average() {
    let host = host_named("this");
    let fits = |probe: Probe, unreserved: u32| {
        let free = [("this".to_string(), unreserved)];
        fitting_hosts(Lane::MAC, 0, &[(host.clone(), Ok(probe))], judged(&free)).0
    };
    assert_eq!(fits(mac_probe(14, 37.0, 64.0), 10).len(), 1);
    assert!(
        fits(mac_probe(14, 0.0, 100.0), 3).is_empty(),
        "a step reserves 4 cores, and 3 are unreserved"
    );
    assert_eq!(fits(mac_probe(14, 37.0, 5.0), 4).len(), 1);
    let mut swapping = mac_probe(14, 2.0, 90.0);
    swapping.memory.pressure = crate::host_memory::Pressure::Warning;
    let free = [("this".to_string(), 14)];
    let (fits, lacks) = fitting_hosts(Lane::MAC, 0, &[(host, Ok(swapping))], judged(&free));
    assert!(fits.is_empty());
    assert!(
        lacks[0].contains("its memory pressure is warning"),
        "{lacks:?}"
    );
}

#[test]
fn growth_picks_the_host_with_the_most_unreserved_cores() {
    let probes = [
        (host_named("a"), Ok(mac_probe(14, 0.0, 100.0))),
        (host_named("b"), Ok(mac_probe(14, 30.0, 0.0))),
        (host_named("c"), Ok(mac_probe(14, 0.0, 100.0))),
    ];
    let free = [
        ("a".to_string(), 6),
        ("b".to_string(), 12),
        ("c".to_string(), 2),
    ];
    let (fits, lacks) = fitting_hosts(Lane::MAC, 0, &probes, judged(&free));
    let names: Vec<&str> = fits.iter().map(|fit| fit.host.name.as_str()).collect();
    assert_eq!(
        names,
        ["b", "a"],
        "b's idle CPU does not count, its cores do"
    );
    assert!(
        lacks[0].contains("c has 2 of 14 cores unreserved"),
        "{lacks:?}"
    );
}

/// <world>'s mac lane, which has one checkout on m1 and two builds waiting
/// for it; returns the tickets of the waiting builds.
fn mac_lane_with_waiting_builds(world: &World) -> Vec<crate::queue::Ticket> {
    std::fs::write(
        world.places.app_checkouts_file("demo", Lane::MAC),
        "m1:mac-1\n",
    )
    .unwrap();
    std::fs::create_dir_all(world.places.app_locks_dir("demo", Lane::MAC)).unwrap();
    std::fs::write(
        world.places.app_lock_file("demo", Lane::MAC, "m1:mac-1"),
        "",
    )
    .unwrap();
    (0..2)
        .map(|_| {
            Queue::of(&world.places, "demo", Lane::MAC)
                .join(Where::Anywhere)
                .unwrap()
                .0
        })
        .collect()
}

#[test]
fn a_waiting_lane_takes_the_disk_of_idle_checkouts_of_other_lanes_even_an_owners() {
    const GIB: u64 = 1024 * 1024;
    let world = World::new("size-yield", "m1:app-1\nm1:app-2\n");
    let agent = crate::app_owner::tests::owner_in(&world.scratch, "agent");
    {
        let _guard = Queue::of(&world.places, "demo", Lane::ANDROID)
            .guard()
            .unwrap();
        crate::app_owner::give(&world.places, "demo", Lane::ANDROID, &agent, "m1:app-1").unwrap();
    }
    std::fs::create_dir_all(world.places.app_locks_dir("demo", Lane::ANDROID)).unwrap();
    for (entry, ago) in [("m1:app-1", 9), ("m1:app-2", 1)] {
        std::fs::write(
            world
                .places
                .app_lock_ended_file("demo", Lane::ANDROID, entry),
            hours_ago(ago).to_string(),
        )
        .unwrap();
    }
    let _waiting = mac_lane_with_waiting_builds(&world);
    // m1 has CPU idle and 40 GiB free: under the 30 GiB floor plus the mac
    // lane's 22 GiB checkout.
    world.host_has(10, 2.0, 40 * GIB);
    let probes = host::probe_all(
        &world.places,
        &world.ssh,
        host::read_remote(&world.places).unwrap(),
    );
    let lines = yield_for_waiting(
        world.at(Lane::MAC),
        (30 * GIB, NOW),
        "2 builds waited for the mac lane's 1 checkout",
        &probes,
    )
    .unwrap();
    // The owner's checkout, unused for longest, goes; the lane keeps its last.
    assert!(
        lines[0].starts_with("removed m1:app-1 from demo's android app checkouts"),
        "{lines:?}"
    );
    assert!(
        lines[0].contains("2 builds waited for the mac lane's 1 checkout"),
        "{lines:?}"
    );
    assert_eq!(world.entries(), ["m1:app-2"]);
    let said = crate::app_owner::take_notice(&world.places, "demo", Lane::ANDROID, &agent)
        .unwrap()
        .unwrap();
    assert!(said.contains("m1:app-1"), "{said}");
}

#[test]
fn a_lane_with_builds_waiting_yields_nothing_and_a_host_with_the_disk_loses_nothing() {
    const GIB: u64 = 1024 * 1024;
    let world = World::new("size-yield-none", "m1:app-1\nm1:app-2\n");
    let _waiting = mac_lane_with_waiting_builds(&world);
    let ask = |free| {
        world.host_has(10, 2.0, free);
        host::probe_all(
            &world.places,
            &world.ssh,
            host::read_remote(&world.places).unwrap(),
        )
    };
    let yield_ = |probes: &[_]| {
        yield_for_waiting(world.at(Lane::MAC), (30 * GIB, NOW), "waiting", probes).unwrap()
    };
    // The disk is enough.
    assert!(yield_(&ask(90 * GIB)).is_empty());
    assert_eq!(world.entries(), ["m1:app-1", "m1:app-2"]);
    // The android lane has a build waiting for its two checkouts.
    let _android = [(); 3].map(|()| {
        Queue::of(&world.places, "demo", Lane::ANDROID)
            .join(Where::Anywhere)
            .unwrap()
            .0
    });
    assert!(yield_(&ask(40 * GIB)).is_empty());
    assert_eq!(world.entries(), ["m1:app-1", "m1:app-2"]);
}

#[test]
fn a_build_that_chose_a_host_with_no_checkout_adds_one_there_and_a_host_with_one_gets_none() {
    let world = World::new("size-ensure", "app-1\n");
    super::ensure_on(world.at(Lane::ANDROID), 0, "m1", NOW).unwrap();
    assert_eq!(world.entries(), ["app-1", "m1:builds-android-1"]);
    super::ensure_on(world.at(Lane::ANDROID), 0, "m1", NOW).unwrap();
    assert_eq!(
        world.entries().len(),
        2,
        "the host has a checkout of the lane"
    );
}

#[test]
fn a_build_that_chose_a_host_that_cannot_take_a_checkout_fails_and_says_why() {
    let world = World::new("size-ensure-refused", "app-1\n");
    world.host_has(10, 2.0, 35 * 1024 * 1024);
    let error = super::ensure_on(world.at(Lane::ANDROID), 30 * 1024 * 1024, "m1", NOW)
        .unwrap_err()
        .text();
    assert!(error.contains("host m1 cannot take"), "{error}");
    assert_eq!(world.entries(), ["app-1"]);
    let error = super::ensure_on(world.at(Lane::ANDROID), 0, "nowhere", NOW)
        .unwrap_err()
        .text();
    assert!(error.contains("nowhere"), "{error}");
}

#[test]
fn a_build_that_chose_a_host_asks_for_no_checkout_on_another_host_while_it_waits() {
    let world = World::new("size-chosen-waits", "m1:app-1\n");
    crate::host::add(&world.places, &world.ssh, "m2", "user@m2").unwrap();
    let at = world.at(Lane::ANDROID);
    let chosen =
        crate::lock::growth_while_waiting(at, &Where::On("m1".to_string()), Some(0.into()), NOW)
            .unwrap();
    assert!(chosen.is_none(), "it waits for m1's checkout");
    let anywhere =
        crate::lock::growth_while_waiting(at, &Where::Anywhere, Some(0.into()), NOW).unwrap();
    assert!(anywhere.is_some(), "a build that may run anywhere asks");
    assert_eq!(
        world.entries(),
        ["m1:app-1"],
        "the lane has a checkout on m1"
    );
}

#[test]
fn a_build_that_finds_its_lane_with_no_checkout_adds_one_and_a_second_build_adds_none() {
    let world = World::new("size-empty-lane", "");
    assert_eq!(
        super::grow_empty(world.at(Lane::ANDROID), 0, NOW).unwrap(),
        Grew::Added
    );
    assert_eq!(world.entries(), ["m1:builds-android-1"]);
    assert_eq!(
        super::grow_empty(world.at(Lane::ANDROID), 0, NOW).unwrap(),
        Grew::Unneeded,
        "the lane has a checkout now"
    );
    assert_eq!(world.entries().len(), 1);
}

#[test]
fn a_build_that_finds_its_lane_with_no_checkout_adds_one_though_every_core_is_reserved() {
    let world = World::new("size-empty-busy", "");
    let _busy = world.reserve("m1", 10);
    assert_eq!(
        super::grow_empty(world.at(Lane::ANDROID), 0, NOW).unwrap(),
        Grew::Added
    );
    assert_eq!(world.entries(), ["m1:builds-android-1"]);
}

#[test]
fn this_mac_takes_a_checkout_for_an_empty_lane_though_every_core_is_reserved() {
    let world = World::new("size-empty-here", "");
    let _busy = (world.reserve("m1", 10), world.reserve(host::LOCAL, 14));
    let added = std::cell::RefCell::new(Vec::new());
    let here = Here {
        probe: &|| this_mac(14, 14.0, 900_000_000),
        make_room: &|| Ok(()),
        add: &|added_by| {
            let entry = "builds-android-1".to_string();
            world
                .places
                .write_app_checkouts(
                    "demo",
                    Lane::ANDROID,
                    &[AppCheckout::new(&entry, added_by).unwrap()],
                )
                .unwrap();
            added.borrow_mut().push(entry.clone());
            Ok(entry)
        },
    };
    let reason = "no app checkout of the android lane is recorded";
    let required = grow_here(
        world.at(Lane::ANDROID),
        30 << 20,
        NOW,
        reason,
        Room::Required,
        &here,
    )
    .unwrap();
    assert!(required.is_some(), "a waiting build needs cores here");
    assert!(added.borrow().is_empty());
    let optional = grow_here(
        world.at(Lane::ANDROID),
        30 << 20,
        NOW,
        reason,
        Room::Optional,
        &here,
    )
    .unwrap();
    assert_eq!(optional, None);
    assert_eq!(*added.borrow(), ["builds-android-1"]);
}

#[test]
fn a_build_of_an_empty_lane_fails_naming_each_host_that_lacks_disk() {
    let world = World::new("size-empty-nodisk", "");
    // m1 has 10 GiB free under a 30 GiB floor; this Mac lacks disk too.
    world.host_has(10, 2.0, 10 << 20);
    let here = |_: &str, room: Room| -> Result<Option<Vec<String>>> {
        assert!(room == Room::Optional);
        Ok(Some(vec!["this Mac has 5 GiB free".to_string()]))
    };
    let growth = crate::lock::Growth {
        floor_kib: 30 << 20,
        here: Some(&here),
    };
    let Err(error) = take_where(
        &world.places,
        &world.ssh,
        "demo",
        Lane::ANDROID,
        Where::Anywhere,
        growth,
    ) else {
        panic!("no host has the disk");
    };
    let said = error.text();
    assert!(
        said.contains("no host can take a android lane app checkout of demo")
            && said.contains("m1 has")
            && said.contains("this Mac has 5 GiB free"),
        "{said}"
    );
}

#[test]
fn a_build_of_an_emptied_lane_takes_the_checkout_builds_adds_for_it() {
    let world = World::new("size-empty-take", "");
    let held = take_where(
        &world.places,
        &world.ssh,
        "demo",
        Lane::ANDROID,
        Where::Anywhere,
        0,
    )
    .unwrap();
    assert_eq!(held.checkout, "m1:builds-android-1");
    held.release();
}
