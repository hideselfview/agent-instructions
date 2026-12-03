//! Sizing a lane's app checkouts by its queue. A person records a lane's
//! first checkouts with `builds app-checkout`; builds adds more on a host when
//! builds wait for the lane, and removes the ones it added once no build has
//! used them for a while, so their disk comes back.
//!
//! App checkouts are one pool that the lanes share: the checkouts follow the
//! waiting builds. A build that joins a lane's queue and has to wait adds a
//! checkout (`grow`): on the host with the most unreserved cores, of those
//! with room for the lane's build step, disk free above the floor by one
//! checkout of the lane, and fewer than `HOST_CAP` app checkouts, while the
//! lane has fewer than `LANE_CAP`. A host's unreserved cores are the ones no
//! cargo run or app build step has reserved (reservations.rs), the same cores
//! that admit the work, never the cores its CPU left idle a moment ago or its
//! load average: a host can look idle while its cores are all reserved, and
//! its checkout would then wait for cores. A host whose memory is under
//! pressure takes no checkout. When only
//! disk keeps every host from taking the checkout, builds first removes the
//! idle checkouts of other lanes that have no build waiting
//! (`yield_for_waiting`), the one unused longest first, and the ones an agent
//! owns too: an owner that is not building yields its checkout, and takes
//! another by the usual rules when it next builds (app_owner.rs
//! `take_from_owner`). builds names the new checkout `builds-<lane>-<n>`
//! (`builds_name`) and
//! records it in the lane's set as its own, with when and why (lane.rs `AppCheckout`). Its first
//! build makes it on the host, as for a checkout `builds app-checkout --host`
//! records, and starts its cargo build folders from clones of the lane's
//! warmest checkout on that host (app_clone.rs), which is why a host with such
//! a checkout needs less free disk (`new_checkout_kib`). When no host can take one,
//! a waiting build adds a checkout on this Mac on the same terms
//! (`grow_here`), after the free-space floor deleted what it may and idle
//! checkouts of other lanes yielded when only the disk is short. A build that may run only on this Mac, in a lane with no checkout here, makes one local
//! checkout (worktree.rs `ensure_local_app_checkout`) that stays.
//!
//! A lane keeps a warm checkout. A build that finds its lane with no
//! checkout adds one under the lane's guard (`grow_empty`) whatever the cores
//! on the hosts or on this Mac, since the build's steps wait in line for cores
//! (reservations.rs) and a lane with no checkout fails every build. Only a
//! lack of disk, or a cap, on every host stops it, and the build's failure
//! says which host lacked what.
//!
//! A build that joins a lane's queue, and `builds prune`, remove each
//! checkout builds added that no build has used for `IDLE_MINUTES`
//! (`shrink`): its worktree and build folders on the host first, holding its
//! lock so no build takes it meanwhile, then its line in the set, with a line
//! in the lane's removal record that says why. On a host that has run the
//! lane's builds, `shrink` keeps the lane's warmest checkout, the one a build
//! used last. A checkout a person added
//! stays until a person removes it, or until the free-space floor takes it
//! (`relieve_host`, floor.rs), the floor's last step.
//!
//! Every read and change of the set that decides which checkouts there are
//! happens under the lane's queue guard (queue.rs `Queue::guard`), as does
//! every build's take of a lock (lock.rs), so two builds never add the same
//! checkout and no build takes one that `shrink` is removing. An addition on a
//! host also holds the host's guard (`Places::app_host_guard_file`) while it
//! counts the host's checkouts across repos and lanes and writes its own, so
//! builds of two lanes never pass `HOST_CAP` together. A build takes the
//! lane's guard first and the host's second, and nothing takes them the other
//! way round. A build asks the hosts for their load and disk before it takes
//! either guard, since asking takes a second or more, and reads the set again
//! under the lane's guard.

use crate::app_remote::{RemoteApp, entry_of, split};
use crate::fail;
use crate::fail::{Context, Result};
use crate::holder_run::HolderRun;
use crate::host::{self, Host, Probe, Ssh};
use crate::lane::{AddedBy, AppCheckout, Lane, Removed};
use crate::output::note;
use crate::places::Places;
use crate::prune::Run;
use crate::queue::{self, Queue};
use crate::reservations::{self, Capacity, Job};
use crate::text::{human, minutes_since};
use boards::app_build::Platform;
use std::path::PathBuf;

/// The most app checkouts a lane has. On 2026-11-16, the busiest day
/// recorded (85 android and 101 mac runs), 4 builds at once, waiting or
/// building, covered 97% of the minutes the mac lane had any and 90% of the
/// android lane's.
pub const LANE_CAP: usize = 4;

/// The most app checkouts one host holds, across repos and lanes. On the same
/// day, with each lane held to `LANE_CAP`, 6 builds at once covered 89% of
/// the minutes either lane had any.
pub const HOST_CAP: usize = 6;

/// How long a checkout builds added may go without a build before builds
/// removes it. On 2026-11-16, 96% of the gaps between two builds in one
/// checkout were under 30 minutes and 98% under 60; the longer ones were the
/// ends of a day's work.
pub const IDLE_MINUTES: i64 = 60;

/// Whether a host must have unreserved cores for the lane's build step
/// (reservations.rs) to take a new checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Room {
    /// The host's unreserved cores cover the step: a host without them would
    /// only make the checkout's builds wait.
    Required,
    /// Any host takes it: the lane has no checkout, and a build's steps wait
    /// in line for cores whichever host the checkout is on.
    Optional,
}

/// A host that may take a checkout: what `fitting_hosts` returns for it.
#[derive(Clone)]
struct Fit {
    host: Host,
    probe: Probe,
    /// The cores of the host that no reservation holds.
    unreserved: u32,
}

/// How long the removal record keeps a removal.
const REMOVED_KEPT_SECONDS: i64 = 12 * 3600;

/// About how much disk one built checkout of <lane> takes. On the M1 on
/// 2026-11-16, a mac lane checkout held 22 GiB (target-macos 9.0, bae-macos
/// 10.1, BaeKit 1.7, target 0.7) and an android lane checkout 10 GiB
/// (target-android 8.0, bae-android 0.9, target 0.7). The M1's first ios lane
/// checkout held 26.2 GiB after its first build and test run (target-ios 18,
/// bae-ios/bae/.build 5.2, BaeKit/Frameworks 3.0, and target 4 KiB, since
/// every cargo build there goes into target-ios).
pub fn checkout_kib(lane: Lane) -> u64 {
    const GIB: u64 = 1024 * 1024;
    const GIB_TENTHS: u64 = GIB / 10;
    match lane.platform() {
        Platform::Mac => 22 * GIB,
        Platform::Ios => 262 * GIB_TENTHS,
        Platform::Android => 10 * GIB,
        // A web app's checkout builds what the repo builds on this Mac, with
        // no Xcode or Gradle folders: measured with the cargo target alone.
        Platform::Web => GIB,
    }
}

/// How much of `checkout_kib` a new checkout of <lane> shares with the warmest
/// checkout it is cloned from (warm.rs `clone_lane`): its cargo folders,
/// target-macos 9.0 GiB and the host target 0.7 for the mac lane,
/// target-ios 18 and the host target, which holds 4 KiB, for the ios lane,
/// and target-android 8.0 and the host target 0.7 for the android lane, as
/// measured with `checkout_kib`. A clone shares every block with its source
/// until a build rewrites it, and a new checkout's first build rewrites only
/// the units of the crates that changed, so the clone adds none of these
/// blocks when the host is asked; `checkout_kib` less this is what the
/// checkout adds before its first build.
pub fn cloned_kib(lane: Lane) -> u64 {
    const GIB_TENTHS: u64 = 1024 * 1024 / 10;
    match lane.platform() {
        Platform::Mac => 97 * GIB_TENTHS,
        Platform::Ios => 180 * GIB_TENTHS,
        Platform::Android => 87 * GIB_TENTHS,
        Platform::Web => 7 * GIB_TENTHS,
    }
}

/// The disk a new checkout of <lane> adds on a host: `checkout_kib`, less
/// what its clone shares with a source there (`cloned_kib`) when the host has
/// one.
pub fn new_checkout_kib(lane: Lane, has_source: bool) -> u64 {
    if has_source {
        checkout_kib(lane) - cloned_kib(lane)
    } else {
        checkout_kib(lane)
    }
}

/// One repo's app lane, and the program that reaches its hosts: what sizing
/// reads and changes.
#[derive(Clone, Copy)]
pub struct RepoLane<'a> {
    pub places: &'a Places,
    pub ssh: &'a Ssh,
    pub repo: &'a str,
    pub lane: Lane,
}

/// The name of the <n>th app checkout of <lane> that builds names.
pub fn builds_name(lane: Lane, n: usize) -> String {
    format!("builds-{}-{n}", lane.word())
}

/// What a lane's queue needs of its pool's checkouts.
enum Demand {
    /// The builds in the lane's queue have a checkout each.
    None,
    /// The lane has `LANE_CAP` checkouts: the most; says so.
    AtCap(String),
    /// Builds wait: how many, for how many checkouts.
    Waits(String),
}

/// Whether more builds wait in <queue> than its pool has checkouts. This
/// counts every waiting build, not only the asking one: of two that wait, the
/// first to add may add the checkout that the queue then gives to the other. A
/// checkout an agent owns is no place for them, and the build that holds it
/// asks the pool for nothing, so the pool, its checkouts and the tickets that
/// ask it, is what sizing counts (app_owner.rs). The caller holds the lane's
/// queue guard.
fn demand(queue: &Queue, lane: Lane) -> Result<Demand> {
    let slots = queue.pool_size()?;
    let waiting = queue.pool_tickets()?;
    if waiting <= slots {
        return Ok(Demand::None);
    }
    if queue.lane_size()? >= LANE_CAP {
        return Ok(Demand::AtCap(format!(
            "{} lane has {LANE_CAP} app checkouts, those that agents own included, the most a lane has",
            lane.word()
        )));
    }
    let builds = crate::text::counted(waiting - slots, "build waited", "builds waited");
    Ok(Demand::Waits(format!(
        "{builds} for the {} lane's {}",
        lane.word(),
        crate::text::counted(slots, "checkout", "checkouts")
    )))
}

/// The hosts that may take a checkout, and what each other host lacks.
type Fitting = (Vec<Fit>, Vec<String>);

/// The hosts of <probes> that may take a checkout of <at>'s lane, and what
/// each other lacks (`fitting_hosts`), judged with the hosts that have a
/// checkout of the lane to clone from.
fn fitting(
    at: RepoLane,
    floor_kib: u64,
    probes: &[(Host, std::result::Result<Probe, String>)],
    room: Room,
) -> Result<Fitting> {
    let refusing: Vec<String> = host::refusing_builds_of(at.places, at.lane)?
        .into_iter()
        .map(|refusal| refusal.host)
        .collect();
    let mut cloning = Vec::new();
    for (host, _) in probes {
        if crate::app_clone::has_source(at, &host.name)? {
            cloning.push(host.name.clone());
        }
    }
    let capacities: Vec<Capacity> = probes
        .iter()
        .filter_map(|(host, probe)| {
            probe.as_ref().ok().map(|probe| Capacity {
                host: host.name.clone(),
                cores: probe.cores,
            })
        })
        .collect();
    let unreserved = reservations::unreserved(at.places, &capacities)?;
    Ok(fitting_hosts(
        at.lane,
        floor_kib,
        probes,
        Judged {
            refusing: &refusing,
            cloning: &cloning,
            unreserved: &unreserved,
            room,
        },
    ))
}

/// What `grow` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Grew {
    /// Builds added the checkout.
    Added,
    /// The lane's builds have a checkout each, or the lane has the most.
    Unneeded,
    /// Builds wait and no host can take a checkout: <reason> says how many
    /// wait for how many checkouts, <lacks> what each host lacks, and <room>
    /// the cores this Mac needs for the checkout, as the hosts did.
    NoHost {
        reason: String,
        lacks: Vec<String>,
        room: Room,
    },
}

/// Adds a checkout of <at>'s lane on a host for a build that joined the queue
/// and waits behind the builds that hold the lane's locks, when a host and the
/// caps allow it, and returns its entry. A host whose
/// free disk would go under <floor_kib> takes none. <now> is the time the
/// checkout's record gives, in seconds since 1970. When builds adds none, it
/// says why.
pub fn grow(at: RepoLane, floor_kib: u64, now: i64) -> Result<Grew> {
    grow_by(at, floor_kib, now, false)
}

/// `grow` for a build that finds its lane with no checkout at all: the lane
/// needs one whatever the queue says, and gets one only while it has none, so
/// two builds that find it empty at once add one between them.
pub fn grow_empty(at: RepoLane, floor_kib: u64, now: i64) -> Result<Grew> {
    grow_by(at, floor_kib, now, true)
}

/// `grow`, or `grow_empty` when <empty> is set: the lane's demand is its lack
/// of a checkout, not the builds that wait.
fn grow_by(at: RepoLane, floor_kib: u64, now: i64, empty: bool) -> Result<Grew> {
    let RepoLane {
        places,
        ssh,
        repo,
        lane,
    } = at;
    let mut probes = host::probe_all(places, ssh, host::read_remote(places)?);
    let queue = Queue::of(places, repo, lane);
    let needed = |queue: &Queue| -> Result<Demand> {
        if empty {
            Ok(Demand::Waits(format!(
                "no app checkout of the {} lane is recorded",
                lane.word()
            )))
        } else {
            demand(queue, lane)
        }
    };
    let room = if empty {
        Room::Optional
    } else {
        Room::Required
    };
    if let Demand::Waits(reason) = needed(&queue)?
        && fitting(at, floor_kib, &probes, room)?.0.is_empty()
    {
        let lines = yield_for_waiting(at, (floor_kib, now), &reason, &probes)?;
        for line in &lines {
            note(line);
        }
        if !lines.is_empty() {
            probes = host::probe_all(places, ssh, host::read_remote(places)?);
        }
    }
    let lane_guard = queue.guard()?;
    let mut set = places.app_checkouts_recorded(repo, lane)?;
    if empty && !set.is_empty() {
        return Ok(Grew::Unneeded);
    }
    let reason = match needed(&queue)? {
        Demand::None => return Ok(Grew::Unneeded),
        Demand::AtCap(said) => {
            note(format!("{repo}'s {said}, so builds adds none"));
            return Ok(Grew::Unneeded);
        }
        Demand::Waits(reason) => reason,
    };
    let (fits, mut lacks) = fitting(at, floor_kib, &probes, room)?;
    for fit in fits {
        let host = fit.host.clone();
        match add_on_host(at, &fit, (&reason, now), &mut set)? {
            Ok((entry, why)) => {
                announce_added(at, lane_guard, (&entry, &why), &host.name)?;
                return Ok(Grew::Added);
            }
            Err(lack) => lacks.push(lack),
        }
    }
    note(format!(
        "no host can take another {} lane checkout of {repo}: {}",
        lane.word(),
        lacks.join("; ")
    ));
    Ok(Grew::NoHost {
        reason,
        lacks,
        room,
    })
}

/// Adds a checkout of <at>'s lane on <fit>'s host, which `fitting` says can
/// take one, to <set> and records the set, under the host's guard; the caller holds the
/// lane's queue guard. <reason> and the time are what the record says. Returns
/// the new entry and why builds added it, or why the host takes no more.
fn add_on_host(
    at: RepoLane,
    fit: &Fit,
    (reason, now): (&str, i64),
    set: &mut Vec<AppCheckout>,
) -> Result<std::result::Result<(String, String), String>> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    let Fit {
        host,
        probe,
        unreserved,
    } = fit;
    let _host_guard = queue::guard_at(&places.app_host_guard_file(&host.name))?;
    let held = checkouts_on(places, &host.name)?;
    if held >= HOST_CAP {
        return Ok(Err(format!(
            "{} holds {held} app checkouts, the most a host holds",
            host.name
        )));
    }
    let taken: Vec<String> = places.app_checkout_entries(repo)?;
    let entry = (1..)
        .map(|n| entry_of(&host.name, &builds_name(lane, n)))
        .find(|entry| !taken.contains(entry))
        .expect("some number names no checkout");
    let why = format!(
        "{reason}, and host {} had {unreserved} of {} cores unreserved and {} of disk free",
        host.name,
        probe.cores,
        human(probe.free_kib)
    );
    let added_by = AddedBy::Builds {
        at: now,
        why: why.clone(),
    };
    set.push(AppCheckout::new(&entry, added_by)?);
    places.write_app_checkouts(repo, lane, set)?;
    Ok(Ok((entry, why)))
}

/// Ends the addition of the checkout <added> (its entry and why builds added
/// it) on the host <host>: lets go of the lane's queue guard, tells the
/// waiters, and says so.
fn announce_added(
    at: RepoLane,
    lane_guard: queue::Guard,
    (entry, why): (&str, &str),
    host: &str,
) -> Result<()> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    drop(lane_guard);
    queue::repoint(places, repo, lane)?;
    note(format!(
        "builds added {entry} to {repo}'s {} app checkouts: {why}; its first build makes it on host {host}",
        lane.word()
    ));
    Ok(())
}

/// Makes sure <at>'s lane has a checkout on the host <name>, which a build
/// that chose the host takes (`Where::On`): when the lane has none there,
/// adds one on the same terms as `grow` (the host answers, its free disk stays
/// above <floor_kib>, it holds fewer than `HOST_CAP` checkouts). Fails naming
/// why when the host takes none, and for a host builds does not know.
pub fn ensure_on(at: RepoLane, floor_kib: u64, name: &str, now: i64) -> Result<()> {
    let RepoLane {
        places,
        ssh,
        repo,
        lane,
    } = at;
    let chosen = crate::lock::Where::On(name.to_string());
    let on_host = |places: &Places| -> Result<bool> {
        Ok(places
            .app_checkouts_of(repo, lane)?
            .iter()
            .any(|entry| chosen.allows(entry)))
    };
    if on_host(places)? {
        return Ok(());
    }
    let host = host::named(places, name)?;
    let probes = host::probe_all(places, ssh, vec![host]);
    let queue = Queue::of(places, repo, lane);
    let lane_guard = queue.guard()?;
    // Another build may have added one while the host answered.
    if on_host(places)? {
        return Ok(());
    }
    let mut set = places.app_checkouts_recorded(repo, lane)?;
    let (fits, lacks) = fitting(at, floor_kib, &probes, Room::Required)?;
    let reason = format!("a build chose host {name}, which has none");
    let Some(fit) = fits.into_iter().next() else {
        fail!(
            "host {name} cannot take a {} lane checkout of {repo}: {}",
            lane.word(),
            lacks.join("; ")
        );
    };
    match add_on_host(at, &fit, (&reason, now), &mut set)? {
        Ok((entry, why)) => announce_added(at, lane_guard, (&entry, &why), name),
        Err(lack) => fail!(
            "host {name} cannot take a {} lane checkout of {repo}: {lack}",
            lane.word()
        ),
    }
}

/// What `grow_here` asks of its caller, which holds the tool that changes
/// this Mac's checkouts and build folders.
pub struct Here<'a> {
    /// Asks this Mac for its cores, load and free disk (host.rs `probe`).
    pub probe: &'a dyn Fn() -> std::result::Result<Probe, String>,
    /// Frees disk on this Mac by deleting what the free-space floor may
    /// (floor.rs `keep_floor`): the build folders of worktrees no agent
    /// works in, and shared caches' idle contents.
    pub make_room: &'a dyn Fn() -> Result<()>,
    /// Makes a new local checkout of the lane, recorded with the adder it is
    /// given, and returns its entry (worktree.rs
    /// `add_builds_local_app_checkout`).
    pub add: &'a dyn Fn(AddedBy) -> Result<String>,
}

/// Adds a checkout of <at>'s lane on this Mac for a build that joined the
/// lane's queue and waits behind the builds that hold the lane's locks, when
/// no host can take one (`grow` places a checkout on a
/// host with room first) and this Mac has unreserved cores for the lane's
/// build step, unless <room> is `Room::Optional`, for a lane with no
/// checkout: so one Mac never idles while every build of the lane waits on another. This Mac
/// takes one only with disk above <floor_kib> by one checkout of the lane;
/// when it lacks that, `Here::make_room` deletes what the floor may delete
/// first, once. The checkout is recorded as builds' own, so `shrink` removes
/// it once no build has used it. <now> is the time the record gives, in
/// seconds since 1970. Returns why this Mac takes none when it should have
/// taken one, and None when it added one or none was needed.
pub fn grow_here(
    at: RepoLane,
    floor_kib: u64,
    now: i64,
    reason: &str,
    room: Room,
    here: &Here,
) -> Result<Option<Vec<String>>> {
    let RepoLane {
        places,
        ssh: _,
        repo,
        lane,
    } = at;
    if let Some(lack) = local_cap_lack(places, repo, lane)? {
        return Ok(Some(vec![lack]));
    }
    let local = host::local_host(places)?;
    let mut probe = (here.probe)();
    let mut made_room = false;
    let (fits, lacks) = loop {
        let probes = [(local.clone(), probe.clone())];
        let (fits, lacks) = fitting(at, floor_kib, &probes, room)?;
        // Short of disk and nothing else: the host fits when its disk is
        // taken as free.
        let short_of_disk = match &probe {
            Ok(read) => {
                let roomy = [(
                    local.clone(),
                    Ok(Probe {
                        free_kib: u64::MAX,
                        ..read.clone()
                    }),
                )];
                !fitting(at, 0, &roomy, room)?.0.is_empty()
                    && read.free_kib
                        < floor_kib
                            + new_checkout_kib(lane, crate::app_clone::has_source(at, &local.name)?)
            }
            Err(_) => false,
        };
        if short_of_disk && !made_room {
            made_room = true;
            (here.make_room)()?;
            probe = (here.probe)();
            if let Ok(read) = &probe {
                for line in yield_for_waiting(
                    at,
                    (floor_kib, now),
                    reason,
                    &[(local.clone(), Ok(read.clone()))],
                )? {
                    note(line);
                }
                probe = (here.probe)();
            }
            continue;
        }
        break (fits, lacks);
    };
    let Some(Fit {
        probe, unreserved, ..
    }) = fits.into_iter().next()
    else {
        return Ok(Some(lacks));
    };
    let why = format!(
        "{reason}, and this Mac had {unreserved} of {} cores unreserved and {} of disk free while no host could take one",
        probe.cores,
        human(probe.free_kib)
    );
    let entry = (here.add)(AddedBy::Builds {
        at: now,
        why: why.clone(),
    })?;
    queue::repoint(places, repo, lane)?;
    note(format!(
        "builds added {entry} to {repo}'s {} app checkouts on this Mac: {why}",
        lane.word()
    ));
    Ok(None)
}

/// Why this Mac may not take another checkout of <repo>'s <lane>: the lane has
/// `LANE_CAP` checkouts or this Mac holds `HOST_CAP`, in both the checkouts
/// that agents own counted. None when it may.
pub fn local_cap_lack(places: &Places, repo: &str, lane: Lane) -> Result<Option<String>> {
    let size = Queue::of(places, repo, lane).lane_size()?;
    if size >= LANE_CAP {
        return Ok(Some(format!(
            "{repo}'s {} lane has {size} app checkouts, those that agents own included, the most a lane has",
            lane.word()
        )));
    }
    let held = checkouts_on(places, host::LOCAL)?;
    if held >= HOST_CAP {
        return Ok(Some(format!(
            "this Mac holds {held} app checkouts, those that agents own included, the most a host holds"
        )));
    }
    Ok(None)
}

/// What `fitting_hosts` judges the hosts by besides their probes.
struct Judged<'a> {
    /// The hosts that refuse the lane's builds.
    refusing: &'a [String],
    /// The hosts with a checkout of the lane to clone.
    cloning: &'a [String],
    /// The cores of each host that no reservation holds
    /// (`reservations::unreserved`).
    unreserved: &'a [(String, u32)],
    room: Room,
}

/// The hosts that may take a checkout of <lane>, the one with the most
/// unreserved cores first: of the hosts in <probes>, those that answer, take
/// jobs, are Macs, are not in `refusing`, have
/// unreserved cores for the lane's build step (`Job::of_lane`) when `room`
/// requires it, and would keep their free disk above <floor_kib> with one more
/// checkout of the lane, which takes only what its clone does not share
/// (`new_checkout_kib`) on a host in `cloning`. With them, what each other
/// host lacks. The caller checks `HOST_CAP` under the host's guard.
fn fitting_hosts(
    lane: Lane,
    floor_kib: u64,
    probes: &[(Host, std::result::Result<Probe, String>)],
    judged: Judged,
) -> (Vec<Fit>, Vec<String>) {
    let Judged {
        refusing,
        cloning,
        unreserved,
        room,
    } = judged;
    let mut fits: Vec<Fit> = Vec::new();
    let mut lacks = Vec::new();
    for (host, probe) in probes {
        if let Some(why) = host::passed_over(host, probe, floor_kib) {
            lacks.push(why.to_string());
            continue;
        }
        let Ok(probe) = probe else {
            unreachable!("passed_over passes over a host that does not answer");
        };
        let adds = new_checkout_kib(lane, cloning.contains(&host.name));
        let free = unreserved
            .iter()
            .find(|(name, _)| *name == host.name)
            .map(|(_, free)| *free)
            .expect("`fitting` gives every host that answered its unreserved cores");
        let need = Capacity {
            host: host.name.clone(),
            cores: probe.cores,
        }
        .request(Job::of_lane(lane));
        if probe.platform.os != crate::host_platform::Os::Mac {
            lacks.push(format!(
                "{} runs {}, and app builds run only on a Mac",
                host.name,
                probe.platform.os.word()
            ));
        } else if refusing.contains(&host.name) {
            lacks.push(format!(
                "{} cannot build the mac lane (`builds health` says why)",
                host.name
            ));
        } else if room == Room::Required && free < need {
            lacks.push(format!(
                "{} has {free} of {} cores unreserved, under the {need} that a {} lane build step reserves",
                host.name,
                probe.cores,
                lane.word()
            ));
        } else if probe.free_kib < floor_kib + adds {
            lacks.push(format!(
                "{} has {} free, and a {} lane checkout that adds about {} would take it under the floor of {}",
                host.name,
                human(probe.free_kib),
                lane.word(),
                human(adds),
                human(floor_kib)
            ));
        } else {
            fits.push(Fit {
                host: host.clone(),
                probe: probe.clone(),
                unreserved: free,
            });
        }
    }
    fits.sort_by_key(|fit| std::cmp::Reverse(fit.unreserved));
    (fits, lacks)
}

/// How many app checkouts of the pools, of every repo's lanes on the volume,
/// are on <host>: the checkouts that agents own count for the disk they take
/// (the free-space floor), and for nothing else, since a build runs in one
/// only while its agent builds.
fn checkouts_on(places: &Places, host_name: &str) -> Result<usize> {
    let mut count = 0;
    for repo in places.repo_folder_names()? {
        count += places
            .app_checkout_entries(&repo)?
            .iter()
            .filter(|entry| crate::app_remote::host_of(entry) == host_name)
            .count();
    }
    Ok(count)
}

/// When a build last used <entry>, a checkout of <at>'s lane: the later of
/// when the last build let its lock go and the times in its last holder's
/// record of its run (for a build that stopped before it could write when it
/// let go). Seconds since 1970; None when neither record exists.
pub fn last_use(at: RepoLane, entry: &str) -> Result<Option<i64>> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    let mut last: Option<i64> = None;
    let ended = places.app_lock_ended_file(repo, lane, entry);
    match std::fs::read_to_string(&ended) {
        Ok(text) => match text.trim().parse::<i64>() {
            Ok(at) => last = last.max(Some(at)),
            Err(_) => fail!("{} holds no time: {text:?}", ended.display()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => fail!("reading {}: {error}", ended.display()),
    }
    if let Some(run) = HolderRun::read(&places.app_lock_run_file(repo, lane, entry))? {
        last = last.max(Some(run.checkout_at()));
        if let Some(step) = run.step {
            last = last.max(Some(step.started_at));
        }
    }
    Ok(last)
}

/// Removes each checkout of <at>'s lane that builds added and no build has
/// used for `IDLE_MINUTES`, or with <run> dry, says which it would remove,
/// except the lane's warmest checkout on a host that has run its builds
/// (`warmest_per_host`). A
/// checkout whose host does not answer, or whose removal there fails, stays
/// in the set, builds prints why, and the next `shrink` removes it. <now> is
/// the time it judges idleness by, in seconds since 1970.
pub fn shrink(at: RepoLane, run: Run, now: i64) -> Result<()> {
    let RepoLane {
        places, repo, lane, ..
    } = at;
    let recorded = places.app_checkouts_recorded(repo, lane)?;
    let warmest = warmest_per_host(at, &recorded)?;
    for checkout in recorded {
        let AddedBy::Builds { at: added_at, .. } = checkout.added_by else {
            continue;
        };
        let entry = checkout.into_entry();
        if warmest.contains(&entry) {
            continue;
        }
        let Some(lock) = lock_checkout(places, repo, lane, &entry)? else {
            // A build holds it.
            continue;
        };
        // An agent that owns it builds in it again, however long it sits idle.
        // An owner records its checkout while it holds the lock, so an owner
        // cannot appear while this holds it.
        if crate::app_owner::read(places, repo, lane)?.reserves(&entry) {
            continue;
        }
        remove_if_idle(at, &lock, Idle { added_at, now }, run)?;
    }
    Ok(())
}

/// The checkouts of <recorded>, the lane's set, that `shrink` keeps: on each
/// host where a build has used a checkout of the lane, the one a build used
/// last, so that the lane keeps a warm checkout there (a build in a lane with
/// none starts on a cold one). A host where no build used any stays out.
fn warmest_per_host(at: RepoLane, recorded: &[AppCheckout]) -> Result<Vec<String>> {
    let mut warmest: Vec<(String, i64, String)> = Vec::new();
    for checkout in recorded {
        let entry = checkout.entry();
        let Some(used) = last_use(at, entry)? else {
            continue;
        };
        let host = crate::app_remote::host_of(entry).to_string();
        match warmest.iter_mut().find(|(on, ..)| *on == host) {
            Some(best) if (best.1, &best.2) >= (used, &entry.to_string()) => {}
            Some(best) => *best = (host, used, entry.to_string()),
            None => warmest.push((host, used, entry.to_string())),
        }
    }
    Ok(warmest.into_iter().map(|(_, _, entry)| entry).collect())
}

/// The times `shrink` judges a checkout builds added by, in seconds since
/// 1970: when builds added it, and now.
#[derive(Clone, Copy)]
struct Idle {
    added_at: i64,
    now: i64,
}

/// `shrink` for the checkout of <at>'s lane whose lock <lock> the caller
/// holds.
fn remove_if_idle(at: RepoLane, lock: &CheckoutLock, times: Idle, run: Run) -> Result<()> {
    let entry = lock.entry.as_str();
    let RepoLane {
        places,
        ssh,
        repo,
        lane,
    } = at;
    let Idle { added_at, now } = times;
    let idle = minutes_since(
        now,
        last_use(at, entry)?.map_or(added_at, |used| used.max(added_at)),
    );
    if idle < IDLE_MINUTES {
        return Ok(());
    }
    let why = format!("no build used it for {idle} minutes");
    let shown = format!("{entry} from {repo}'s {} app checkouts", lane.word());
    if run.dry() {
        note(format!("would remove {shown} ({why})"));
        return Ok(());
    }
    if let Err(said) = remove_on_host(places, ssh, (repo, lane, entry), lock) {
        note(format!("kept {shown}, though {why}: {said}"));
        return Ok(());
    }
    let removal = Removed {
        at: now,
        entry: entry.to_string(),
        why: why.clone(),
    };
    take_out(places, repo, lane, lock, Some(removal))?;
    note(format!(
        "removed {shown} and its worktree and build folders on the host: {why}"
    ));
    Ok(())
}

/// The lock of one app checkout, which this process holds until the value
/// is dropped.
pub struct CheckoutLock {
    /// The build volume of the checkout.
    volume: PathBuf,
    file: std::fs::File,
    entry: String,
}

impl std::os::fd::AsFd for CheckoutLock {
    fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.file.as_fd()
    }
}

impl CheckoutLock {
    pub fn reservation(&self) -> crate::app_lock_guard::CheckoutLock<'_> {
        use std::os::fd::AsFd;
        crate::app_lock_guard::CheckoutLock::new(&self.volume, self.as_fd(), None)
    }
}

/// Takes the lock of <repo>'s <lane> app checkout <entry>, making the lane's
/// lock folder when it has none; None while a build holds the lock. Fails
/// when, with the lock held, the lane's set has no such checkout: only a
/// holder of the lock takes a checkout out of the set (`take_out`), so it
/// stays in the set while the lock is held.
pub fn lock_checkout(
    places: &Places,
    repo: &str,
    lane: Lane,
    entry: &str,
) -> Result<Option<CheckoutLock>> {
    let dir = places.app_locks_dir(repo, lane);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let path = places.app_lock_file(repo, lane, entry);
    let Some(file) = crate::flock::try_lock_creating(&path, libc::LOCK_EX)? else {
        return Ok(None);
    };
    let lock = CheckoutLock {
        volume: places.root.clone(),
        file,
        entry: entry.to_string(),
    };
    require_in_set(places, repo, lane, entry)?;
    Ok(Some(lock))
}

/// Fails unless <repo>'s <lane> set has the app checkout <entry>.
pub fn require_in_set(places: &Places, repo: &str, lane: Lane, entry: &str) -> Result<()> {
    if !places
        .app_checkouts_of(repo, lane)?
        .iter()
        .any(|e| e == entry)
    {
        fail!(
            "{entry} is not one of {repo}'s {} app checkouts",
            lane.word()
        );
    }
    Ok(())
}

/// How `wait_checkout` ended.
pub enum Waited {
    /// The holder let go, and the checkout is still in the lane's set.
    Taken(CheckoutLock),
    /// A takeover or an install stopped this build during the wait.
    Stopped,
    /// The holder removed the checkout from the lane while this waited, and
    /// the lane may have a checkout of the same name again.
    Gone,
}

/// Waits for the lock of <repo>'s <lane> app checkout <entry> until the build
/// that holds it lets go, then takes it as `lock_checkout` does
/// (lock_wake.rs `wait_for_lock`). A stop signal fails the wait.
pub fn wait_checkout(places: &Places, repo: &str, lane: Lane, entry: &str) -> Result<Waited> {
    let file = places.app_lock_file(repo, lane, entry);
    let waiting_for = format!("{entry}'s lock");
    let Some(locked) =
        crate::lock_wake::wait_for_lock(&file, &waiting_for, &crate::lock::takeover_stopped)?
    else {
        return Ok(Waited::Stopped);
    };
    let lock = CheckoutLock {
        volume: places.root.clone(),
        file: locked,
        entry: entry.to_string(),
    };
    taken_or_gone(places, repo, lane, lock)
}

/// <lock>, which the caller just took after a wait, as `Waited::Taken` when
/// the lane's set has its checkout and its lock file is the file locked.
/// A holder that removed the checkout deleted its lock file: the lock is on a
/// file no one else can take, whether or not the lane's set has a checkout of
/// that name again (a build that waited added one).
fn taken_or_gone(places: &Places, repo: &str, lane: Lane, lock: CheckoutLock) -> Result<Waited> {
    let _guard = Queue::of(places, repo, lane).guard()?;
    let in_set = places.app_checkouts_of(repo, lane)?.contains(&lock.entry);
    let file = places.app_lock_file(repo, lane, &lock.entry);
    Ok(if in_set && crate::flock::names(&lock.file, &file)? {
        Waited::Taken(lock)
    } else {
        Waited::Gone
    })
}

/// Takes the checkout that <lock> locks out of <repo>'s <lane> set, under the
/// lane's queue guard, and deletes its lock file and the records beside it
/// (its last holder's run and when that holder let it go). With <removal>,
/// builds removed the checkout, which it added on a host: the lane's removal
/// record gets the line, and the folder here that holds the checkout's copied
/// results goes too. Then it tells the builds in the lane's queue to read the
/// set again. <lock> comes from `lock_checkout`, which found the checkout in
/// the set.
pub fn take_out(
    places: &Places,
    repo: &str,
    lane: Lane,
    lock: &CheckoutLock,
    removal: Option<Removed>,
) -> Result<()> {
    let guard = Queue::of(places, repo, lane).guard()?;
    write_out(places, repo, lane, lock, removal)?;
    drop(guard);
    queue::repoint(places, repo, lane)
}

/// Takes <entry> out of <repo>'s <lane> set and, when an agent owns it, from
/// the agent, whose next build says <why> (app_owner.rs). The caller holds
/// the lane's queue guard.
pub fn forget(places: &Places, repo: &str, lane: Lane, entry: &str, why: &str) -> Result<()> {
    let mut set = places.app_checkouts_recorded(repo, lane)?;
    set.retain(|checkout| checkout.entry() != entry);
    places.write_app_checkouts(repo, lane, &set)?;
    crate::app_owner::take_from_owner(places, repo, lane, entry, why).map(|_| ())
}

/// `take_out`'s changes to the set and the records, for a caller that holds
/// the lane's queue guard.
fn write_out(
    places: &Places,
    repo: &str,
    lane: Lane,
    lock: &CheckoutLock,
    removal: Option<Removed>,
) -> Result<()> {
    let entry = lock.entry.as_str();
    let why = removal
        .as_ref()
        .map_or("a person removed it", |removal| removal.why.as_str());
    forget(places, repo, lane, entry, why)?;
    if let Some(removal) = removal {
        let mut removals: Vec<Removed> = places
            .app_checkouts_removed(repo, lane)?
            .into_iter()
            .filter(|kept| kept.at > removal.at - REMOVED_KEPT_SECONDS)
            .collect();
        removals.push(removal);
        let text: String = removals
            .iter()
            .map(|removal| format!("{}\n", removal.line()))
            .collect();
        crate::whole_file::write(&places.app_checkouts_removed_file(repo, lane), text)?;
        let folder = places.checkout_root(repo, entry);
        match std::fs::remove_dir_all(&folder) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                fail!("removing {}: {error}", folder.display())
            }
            _ => {}
        }
    }
    for file in [
        places.app_lock_file(repo, lane, entry),
        places.app_lock_run_file(repo, lane, entry),
        places.app_lock_ended_file(repo, lane, entry),
    ] {
        match std::fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                fail!("removing {}: {error}", file.display())
            }
            _ => {}
        }
    }
    Ok(())
}

/// An app checkout the free-space floor may remove (floor.rs): its lane and
/// entry, and when a build last used it or, if later, builds added it, in
/// seconds since 1970, as `shrink` judges idleness (None for a checkout a
/// person added that no build has used).
#[derive(Debug, PartialEq, Eq)]
pub struct Removable {
    pub repo: String,
    pub lane: Lane,
    pub entry: String,
    pub used: Option<i64>,
    /// An agent that runs owns it (app_owner.rs): the floor takes it only
    /// after every checkout no agent owns, and only while no build holds it.
    pub owned: bool,
}

impl Removable {
    /// What the line for a removal says of an owner: its next build takes
    /// another checkout of the lane by the usual rules.
    pub fn owner_note(&self) -> &'static str {
        if self.owned {
            "; an agent owned it, and takes another checkout when it next builds"
        } else {
            ""
        }
    }

    /// How long it went without a build, as of <now>.
    pub fn unused(&self, now: i64) -> String {
        match self.used {
            Some(at) => format!("no build used it for {} minutes", minutes_since(now, at)),
            None => "no build has used it".to_string(),
        }
    }

    /// The checkout as the output names it.
    pub fn shown(&self) -> String {
        format!(
            "{} from {}'s {} app checkouts",
            self.entry,
            self.repo,
            self.lane.word()
        )
    }
}

/// The app checkouts of every repo's lanes on the volume whose entry <pick>
/// picks that the free-space floor may remove: first the ones no agent owns,
/// then the ones an agent that runs owns (app_owner.rs), each the one no build
/// used for longest first and one no build has used before any. An owner
/// whose checkout goes takes another by the usual rules when it next builds;
/// `remove_for_floor` keeps a checkout while a build holds it, so an agent
/// that builds keeps the one it builds in.
pub fn removable(
    places: &Places,
    ssh: &Ssh,
    pick: &dyn Fn(&str) -> bool,
) -> Result<Vec<Removable>> {
    let mut found = walk_checkouts(places, ssh, &|_, _| Ok(true), pick)?;
    // Stable: the order each kind keeps is least recently used first.
    found.sort_by_key(|checkout| checkout.owned);
    Ok(found)
}

/// Every checkout of the lanes of every repo on the volume whose entry <pick>
/// picks, in the lanes <take> says to take, the
/// one no build used for longest first and one no build has used before any.
fn walk_checkouts(
    places: &Places,
    ssh: &Ssh,
    take: &dyn Fn(&str, Lane) -> Result<bool>,
    pick: &dyn Fn(&str) -> bool,
) -> Result<Vec<Removable>> {
    let mut found = Vec::new();
    for repo in places.repo_folder_names()? {
        for lane in crate::repo_lanes::with_files(places, &repo)? {
            if !take(&repo, lane)? {
                continue;
            }
            let owners = crate::app_owner::read(places, &repo, lane)?;
            for checkout in places.app_checkouts_recorded(&repo, lane)? {
                let added = match checkout.added_by {
                    AddedBy::Builds { at, .. } => Some(at),
                    AddedBy::Person => None,
                };
                let entry = checkout.into_entry();
                if !pick(&entry) {
                    continue;
                }
                let at = RepoLane {
                    places,
                    ssh,
                    repo: &repo,
                    lane,
                };
                let used = last_use(at, &entry)?.max(added);
                let owned = owners.reserves(&entry);
                found.push(Removable {
                    repo: repo.clone(),
                    lane,
                    entry,
                    used,
                    owned,
                });
            }
        }
    }
    found.sort_by(|a, b| {
        a.used
            .cmp(&b.used)
            .then_with(|| (&a.repo, &a.entry).cmp(&(&b.repo, &b.entry)))
    });
    Ok(found)
}

/// Removes <checkout> for the free-space floor, for <why>, at <now>: under
/// its lane's queue guard, so that two removals at once never leave a lane
/// with no checkout, it keeps the lane's last checkout and one a build holds,
/// and otherwise runs <remove_there>, which removes the checkout's worktree
/// and build folders, and takes it out of its lane with a line in the lane's
/// removal record. The guard stays held while <remove_there> runs, so a
/// build waits for the lane's set meanwhile. With <run> dry it removes
/// nothing. Returns the line that says what it removed or would remove, or
/// why it kept the checkout.
pub fn remove_for_floor(
    places: &Places,
    checkout: &Removable,
    (why, now): (&str, i64),
    run: Run,
    remove_there: &dyn Fn(&CheckoutLock) -> std::result::Result<(), String>,
) -> Result<std::result::Result<String, String>> {
    let Removable {
        repo, lane, entry, ..
    } = checkout;
    let shown = checkout.shown();
    let guard = Queue::of(places, repo, *lane).guard()?;
    let set = places.app_checkouts_of(repo, *lane)?;
    if !set.contains(entry) {
        return Ok(Err(format!("kept {shown}: it left the lane meanwhile")));
    }
    if set.len() <= 1 {
        return Ok(Err(format!(
            "kept {shown}: it is the lane's last app checkout"
        )));
    }
    let Some(lock) = lock_checkout(places, repo, *lane, entry)? else {
        return Ok(Err(format!("kept {shown}: a build holds it")));
    };
    if run.dry() {
        return Ok(Ok(format!("would remove {shown} ({why})")));
    }
    if let Err(said) = remove_there(&lock) {
        return Ok(Err(format!("kept {shown}: {said}")));
    }
    let removal = Removed {
        at: now,
        entry: entry.clone(),
        why: why.to_string(),
    };
    write_out(places, repo, *lane, &lock, Some(removal))?;
    drop(guard);
    queue::repoint(places, repo, *lane)?;
    Ok(Ok(format!(
        "removed {shown} and its worktree and build folders ({why})"
    )))
}

/// The idle checkouts of other lanes that a waiting lane may take disk from:
/// every checkout of the lanes of every repo on the volume but <except>'s that
/// <pick> picks, in a lane with no build waiting for its pool, the one no
/// build used for longest first. An agent's owned checkout counts too: an
/// owner whose build holds the lock is kept by its lock (`remove_for_floor`).
fn idle_elsewhere(
    places: &Places,
    ssh: &Ssh,
    except: (&str, Lane),
    pick: &dyn Fn(&str) -> bool,
) -> Result<Vec<Removable>> {
    let take = |repo: &str, lane: Lane| -> Result<bool> {
        if (repo, lane) == except {
            return Ok(false);
        }
        let queue = Queue::of(places, repo, lane);
        Ok(queue.pool_tickets()? <= queue.pool_size()?)
    };
    walk_checkouts(places, ssh, &take, pick)
}

/// Frees disk for a checkout of <at>'s lane, whose builds wait, on a host of
/// <probes> that lacks only disk for it: removes the idle checkouts of other
/// lanes on that host (`idle_elsewhere`) until the host has the floor plus
/// what the checkout adds free, asking the host again after each removal.
/// Takes the other lanes' queue guards one at a time, so the caller holds no
/// lane's guard. Returns a line for each checkout it removed or kept; empty
/// when no host lacks only disk.
pub fn yield_for_waiting(
    at: RepoLane,
    (floor_kib, now): (u64, i64),
    reason: &str,
    probes: &[(Host, std::result::Result<Probe, String>)],
) -> Result<Vec<String>> {
    let RepoLane {
        places, ssh, lane, ..
    } = at;
    // Every need but the disk, judged as if each host had the disk.
    let roomy: Vec<(Host, std::result::Result<Probe, String>)> = probes
        .iter()
        .map(|(host, probe)| {
            let probe = probe.clone().map(|mut probe| {
                probe.free_kib = u64::MAX;
                probe
            });
            (host.clone(), probe)
        })
        .collect();
    let (mut able, _) = fitting(at, 0, &roomy, Room::Required)?;
    able.sort_by(|a, b| a.host.name.cmp(&b.host.name));
    let mut lines = Vec::new();
    for Fit { host, .. } in able {
        let Some((_, Ok(probe))) = probes.iter().find(|(other, _)| other.name == host.name) else {
            unreachable!("`fitting` keeps only hosts of <probes> that answered");
        };
        let needs =
            floor_kib + new_checkout_kib(lane, crate::app_clone::has_source(at, &host.name)?);
        let mut free_kib = probe.free_kib;
        if free_kib >= needs {
            continue;
        }
        let on_host = |entry: &str| crate::app_remote::host_of(entry) == host.name;
        for checkout in idle_elsewhere(places, ssh, (at.repo, lane), &on_host)? {
            if free_kib >= needs {
                break;
            }
            let why = format!(
                "{reason}, and host {} had {} free, under the floor of {} plus the {} that a {} lane checkout adds, while {}",
                host.name,
                human(free_kib),
                human(floor_kib),
                human(needs - floor_kib),
                lane.word(),
                checkout.unused(now)
            );
            let removed = remove_for_floor(places, &checkout, (&why, now), Run::Real, &|lock| {
                remove_on_host(
                    places,
                    ssh,
                    (&checkout.repo, checkout.lane, &checkout.entry),
                    lock,
                )
            })?;
            match removed {
                Ok(line) => lines.push(line),
                Err(kept) => {
                    lines.push(kept);
                    continue;
                }
            }
            match host::probe(places, ssh, &host) {
                Ok(probe) => free_kib = probe.free_kib,
                Err(said) => {
                    lines.push(format!(
                        "host {} did not answer after the removal: {said}",
                        host.name
                    ));
                    break;
                }
            }
        }
        if free_kib >= needs {
            break;
        }
    }
    Ok(lines)
}

/// Removes the worktree and build folders on its host of <repo>'s <lane>
/// checkout <entry>, whose lock <lock> the caller holds.
fn remove_on_host(
    places: &Places,
    ssh: &Ssh,
    (repo, lane, entry): (&str, Lane, &str),
    lock: &CheckoutLock,
) -> std::result::Result<(), String> {
    match RemoteApp::find(places, ssh, repo, lane, entry, lock.reservation()) {
        Ok(Some(remote)) => remote.remove(),
        // A checkout on this Mac: its worktree goes, and `write_out` removes
        // its build root's copied results.
        Ok(None) => crate::floor::remove_worktree(places, repo, entry),
        Err(error) => Err(error.text()),
    }
}

/// Removes the app checkouts on <host> that no build holds, the one no build
/// used for longest first, while the host's build volume has less free than
/// <floor_kib>, after its own prune deleted everything else it may: the
/// floor's last step (floor.rs), which only this Mac can take for a host,
/// since the lanes' sets are here. Each lane keeps its last checkout
/// (`remove_for_floor`). After each removal it asks the host for its free
/// space again. With <run> dry, it says which checkout it would remove
/// first. <now> is the time it judges by, in seconds since 1970. Returns one
/// line for each checkout it removed or kept, for `builds health` to show.
pub fn relieve_host(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    (floor_kib, now): (u64, i64),
    run: Run,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let mut free_kib = match host::probe(places, ssh, host) {
        Ok(probe) => probe.free_kib,
        Err(said) => {
            lines.push(format!("kept host {}'s app checkouts: {said}", host.name));
            return Ok(lines);
        }
    };
    if free_kib >= floor_kib {
        return Ok(lines);
    }
    let on_host = |entry: &str| split(entry).is_some_and(|(on, _)| on == host.name);
    let found = removable(places, ssh, &on_host)?;
    for checkout in found {
        if free_kib >= floor_kib {
            break;
        }
        let why = format!(
            "host {} had {} free, under the floor of {}, after its own prune, and {}{}",
            host.name,
            human(free_kib),
            human(floor_kib),
            checkout.unused(now),
            checkout.owner_note()
        );
        let removed = remove_for_floor(places, &checkout, (&why, now), run, &|lock| {
            remove_on_host(
                places,
                ssh,
                (&checkout.repo, checkout.lane, &checkout.entry),
                lock,
            )
        })?;
        match removed {
            Ok(line) => lines.push(line),
            Err(kept) => {
                lines.push(kept);
                continue;
            }
        }
        if run.dry() {
            break;
        }
        match host::probe(places, ssh, host) {
            Ok(probe) => free_kib = probe.free_kib,
            Err(said) => {
                lines.push(format!(
                    "host {} did not answer after the removal: {said}",
                    host.name
                ));
                break;
            }
        }
    }
    Ok(lines)
}

/// `relieve_host` for every recorded host, for `builds prune`, after each
/// host's own prune: prints what it did.
pub fn relieve_hosts(places: &Places, ssh: &Ssh, floor_kib: u64, run: Run, now: i64) -> Result<()> {
    for host in host::read_remote(places)? {
        for line in relieve_host(places, ssh, &host, (floor_kib, now), run)? {
            note(line);
        }
    }
    Ok(())
}

/// `shrink` for every lane of every repo on the volume, for `builds prune`.
pub fn shrink_all(places: &Places, ssh: &Ssh, run: Run, now: i64) -> Result<()> {
    for repo in places.repo_folder_names()? {
        for lane in crate::repo_lanes::with_files(places, &repo)? {
            let at = RepoLane {
                places,
                ssh,
                repo: &repo,
                lane,
            };
            shrink(at, run, now)?;
        }
    }
    Ok(())
}

/// Adds an app checkout on this Mac for a build of <lane> that would wait
/// while this Mac has the cores <room> asks for and no host can take a
/// checkout (lane_size.rs `grow_here`), deleting what the free-space floor may
/// delete first when the disk is short. <why> is why the build waits and the
/// room it needs. Returns what this Mac lacks when it adds none.
pub fn place_on_this_mac(
    tool: &crate::tool::Tool,
    ssh: &crate::host::Ssh,
    repo: &str,
    lane: Lane,
    floor_kib: u64,
    (reason, room): (&str, Room),
) -> Result<Option<Vec<String>>> {
    let places = &tool.places;
    let at = crate::lane_size::RepoLane {
        places,
        ssh,
        repo,
        lane,
    };
    let local = crate::host::local_host(places)?;
    let here = crate::lane_size::Here {
        probe: &|| crate::host::probe(places, ssh, &local),
        make_room: &|| crate::cleanup::require_room(tool),
        add: &|added_by| {
            crate::worktree::add_builds_local_app_checkout(tool, ssh, repo, lane, added_by)
        },
    };
    let lacks =
        crate::lane_size::grow_here(at, floor_kib, crate::app_timing::now(), reason, room, &here)?;
    if let Some(lacks) = &lacks {
        note(format!(
            "this Mac takes no {} lane checkout of {repo}: {}",
            lane.word(),
            lacks.join("; ")
        ));
    }
    Ok(lacks)
}

#[cfg(test)]
#[path = "lane_size_tests.rs"]
mod tests;
