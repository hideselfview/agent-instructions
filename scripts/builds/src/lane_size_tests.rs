use super::*;

/// The most checkouts a lane has under `Rule::BASE`.
const LANE_CAP: usize = 4;
use crate::lock::{Where, take_where};
use crate::testing::Scratch;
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
        // `before-2026-12-08`, the rule before 2026-12-08: app builds run on any
        // host, and builds adds their checkouts on the host with room.
        std::fs::write(places.live_rule_file(), "before-2026-12-08\n").unwrap();
        std::fs::create_dir_all(places.root.join("demo")).unwrap();
        std::fs::create_dir_all(&places.home).unwrap();
        std::fs::create_dir_all(scratch.dir.join("host-home/dev")).unwrap();
        // The host's builds, which says how much memory the host has.
        crate::testing::host_builds(&scratch.dir.join("host-home"), "exit 0");
        std::fs::write(places.app_checkouts_file("demo", Lane::ANDROID), android).unwrap();
        let program = scratch.dir.join("ssh");
        crate::testing::executable(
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
        );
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
        std::fs::write(
            self.scratch.dir.join("probe"),
            format!("os=Darwin\narch=arm64\ncores={cores}\nload={load} 0 0\ncpu_used_percent=10\nfree_kib={free_kib}\nmemory_free_percent=80\nmemory_bytes=16000000000\nswap_used_mib=0\nmemory_pressure_level=1\nprocs=300\nmax_procs=8000\n"),
        )
        .unwrap();
    }

    /// Reserves <cores> of <host> (reservations.rs) as a build step of this
    /// process does, until the returned value drops.
    fn reserve(&self, host: &str, cores: u32) -> crate::reservations::Reservation {
        crate::reservations::Reservation::in_ledger_for_test(&self.places, host, cores)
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

/// What `fitting_hosts` is told of <unreserved> cores on hosts, with
/// `Room::Required`, no host refusing, nothing booked on the hosts that
/// <booked> names, and no disk target.
fn judged<'a>(unreserved: &'a [(String, u32)], booked: &'a [(String, Booked)]) -> Judged<'a> {
    Judged {
        refusing: &[],
        booked,
        grows_kib: checkout_kib(Lane::MAC),
        target_kib: 0,
        unreserved,
        room: Room::Required,
    }
}

/// Nothing booked on each host of <unreserved>.
fn none_booked(unreserved: &[(String, u32)]) -> Vec<(String, Booked)> {
    unreserved
        .iter()
        .map(|(name, _)| (name.clone(), Booked::default()))
        .collect()
}

/// Whether `grow` added a checkout.
fn grow(at: RepoLane, floor_kib: u64, now: i64) -> Result<bool> {
    Ok(super::grow(at, &crate::testing::live_rule(at.places), floor_kib, now)? == Grew::Added)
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
fn a_waiting_build_adds_a_checkout_once_a_hosts_cores_free_up() {
    let world = World::new("size-wait-cores", "m1:app-1\n");
    let (said, heard) = channel();
    let free = world.build_on_thread(said);
    assert_eq!(
        heard.recv_timeout(Duration::from_secs(30)).unwrap(),
        "m1:app-1"
    );
    // Every core of m1 is reserved.
    let busy = world.reserve("m1", 10);
    let queue = Queue::of(&world.places, "demo", Lane::ANDROID);
    let (ticket, _) = queue.join(Where::Anywhere, 4).unwrap();
    let ledger = crate::reservations::dir_of(&world.places);
    let (looked, looks) = channel();
    let (places, ssh) = (world.places.clone(), world.ssh.clone());
    let waiting = queue.clone();
    let name = ticket.name.clone();
    std::thread::spawn(move || {
        let at = RepoLane {
            places: &places,
            ssh: &ssh,
            repo: "demo",
            lane: Lane::ANDROID,
        };
        waiting
            .wait_for_turn_watching(&name, &[ledger], || {
                looked
                    .send(super::grow(
                        at,
                        &crate::testing::live_rule(at.places),
                        0,
                        NOW,
                    )?)
                    .unwrap();
                Ok(())
            })
            .unwrap();
    });
    let first = looks.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(matches!(first, Grew::NoHost { .. }), "no host has room");
    drop(busy);
    // The ledger's folder changed: the wait looks again and adds one.
    let second = looks.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(matches!(second, Grew::Added), "the cores freed up");
    assert_eq!(world.entries(), ["m1:app-1", "m1:builds-android-1"]);
    free.send(()).unwrap();
    drop(ticket);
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

/// A host with the cores and the disk for a checkout takes one however many
/// checkouts of other lanes and repos it holds: its room, not a count,
/// decides.
#[test]
fn a_host_with_room_takes_a_checkout_whatever_it_holds_already() {
    let world = World::new("size-host-room", "m1:app-1\n");
    let places = &world.places;
    let mac: String = (1..=6).map(|n| format!("m1:mac-{n}\n")).collect();
    std::fs::write(places.app_checkouts_file("demo", Lane::MAC), mac).unwrap();
    let dir = places.root.join("demo/app-android.queue");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("order"), "1-1\n2-1\n").unwrap();
    assert!(grow(world.at(Lane::ANDROID), 0, NOW).unwrap());
    assert_eq!(world.entries(), ["m1:app-1", "m1:builds-android-1"]);
}

#[test]
fn a_host_that_cannot_build_the_mac_lane_takes_no_mac_checkout() {
    let probes = vec![(
        Host {
            name: "m1".to_string(),
            target: Some("user@m1".to_string()),
            cores: 10,
        },
        Ok(Probe {
            platform: crate::host_platform::Platform::here(),
            memory: crate::host_memory::Memory::at_rest(),
            cores: 10,
            load: [0.0; 3],
            free_kib: 900_000_000,
            git_fails: None,
            nextest: crate::cargo_program::Has::Nothing,
            mutants: crate::cargo_program::Has::Nothing,
            node: crate::cargo_program::Has::Nothing,
            cpu_used_percent: Some(10),
            processes: crate::proc_limit::ProcessUse {
                count: 100,
                limit: 10_000,
            },
        }),
    )];
    let free = [("m1".to_string(), 10)];
    let (fits, _) = fitting_hosts(Lane::MAC, &probes, judged(&free, &none_booked(&free)));
    assert_eq!(fits.len(), 1);
    let booked = none_booked(&free);
    let (fits, lacks) = fitting_hosts(
        Lane::MAC,
        &probes,
        Judged {
            refusing: &["m1".to_string()],
            ..judged(&free, &booked)
        },
    );
    assert!(fits.is_empty());
    assert!(lacks[0].contains("cannot build the mac lane"), "{lacks:?}");
    let mut linux = probes.clone();
    if let Ok(probe) = &mut linux[0].1 {
        probe.platform.os = crate::host_platform::Os::Linux;
    }
    for lane in [Lane::MAC, Lane::ANDROID] {
        let (fits, lacks) = fitting_hosts(lane, &linux, judged(&free, &none_booked(&free)));
        assert!(fits.is_empty(), "a Linux host takes no {lane:?} checkout");
        assert!(lacks[0].contains("m1 runs Linux"), "{lacks:?}");
    }
}

#[test]
fn a_checkout_whose_host_removal_fails_stays_in_the_set() {
    let world = World::new(
        "size-kept",
        &format!(
            "m1:builds-android-1 builds {} 2 builds waited\n",
            hours_ago(30)
        ),
    );
    // The host has no clone of demo, so git cannot remove the worktree there.
    let host_home = world.scratch.dir.join("host-home");
    std::fs::create_dir_all(host_home.join("dev/demo-worktrees/builds-android-1/.git")).unwrap();
    world.host_has(10, 2.0, 10 * 1024 * 1024);
    let host = crate::host::read_remote(&world.places).unwrap().remove(0);
    relieve_host(
        &world.places,
        &world.ssh,
        &host,
        (30 * 1024 * 1024, NOW),
        Run::Real,
    )
    .unwrap();
    assert_eq!(world.entries(), ["m1:builds-android-1"]);
    assert!(
        world
            .places
            .app_checkouts_removed("demo", Lane::ANDROID)
            .unwrap()
            .is_empty()
    );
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
    for (entry, hours) in [("m1:app-1", 50), ("m1:app-2", 30)] {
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
fn this_mac_takes_no_checkout_past_the_lane_cap() {
    let local: String = (1..=LANE_CAP).map(|n| format!("app-{n}\n")).collect();
    let world = World::new("size-local-cap", &local);
    let lack = lane_cap_lack(
        &world.places,
        &crate::testing::live_rule(&world.places),
        ("demo", Lane::ANDROID),
    )
    .unwrap()
    .expect("the lane is at its cap");
    assert!(lack.contains("the most a lane has"), "{lack}");
    let fewer: String = (1..LANE_CAP).map(|n| format!("app-{n}\n")).collect();
    let world = World::new("size-local-room", &fewer);
    assert_eq!(
        lane_cap_lack(
            &world.places,
            &crate::testing::live_rule(&world.places),
            ("demo", Lane::ANDROID),
        )
        .unwrap(),
        None
    );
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
    assert_eq!(owners.checkouts_of(&agent), Vec::<&str>::new());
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
    for (entry, ago) in [("m1:app-1", 60), ("m1:app-2", 30), ("m1:app-3", 40)] {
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

/// This Mac's answer to a probe: <cores>, a one-minute load of <load> and
/// <free_kib> of disk free.
fn this_mac(cores: u32, load: f64, free_kib: u64) -> std::result::Result<Probe, String> {
    crate::host::parse_probe(&format!(
        "os=Darwin\narch=arm64\ncores={cores}\nload={load} 0 0\ncpu_used_percent=10\nfree_kib={free_kib}\nmemory_free_percent=80\nmemory_bytes=16000000000\nswap_used_mib=0\nmemory_pressure_level=1\nprocs=300\nmax_procs=8000\n"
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
    grow_here_cleaning(world, probes, rooms, Cleaning::May)
}

/// `grow_here_while_a_build_holds_the_lane` with <cleaning> for the call.
fn grow_here_cleaning(
    world: &World,
    probes: Vec<std::result::Result<Probe, String>>,
    rooms: &std::cell::Cell<usize>,
    cleaning: Cleaning,
) -> (Option<Vec<String>>, Vec<String>) {
    let (said, heard) = channel();
    let free = world.build_on_thread(said);
    heard.recv_timeout(Duration::from_secs(30)).unwrap();
    // The build that asks has joined the line behind it.
    let (_ticket, _) = Queue::of(&world.places, "demo", Lane::ANDROID)
        .join(Where::Anywhere, 4)
        .unwrap();
    let asked = std::cell::Cell::new(0);
    let added = std::cell::RefCell::new(Vec::new());
    let here = Here {
        probe: &|| {
            let at = asked.get();
            asked.set(at + 1);
            probes[at.min(probes.len() - 1)].clone()
        },
        make_room: &|_| {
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
        &crate::testing::live_rule(&world.places),
        30 << 20,
        NOW,
        "1 build waited for the android lane's 1 checkout",
        (Room::Required, cleaning),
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

/// Each platform's lane has at most the checkouts the rule sets for it.
#[test]
fn a_lane_has_at_most_the_checkouts_its_rules_count_for_its_platform() {
    let world = World::new("size-lane-counts", "app-1\napp-2\n");
    std::fs::write(world.places.live_rule_file(), "checkouts-android-2\n").unwrap();
    let lack = lane_cap_lack(
        &world.places,
        &crate::testing::live_rule(&world.places),
        ("demo", Lane::ANDROID),
    )
    .unwrap()
    .expect("2 of 2");
    assert!(lack.contains("has 2 app checkouts"), "{lack}");
    std::fs::write(world.places.live_rule_file(), "checkouts-android-3\n").unwrap();
    assert_eq!(
        lane_cap_lack(
            &world.places,
            &crate::testing::live_rule(&world.places),
            ("demo", Lane::ANDROID),
        )
        .unwrap(),
        None
    );
    std::fs::write(world.places.live_rule_file(), "checkouts-mac-1\n").unwrap();
    assert_eq!(
        lane_cap_lack(
            &world.places,
            &crate::testing::live_rule(&world.places),
            ("demo", Lane::ANDROID),
        )
        .unwrap(),
        None,
        "the mac lane's count leaves the android lane's"
    );
}

/// Under a rule that runs every app build on this Mac, the checkouts on a
/// host count for neither a lane's cap nor its pool: no build takes them.
#[test]
fn under_apps_local_the_checkouts_on_a_host_count_for_no_lane_cap() {
    let world = World::new("size-cap-host", "app-1\nm1:app-2\n");
    std::fs::write(
        world.places.live_rule_file(),
        "apps-local+checkouts-android-2\n",
    )
    .unwrap();
    assert_eq!(
        lane_cap_lack(
            &world.places,
            &crate::testing::live_rule(&world.places),
            ("demo", Lane::ANDROID),
        )
        .unwrap(),
        None
    );
    std::fs::write(world.places.live_rule_file(), "checkouts-android-2\n").unwrap();
    assert!(
        lane_cap_lack(
            &world.places,
            &crate::testing::live_rule(&world.places),
            ("demo", Lane::ANDROID),
        )
        .unwrap()
        .is_some()
    );
}

/// Under a rule that runs every app build on this Mac, a waiting build asks
/// for a checkout on this Mac alone: no host takes one, whatever its room.
#[test]
fn under_apps_local_a_waiting_build_asks_this_mac_and_no_host_takes_a_checkout() {
    let world = World::new("size-grow-apps-local", "m1:app-1\n");
    std::fs::write(world.places.live_rule_file(), "apps-local\n").unwrap();
    let (said, heard) = channel();
    let free = world.build_on_thread(said);
    heard.recv_timeout(Duration::from_secs(30)).unwrap();
    // The build that holds m1:app-1 is no waiter for a checkout here; the
    // one that waits behind it is.
    let dir = world.places.root.join("demo/app-android.queue");
    let mine = std::process::id();
    std::fs::write(dir.join("order"), format!("{mine}-1\n424242-1\n")).unwrap();
    let Grew::NoHost { reason, lacks, .. } = super::grow(
        world.at(Lane::ANDROID),
        &crate::testing::live_rule(&world.places),
        0,
        NOW,
    )
    .unwrap() else {
        panic!("m1 has room, but takes no checkout");
    };
    assert_eq!(reason, "1 build waited for the android lane's 0 checkouts");
    assert!(lacks.is_empty(), "{lacks:?}");
    assert_eq!(world.entries(), ["m1:app-1"]);
    free.send(()).unwrap();
}

/// Under a rule that runs every app build on this Mac, the prune removes the
/// app checkouts on a host other than this Mac, whatever its disk holds and
/// whenever a build last used them, except the lane's last.
#[test]
fn under_apps_local_the_checkouts_on_another_host_are_removed_whatever_its_disk_holds() {
    let world = World::new("size-remove-host", "app-1\nm1:app-2\nm1:app-3\n");
    let places = &world.places;
    std::fs::write(places.live_rule_file(), "apps-local\n").unwrap();
    std::fs::create_dir_all(places.app_locks_dir("demo", Lane::ANDROID)).unwrap();
    for (entry, hours) in [("m1:app-2", 1), ("m1:app-3", 30)] {
        std::fs::write(
            places.app_lock_ended_file("demo", Lane::ANDROID, entry),
            hours_ago(hours).to_string(),
        )
        .unwrap();
    }
    let host_home = world.scratch.dir.join("host-home");
    for entry in ["app-2", "app-3"] {
        std::fs::create_dir_all(host_home.join("dev/demo-worktrees").join(entry)).unwrap();
    }
    world.host_has(10, 2.0, 900 * (1 << 20));
    let host = crate::host::read_remote(places).unwrap().remove(0);
    let lines = remove_checkouts_on(places, &world.ssh, &host, (NOW, Run::Dry)).unwrap();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(world.entries(), ["app-1", "m1:app-2", "m1:app-3"]);
    let lines = remove_checkouts_on(places, &world.ssh, &host, (NOW, Run::Real)).unwrap();
    assert_eq!(world.entries(), ["app-1"], "{lines:?}");
    assert!(
        lines.iter().all(|line| line.starts_with("removed m1:app-")
            && line.contains("every app build runs only on this Mac")),
        "{lines:?}"
    );
    assert!(!host_home.join("dev/demo-worktrees/app-2").exists());
    // `builds prune` removes them under the rule, and relieves the host's
    // disk instead under the rule before.
    std::fs::write(
        places.app_checkouts_file("demo", Lane::ANDROID),
        "app-1\nm1:app-4\n",
    )
    .unwrap();
    relieve_hosts(places, &world.ssh, 0, Run::Real, NOW).unwrap();
    assert_eq!(world.entries(), ["app-1"]);
}

#[test]
fn a_waiting_build_asks_this_mac_only_when_no_host_can_take_a_checkout() {
    let world = World::new("size-grow-no-host", "m1:app-1\n");
    let (said, heard) = channel();
    let free = world.build_on_thread(said);
    heard.recv_timeout(Duration::from_secs(30)).unwrap();
    let (_ticket, _) = Queue::of(&world.places, "demo", Lane::ANDROID)
        .join(Where::Anywhere, 4)
        .unwrap();
    // Every core of m1 is reserved.
    let busy = world.reserve("m1", 10);
    let Grew::NoHost { reason, .. } = super::grow(
        world.at(Lane::ANDROID),
        &crate::testing::live_rule(&world.places),
        0,
        NOW,
    )
    .unwrap() else {
        panic!("no host has room");
    };
    assert_eq!(reason, "1 build waited for the android lane's 1 checkout");
    assert_eq!(world.entries(), ["m1:app-1"]);
    // m1 has room: grow adds the checkout there.
    drop(busy);
    assert!(matches!(
        super::grow(
            world.at(Lane::ANDROID),
            &crate::testing::live_rule(&world.places),
            0,
            NOW,
        )
        .unwrap(),
        Grew::Added
    ));
    free.send(()).unwrap();
}

#[test]
fn a_look_while_waiting_runs_no_cleanup_when_this_macs_disk_is_short() {
    let world = World::new("size-here-no-cleaning", "m1:app-1\n");
    let _busy = world.reserve("m1", 10);
    let rooms = std::cell::Cell::new(0);
    let (did, added) = grow_here_cleaning(
        &world,
        vec![this_mac(14, 6.0, 33 << 20), this_mac(14, 6.0, 60 << 20)],
        &rooms,
        Cleaning::Not,
    );
    assert!(did.is_some(), "{did:?}");
    assert!(added.is_empty());
    assert_eq!(rooms.get(), 0);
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
/// processes that wait on the disk.
fn mac_probe(cores: u32, load: f64) -> Probe {
    Probe {
        platform: crate::host_platform::Platform::here(),
        memory: crate::host_memory::Memory::at_rest(),
        cores,
        load: [load, load, load],
        free_kib: 900_000_000,
        git_fails: None,
        nextest: crate::cargo_program::Has::Nothing,
        mutants: crate::cargo_program::Has::Nothing,
        node: crate::cargo_program::Has::Nothing,
        cpu_used_percent: Some(10),
        processes: crate::proc_limit::ProcessUse {
            count: 100,
            limit: 10_000,
        },
    }
}

fn host_named(name: &str) -> Host {
    Host {
        name: name.to_string(),
        target: Some(format!("user@{name}")),
        cores: 14,
    }
}

/// Growth places a checkout by the cores no reservation holds: a Mac at load
/// 0 with 1 core unreserved takes none, and a Mac at load 37 on 14 cores with
/// 10 unreserved takes one.
#[test]
fn a_hosts_room_is_its_unreserved_cores_never_its_load_average() {
    let host = host_named("this");
    let fits = |probe: Probe, unreserved: u32| {
        let free = [("this".to_string(), unreserved)];
        fitting_hosts(
            Lane::MAC,
            &[(host.clone(), Ok(probe))],
            judged(&free, &none_booked(&free)),
        )
        .0
    };
    assert_eq!(fits(mac_probe(14, 37.0), 10).len(), 1);
    assert!(
        fits(mac_probe(14, 0.0), 1).is_empty(),
        "a new checkout needs 2 unreserved cores, and 1 is unreserved"
    );
    assert_eq!(fits(mac_probe(14, 37.0), 2).len(), 1);
}

#[test]
fn growth_picks_the_host_with_the_most_unreserved_cores() {
    let probes = [
        (host_named("a"), Ok(mac_probe(14, 0.0))),
        (host_named("b"), Ok(mac_probe(14, 30.0))),
        (host_named("c"), Ok(mac_probe(14, 0.0))),
    ];
    let free = [
        ("a".to_string(), 6),
        ("b".to_string(), 12),
        ("c".to_string(), 1),
    ];
    let (fits, lacks) = fitting_hosts(Lane::MAC, &probes, judged(&free, &none_booked(&free)));
    let names: Vec<&str> = fits.iter().map(|fit| fit.host.name.as_str()).collect();
    assert_eq!(names, ["b", "a"], "b's load does not count, its cores do");
    assert!(
        lacks[0].contains("c has 1 of 14 cores unreserved"),
        "{lacks:?}"
    );
}

/// Of two hosts with as many unreserved cores, growth puts the checkout on
/// the one with more free disk left above the target.
#[test]
fn growth_picks_the_host_with_more_disk_on_a_tie_of_cores() {
    let mut roomy = mac_probe(10, 0.0);
    roomy.free_kib *= 2;
    let probes = [
        (host_named("a"), Ok(mac_probe(10, 0.0))),
        (host_named("b"), Ok(roomy)),
    ];
    let free = [("a".to_string(), 6), ("b".to_string(), 6)];
    let (fits, _) = fitting_hosts(Lane::MAC, &probes, judged(&free, &none_booked(&free)));
    let names: Vec<&str> = fits.iter().map(|fit| fit.host.name.as_str()).collect();
    assert_eq!(names, ["b", "a"]);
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
    let chosen = crate::lock::growth_while_waiting(
        at,
        &Where::On("m1".to_string()),
        Some(crate::testing::bare_growth(&world.places)),
        NOW,
    )
    .unwrap();
    assert!(chosen.is_none(), "it waits for m1's checkout");
    let anywhere = crate::lock::growth_while_waiting(
        at,
        &Where::Anywhere,
        Some(crate::testing::bare_growth(&world.places)),
        NOW,
    )
    .unwrap();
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
        super::grow_empty(
            world.at(Lane::ANDROID),
            &crate::testing::live_rule(&world.places),
            0,
            NOW,
        )
        .unwrap(),
        Grew::Added
    );
    assert_eq!(world.entries(), ["m1:builds-android-1"]);
    assert_eq!(
        super::grow_empty(
            world.at(Lane::ANDROID),
            &crate::testing::live_rule(&world.places),
            0,
            NOW,
        )
        .unwrap(),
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
        super::grow_empty(
            world.at(Lane::ANDROID),
            &crate::testing::live_rule(&world.places),
            0,
            NOW,
        )
        .unwrap(),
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
        make_room: &|_| Ok(()),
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
        &crate::testing::live_rule(&world.places),
        30 << 20,
        NOW,
        reason,
        (Room::Required, Cleaning::May),
        &here,
    )
    .unwrap();
    assert!(required.is_some(), "a waiting build needs cores here");
    assert!(added.borrow().is_empty());
    let optional = grow_here(
        world.at(Lane::ANDROID),
        &crate::testing::live_rule(&world.places),
        30 << 20,
        NOW,
        reason,
        (Room::Optional, Cleaning::May),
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
    let here = |_: &str, room: Room, _: Cleaning| -> Result<Option<Vec<String>>> {
        assert!(room == Room::Optional);
        Ok(Some(vec!["this Mac has 5 GiB free".to_string()]))
    };
    let growth = crate::lock::Growth {
        rule: crate::testing::live_rule(&world.places),
        target_kib: 30 << 20,
        here: Some(&here),
    };
    let Err(error) = crate::lock::take_where_owning(
        &world.places,
        &world.ssh,
        "demo",
        Lane::ANDROID,
        Where::Anywhere,
        growth,
        (None, crate::reservations::Need::default()),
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

const GIB: u64 = 1024 * 1024;

/// Records that a build let demo's <lane> checkout <entry> go an hour ago.
fn let_go(places: &Places, lane: Lane, entry: &str) {
    std::fs::create_dir_all(places.app_locks_dir("demo", lane)).unwrap();
    std::fs::write(
        places.app_lock_ended_file("demo", lane, entry),
        hours_ago(1).to_string(),
    )
    .unwrap();
}

/// Records that a build's build steps finished in demo's <lane> checkout
/// <entry> and let it go, so the checkout has grown.
fn grew(places: &Places, lane: Lane, entry: &str) {
    let_go(places, lane, entry);
    end_booking(places, "demo", lane, entry).unwrap();
}

/// Records that the build folders of demo's checkout <name> on this Mac take
/// <kib>, as the last command that wrote in them measured.
fn measured(places: &Places, name: &str, kib: u64) {
    let sizes: crate::sizes::Sizes = [(
        "target".to_string(),
        crate::usage::Measure {
            kib,
            newest: Some(hours_ago(1)),
        },
    )]
    .into();
    crate::sizes::write(places, &places.checkout_root("demo", name), &sizes).unwrap();
}

#[test]
fn a_lanes_grown_size_is_the_most_a_grown_checkout_here_took() {
    let world = World::new(
        "size-grown",
        "app-1\napp-2\napp-3 builds-booked 1800000000 1 build waited\nm1:app-4\n",
    );
    let places = &world.places;
    assert_eq!(
        grown_kib(places, "demo", Lane::ANDROID).unwrap(),
        checkout_kib(Lane::ANDROID),
        "builds has measured no grown checkout"
    );
    for (name, gib) in [("app-1", 17), ("app-2", 19), ("app-3", 30)] {
        measured(places, name, gib * GIB);
    }
    // builds added app-3, and a build that failed before its build steps
    // finished let it go, so it has not grown; m1's checkout has no measure
    // here.
    for entry in ["app-1", "app-2", "m1:app-4"] {
        grew(places, Lane::ANDROID, entry);
    }
    let_go(places, Lane::ANDROID, "app-3");
    assert_eq!(grown_kib(places, "demo", Lane::ANDROID).unwrap(), 19 * GIB);
    assert_eq!(
        booked_on(places, host::LOCAL).unwrap(),
        Booked {
            kib: 19 * GIB,
            checkouts: 1
        },
        "app-3 books the lane's grown size"
    );
    assert_eq!(booked_on(places, "m1").unwrap(), Booked::default());
}

/// Builds wait in three lanes, and m1's free disk covers one checkout's
/// grown size above the target: the first addition books its checkout's
/// size, and the other two see the booking and add none.
#[test]
fn three_lanes_that_add_at_once_add_one_checkout_when_the_disk_covers_one() {
    let world = World::new("size-booked", "");
    let places = &world.places;
    let lanes = [Lane::MAC, Lane::IOS, Lane::ANDROID];
    for lane in lanes {
        // Each lane has one grown checkout here, measured at 20 GiB, and two
        // builds in line for it.
        std::fs::write(places.app_checkouts_file("demo", lane), "app-1\n").unwrap();
        grew(places, lane, "app-1");
        let dir = places.root.join("demo").join(lane.queue_dir_name());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("order"), "1-1\n2-1\n").unwrap();
    }
    measured(places, "app-1", 20 * GIB);
    let target = 50 * GIB;
    world.host_has(10, 2.0, target + 25 * GIB);
    let start = std::sync::Barrier::new(lanes.len());
    let grown: Vec<Grew> = std::thread::scope(|scope| {
        let threads: Vec<_> = lanes
            .into_iter()
            .map(|lane| {
                let start = &start;
                let at = world.at(lane);
                scope.spawn(move || {
                    start.wait();
                    super::grow(at, &crate::testing::live_rule(at.places), target, NOW).unwrap()
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let added: Vec<Lane> = lanes
        .into_iter()
        .zip(&grown)
        .filter(|(_, grew)| **grew == Grew::Added)
        .map(|(lane, _)| lane)
        .collect();
    assert_eq!(added.len(), 1, "{grown:?}");
    let on_m1 = places
        .app_checkout_entries("demo")
        .unwrap()
        .iter()
        .filter(|entry| crate::app_remote::host_of(entry) == "m1")
        .count();
    assert_eq!(on_m1, 1);
    let set = places.app_checkouts_recorded("demo", added[0]).unwrap();
    let AddedBy::Builds { why, .. } = &set[1].added_by else {
        panic!("builds added it: {set:?}");
    };
    assert!(
        why.ends_with("75.0G free, which leaves 5.0G above the target of 50.0G once this checkout grows to about 20.0G"),
        "{why}"
    );
    for (lane, grew) in lanes.into_iter().zip(&grown) {
        if let Grew::NoHost { lacks, .. } = grew {
            let lack = format!(
                "m1 has 75.0G free, of which 20.0G is booked for 1 checkout that has not grown yet, and a {} lane checkout that grows to about 20.0G would take it under the target of 50.0G",
                lane.word()
            );
            assert_eq!(lacks, &[lack]);
        }
    }
}

/// A checkout that builds added stays at the next reading of the disk once it
/// has grown and a build used it: the addition kept the disk above the
/// target that the removal goes by.
#[test]
fn a_checkout_added_at_one_reading_stays_at_the_next_once_it_has_grown() {
    let world = World::new("size-added-stays", "m1:app-1\n");
    let places = &world.places;
    grew(places, Lane::ANDROID, "m1:app-1");
    let dir = places.root.join("demo/app-android.queue");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("order"), "1-1\n2-1\n").unwrap();
    let target = 50 * GIB;
    let grows = checkout_kib(Lane::ANDROID);
    world.host_has(10, 2.0, target + grows + GIB);
    assert!(grow(world.at(Lane::ANDROID), target, NOW).unwrap());
    assert_eq!(world.entries(), ["m1:app-1", "m1:builds-android-1"]);
    assert_eq!(
        booked_on(places, "m1").unwrap(),
        Booked {
            kib: grows,
            checkouts: 1
        },
        "the new checkout books its size, and the person's checkout nothing"
    );
    // Its first build's build steps filled it, and the build let it go.
    grew(places, Lane::ANDROID, "m1:builds-android-1");
    assert_eq!(booked_on(places, "m1").unwrap(), Booked::default());
    world.host_has(10, 2.0, target + GIB);
    let host = crate::host::read_remote(places).unwrap().remove(0);
    let lines = relieve_host(places, &world.ssh, &host, (target, NOW), Run::Real).unwrap();
    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(world.entries(), ["m1:app-1", "m1:builds-android-1"]);
}

/// A checkout a build used in the last day stays however far the disk is
/// under its target: the floor removes the one idle for longer, and says why
/// it kept the other.
#[test]
fn the_floor_keeps_a_checkout_a_build_used_in_the_last_day() {
    const GIB: u64 = 1024 * 1024;
    let world = World::new("size-floor-warm", "m1:app-1\nm1:app-2\nm1:app-3\n");
    let places = &world.places;
    std::fs::create_dir_all(places.app_locks_dir("demo", Lane::ANDROID)).unwrap();
    for (entry, hours) in [("m1:app-1", 2), ("m1:app-2", 23), ("m1:app-3", 25)] {
        std::fs::write(
            places.app_lock_ended_file("demo", Lane::ANDROID, entry),
            hours_ago(hours).to_string(),
        )
        .unwrap();
    }
    let host_home = world.scratch.dir.join("host-home");
    for entry in ["app-1", "app-2", "app-3"] {
        std::fs::create_dir_all(host_home.join("dev/demo-worktrees").join(entry)).unwrap();
    }
    world.host_has(10, 2.0, 10 * GIB);
    let host = crate::host::read_remote(places).unwrap().remove(0);
    let lines = relieve_host(places, &world.ssh, &host, (30 * GIB, NOW), Run::Real).unwrap();
    assert_eq!(world.entries(), ["m1:app-1", "m1:app-2"], "{lines:?}");
    assert!(lines[0].starts_with("removed m1:app-3"), "{lines:?}");
    assert!(
        lines.contains(
            &"kept m1:app-2 from demo's android app checkouts: a build used it 1380 minutes ago, within the last 24 hours"
                .to_string()
        ),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("kept m1:app-1") && line.contains("120 minutes ago")),
        "{lines:?}"
    );
}

/// The addition's one write of the lane's set records the checkout and its
/// booking: when that write fails, the set has neither, and a set that names
/// the checkout books it.
#[test]
fn a_checkout_and_its_booking_are_recorded_in_one_write() {
    use std::os::unix::fs::PermissionsExt;
    let world = World::new("size-one-write", "m1:app-1\n");
    let places = &world.places;
    grew(places, Lane::ANDROID, "m1:app-1");
    let dir = places.root.join("demo/app-android.queue");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("order"), "1-1\n2-1\n").unwrap();
    // The queue's and the host's guards exist, and the repo's folder takes no
    // new file, so the set's write fails.
    Queue::of(places, "demo", Lane::ANDROID).guard().unwrap();
    queue::guard_at(&places.app_host_guard_file("m1")).unwrap();
    let folder = places.root.join("demo");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let failed = super::grow(
        world.at(Lane::ANDROID),
        &crate::testing::live_rule(&world.places),
        0,
        NOW,
    );
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    let said = failed.expect_err("the set cannot be written").text();
    assert!(said.contains("app-android-checkouts"), "{said}");
    assert_eq!(world.entries(), ["m1:app-1"]);
    assert_eq!(booked_on(places, "m1").unwrap(), Booked::default());

    assert!(grow(world.at(Lane::ANDROID), 0, NOW).unwrap());
    assert_eq!(world.entries(), ["m1:app-1", "m1:builds-android-1"]);
    assert_eq!(booked_on(places, "m1").unwrap().checkouts, 1);
}

/// This Mac's addition hands the booking to the add that records the
/// checkout, in the line it writes: an add that fails records neither, and
/// one that writes the line books the checkout.
#[test]
fn this_macs_checkout_and_its_booking_are_recorded_in_one_write() {
    let world = World::new("size-here-one-write", "m1:app-1\n");
    grew(&world.places, Lane::ANDROID, "m1:app-1");
    let _busy = world.reserve("m1", 10);
    let probe = || this_mac(14, 6.0, 900_000_000);
    let make_room = |_| Ok(());
    let writes = |added_by| {
        let entry = "builds-android-1".to_string();
        let mut set = world.set();
        set.push(AppCheckout::new(&entry, added_by).unwrap());
        world
            .places
            .write_app_checkouts("demo", Lane::ANDROID, &set)
            .unwrap();
        Ok(entry)
    };
    let fails = |_| {
        Err(crate::fail::Fail::Message(
            "the set cannot be written".to_string(),
        ))
    };
    let failing = Here {
        probe: &probe,
        make_room: &make_room,
        add: &fails,
    };
    let writing = Here {
        probe: &probe,
        make_room: &make_room,
        add: &writes,
    };
    let grow_with = |here: &Here| {
        grow_here(
            world.at(Lane::ANDROID),
            &crate::testing::live_rule(&world.places),
            0,
            NOW,
            "1 build waited for the android lane's 1 checkout",
            (Room::Required, Cleaning::Not),
            here,
        )
    };
    let failed = grow_with(&failing);
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(world.entries(), ["m1:app-1"]);
    assert_eq!(
        booked_on(&world.places, host::LOCAL).unwrap(),
        Booked::default()
    );
    assert_eq!(grow_with(&writing).unwrap(), None);
    assert_eq!(world.entries(), ["m1:app-1", "builds-android-1"]);
    assert_eq!(booked_on(&world.places, host::LOCAL).unwrap().checkouts, 1);
}

#[test]
fn a_build_that_ends_the_booking_of_a_checkout_outside_the_set_fails() {
    let world = World::new("size-end-booking-gone", "m1:app-1\n");
    let said = end_booking(&world.places, "demo", Lane::ANDROID, "m1:app-9")
        .unwrap_err()
        .text();
    assert!(
        said.contains("m1:app-9 left demo's android app checkouts"),
        "{said}"
    );
    end_booking(&world.places, "demo", Lane::ANDROID, "m1:app-1").unwrap();
}

/// Install moves format 9's booking files into the checkouts' lines and
/// deletes them, so no lock folder keeps one.
#[test]
fn install_moves_format_9_booking_files_into_the_set() {
    let world = World::new(
        "size-format-9",
        "m1:app-1\nm1:builds-android-1 builds 1800000000 1 build waited\n",
    );
    let places = &world.places;
    let dir = places.app_locks_dir("demo", Lane::ANDROID);
    std::fs::create_dir_all(&dir).unwrap();
    for entry in ["m1:builds-android-1", "m1:app-1", "m1:gone-1"] {
        std::fs::write(dir.join(format!("{entry}.booked")), "1800000000").unwrap();
    }
    move_format_9_bookings(places).unwrap();
    let lines: Vec<String> = world.set().iter().map(AppCheckout::line).collect();
    assert_eq!(
        lines,
        [
            "m1:app-1",
            "m1:builds-android-1 builds-booked 1800000000 1 build waited"
        ]
    );
    let left: Vec<String> = crate::capped_store::entries_in(&dir)
        .unwrap()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(left.is_empty(), "{left:?}");
    let mut unmounted = places.clone();
    unmounted.root = world.scratch.dir.join("no-volume");
    let said = move_format_9_bookings(&unmounted).unwrap_err().text();
    assert!(said.contains("is not mounted"), "{said}");
}
