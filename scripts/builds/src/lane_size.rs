//! Sizing a lane's app checkouts by its queue. A person records a lane's
//! first checkouts with `builds app-checkout`; builds adds more on a host when
//! builds wait for the lane, and removes the ones it added once no build has
//! used them for a while, so their disk comes back.
//!
//! App checkouts are one pool that the lanes share: the checkouts follow the
//! waiting builds. A build that joins a lane's queue and has to wait adds a
//! checkout (`grow`), and each build that keeps waiting tries again whenever
//! the reservation ledger's folder or the cleanup's folder changes: a build's
//! cores freed, a cleanup ended (queue.rs `wait_for_turn_watching`). Only the
//! first look may run the cleanup for this Mac's disk (`Cleaning`). `grow` adds one only while the queue has more waiting
//! builds than the lane has checkouts: on the host with the most room, of
//! those with room for the lane's build step and disk room for the checkout
//! (`DiskRoom`), while the lane has fewer checkouts than its rule allows (`Rule::lane_checkouts`). A host's room is
//! its unreserved cores, then on a tie the free disk it keeps above the
//! target once its checkouts grow. This Mac, the person's own, takes one only
//! when no host can (`grow_here`). Under a rule that runs every app build on
//! this Mac (`Rule::apps_on_this_mac`), no host takes one: this Mac does, and
//! the prune removes the checkouts on the other hosts
//! (`remove_checkouts_on`). No count of a host's checkouts limits it:
//! a checkout no build holds takes only disk, which `DiskRoom` judges. A host's unreserved cores are the ones no
//! cargo run or app build step has reserved (reservations.rs), the same cores
//! that admit the work, never the cores its CPU left idle a moment ago or its
//! load average: a host can look idle while its cores are all reserved, and
//! its checkout would then wait for cores. builds names the new checkout
//! `builds-<lane>-<n>` (`builds_name`) and
//! records it in the lane's set as its own, with when and why (lane.rs `AppCheckout`). Its first
//! build makes it on the host, as for a checkout `builds app-checkout --host`
//! records, and starts its cargo build folders from clones of the lane's
//! warmest checkout on that host (app_clone.rs). When no host can take one,
//! a waiting build adds a checkout on this Mac on the same terms
//! (`grow_here`), after the free-space floor deleted what it may. A build that may run only on this Mac, in a lane with no checkout here, makes one local
//! checkout (worktree.rs `ensure_local_app_checkout`) that stays.
//!
//! A host has disk room for a checkout when its free disk, less what the
//! checkouts there that have not grown yet will still take (`booked_on`) and
//! less the size the new checkout grows to (`grown_kib`), stays at or above
//! the target that builds removes checkouts at (`Rules::floor_target_kib`),
//! so builds never adds a checkout that it would remove at the next reading
//! of the disk, and adds that come one after another count each other's
//! checkouts before those grow.
//!
//! A lane keeps a warm checkout. A build that finds its lane with no
//! checkout adds one under the lane's guard (`grow_empty`) whatever the cores
//! on the hosts or on this Mac, since the build's steps wait in line for cores
//! (reservations.rs) and a lane with no checkout fails every build. Only a
//! lack of disk, or a cap, on every host stops it, and the build's failure
//! says which host lacked what.
//!
//! builds removes a checkout only when its host's free disk is under the
//! same target (`relieve`), for this Mac and for each host: the one no build used for
//! longest first, those no agent owns before those an agent owns, and each
//! lane's last stays. It removes the worktree and build folders on the host
//! first, holding the checkout's lock so no build takes it meanwhile, then its
//! line in the set, with a line in the lane's removal record that says why.
//!
//! Every read and change of the set that decides which checkouts there are
//! happens under the lane's queue guard (queue.rs `Queue::guard`), as does
//! every build's take of a lock (lock.rs), so two builds never add the same
//! checkout and no build takes one that `relieve` is removing. An addition on a
//! host also holds the host's guard (`Places::app_host_guard_file`) while it
//! counts the bookings of the host's checkouts across repos and lanes and
//! writes its own, so builds of two lanes never pass the disk target
//! together. A build takes the
//! lane's guard first and the host's second, and nothing takes them the other
//! way round, except on this Mac: an addition here holds this Mac's host guard
//! from its count until the lane's set records the new checkout, taking the
//! lane's guard inside it to write the set, and no build that holds a lane's
//! guard waits for this Mac's host guard. A build asks the hosts for their load and disk before it takes
//! either guard, since asking takes a second or more, and reads the set again
//! under the lane's guard.

use crate::app_remote::{RemoteApp, entry_of, split};
use crate::fail;
use crate::fail::{Context, Result};
use crate::holder_run::HolderRun;
use crate::host::{self, Host, Probe, Ssh};
use crate::lane::{AddedBy, AppCheckout, Lane, Removed};
use crate::lock::Where;
use crate::output::note;
use crate::places::Places;
use crate::prune::Run;
use crate::queue::{self, Queue};
use crate::reservations::Rule;
use crate::reservations::{self, Capacity};
use crate::text::{human, minutes_since};
use boards::app_build::Platform;
use std::path::PathBuf;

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

/// Whether `grow_here` may run the cleanup when this Mac is short of disk for
/// a checkout. A build that joins the queue may. A build that looks again
/// because room may have appeared (`lock.rs` `look_for_room`) may not, since
/// the cleanup takes minutes and the build must keep watching for its turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleaning {
    May,
    Not,
}

/// A host that may take a checkout: what `fitting_hosts` returns for it.
#[derive(Clone)]
struct Fit {
    host: Host,
    probe: Probe,
    /// The cores of the host that no reservation holds.
    unreserved: u32,
    /// The free disk the host keeps above the target once its booked
    /// checkouts and this one grow (`DiskRoom::left_kib`).
    left_kib: u64,
}

/// How long the removal record keeps a removal.
const REMOVED_KEPT_SECONDS: i64 = 12 * 3600;

/// How long after a build used an app checkout the floor keeps it: a removed
/// checkout starts cold, with no cargo target folder, no Xcode tree and no
/// Gradle output, so its first builds compile everything sccache lacks.
pub const WARM_SECONDS: i64 = 24 * 3600;

/// The unreserved cores a host needs to take a new checkout while builds
/// wait (`Room::Required`), or all of its cores when it has fewer: most
/// steps book at least as many, so a host with fewer would only make the new
/// checkout's builds wait.
const CHECKOUT_CORES: u32 = 2;

/// About how much disk one built checkout of <lane> takes, which `grown_kib`
/// gives while builds has measured no grown checkout of the lane. On the M1
/// on 2026-11-16, a mac lane checkout held 22 GiB (target-macos 9.0,
/// bae-macos 10.1, BaeKit 1.7, target 0.7) and an android lane checkout 10
/// GiB (target-android 8.0, bae-android 0.9, target 0.7). The M1's first ios
/// lane checkout held 26.2 GiB after its first build and test run (target-ios
/// 18, bae-ios/bae/.build 5.2, BaeKit/Frameworks 3.0, and target 4 KiB, since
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

/// Whether <checkout> books its lane's grown size: builds added it, and no
/// build's build steps have finished in it yet (lane.rs `AddedBy::Builds`).
/// A build that failed before then leaves the checkout to grow in a later
/// build, and a checkout a person added books nothing.
fn is_booked(checkout: &AppCheckout) -> bool {
    matches!(checkout.added_by, AddedBy::Builds { booked: true, .. })
}

/// Ends the booking of <repo>'s <lane> checkout <entry> once a build's build
/// steps finished in it, which filled its build folders: the host's free
/// disk counts it from then on, and its size stands for the lane's
/// (`grown_kib`). Rewrites the checkout's line in the lane's set under the
/// lane's queue guard; a checkout that books nothing changes nothing. The
/// caller holds the checkout's lock, which keeps it in the set
/// (`lock_checkout`), so a checkout missing from the set fails.
pub fn end_booking(places: &Places, repo: &str, lane: Lane, entry: &str) -> Result<()> {
    let _guard = Queue::of(places, repo, lane).guard()?;
    let mut set = places.app_checkouts_recorded(repo, lane)?;
    let Some(checkout) = set.iter_mut().find(|checkout| checkout.entry() == entry) else {
        fail!(
            "{entry} left {repo}'s {} app checkouts while a build held its lock",
            lane.word()
        );
    };
    let AddedBy::Builds { booked, .. } = &mut checkout.added_by else {
        return Ok(());
    };
    if !*booked {
        return Ok(());
    }
    *booked = false;
    places.write_app_checkouts(repo, lane, &set)
}

/// What follows a checkout's name in the name of the file that recorded its
/// booking in format 9 of the stored state, beside its lock, before the
/// booking became a word of its line in the lane's set.
const FORMAT_9_BOOKED_SUFFIX: &str = ".booked";

/// Moves each booking that format 9 of the stored state kept in a file beside
/// a checkout's lock (`FORMAT_9_BOOKED_SUFFIX`) into the checkout's line in
/// its lane's set, and deletes the file. Install runs this when it moves the
/// state from format 9, with every use of the state ended
/// (install_gate.rs). A file whose checkout left the set, or whose line no
/// longer says builds added it, books nothing and goes too. Fails when the
/// build volume is not mounted, before install stamps the new format, since
/// the volume's files would then never move.
pub fn move_format_9_bookings(places: &Places) -> Result<()> {
    places.require_volume()?;
    for repo in places.repo_folder_names()? {
        for lane in crate::repo_lanes::with_files(places, &repo)? {
            let dir = places.app_locks_dir(&repo, lane);
            let mut booked = Vec::new();
            for (name, file) in crate::capped_store::entries_in(&dir)? {
                if let Some(entry) = name.strip_suffix(FORMAT_9_BOOKED_SUFFIX) {
                    booked.push((entry.to_string(), file));
                }
            }
            if booked.is_empty() {
                continue;
            }
            let mut set = places.app_checkouts_recorded(&repo, lane)?;
            for checkout in &mut set {
                if booked.iter().any(|(entry, _)| entry == checkout.entry())
                    && let AddedBy::Builds { booked, .. } = &mut checkout.added_by
                {
                    *booked = true;
                }
            }
            places.write_app_checkouts(&repo, lane, &set)?;
            for (_, file) in booked {
                crate::whole_file::remove_if_present(&file)?;
            }
        }
    }
    Ok(())
}

/// The disk a grown checkout of <repo>'s <lane> takes: the most that one of
/// the lane's checkouts on this Mac that book nothing (`is_booked`) took when the last
/// command that wrote in it measured its build folders (sizes.rs), or
/// `checkout_kib` while none has a measure. A checkout on a host builds the
/// same lane's output, so the size stands for every host. A checkout cloned
/// from a warm one shares blocks with it until its builds rewrite them, and
/// the size counts them all.
pub fn grown_kib(places: &Places, repo: &str, lane: Lane) -> Result<u64> {
    let mut most: Option<u64> = None;
    for checkout in places.app_checkouts_recorded(repo, lane)? {
        if split(checkout.entry()).is_some() || is_booked(&checkout) {
            continue;
        }
        let entry = checkout.into_entry();
        let sizes = crate::sizes::read(places, &places.checkout_root(repo, &entry))?;
        let kib: u64 = sizes.values().map(|measured| measured.kib).sum();
        if kib > 0 {
            most = most.max(Some(kib));
        }
    }
    Ok(most.unwrap_or_else(|| checkout_kib(lane)))
}

/// The disk that a host's checkouts that have not grown yet will still take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Booked {
    pub kib: u64,
    /// How many checkouts book it.
    pub checkouts: usize,
}

/// What <host_name>'s app checkouts that have not grown yet book: each
/// checkout there of every repo's lanes that builds added and in which no
/// build's build steps have finished (`is_booked`) books its lane's grown
/// size (`grown_kib`), which such a build fills. The host's free disk already
/// counts what the checkout's builds wrote so far, so the booking is the most
/// the checkout can still take.
pub fn booked_on(places: &Places, host_name: &str) -> Result<Booked> {
    let mut booked = Booked::default();
    for repo in places.repo_folder_names()? {
        for lane in crate::repo_lanes::with_files(places, &repo)? {
            let young = places
                .app_checkouts_recorded(&repo, lane)?
                .iter()
                .filter(|checkout| {
                    crate::app_remote::host_of(checkout.entry()) == host_name && is_booked(checkout)
                })
                .count();
            if young > 0 {
                booked.kib += young as u64 * grown_kib(places, &repo, lane)?;
                booked.checkouts += young;
            }
        }
    }
    Ok(booked)
}

/// A host's free disk against one more checkout of a lane: what an addition
/// checks, and what the checkout's record says of it.
#[derive(Clone, Copy, Debug)]
pub struct DiskRoom {
    pub free_kib: u64,
    /// What the host's checkouts that have not grown yet book (`booked_on`).
    pub booked: Booked,
    /// The size the new checkout grows to (`grown_kib`).
    pub grows_kib: u64,
    /// The free disk under which builds removes checkouts
    /// (`Rules::floor_target_kib`).
    pub target_kib: u64,
}

impl DiskRoom {
    /// <host_name>'s room, with <free_kib> free, for one more checkout of
    /// <repo>'s <lane>, read from its bookings and the lane's grown size now.
    pub fn read(
        places: &Places,
        (repo, lane): (&str, Lane),
        host_name: &str,
        (free_kib, target_kib): (u64, u64),
    ) -> Result<DiskRoom> {
        Ok(DiskRoom {
            free_kib,
            booked: booked_on(places, host_name)?,
            grows_kib: grown_kib(places, repo, lane)?,
            target_kib,
        })
    }

    /// The free disk the host needs for the checkout.
    pub fn needed_kib(&self) -> u64 {
        self.target_kib + self.booked.kib + self.grows_kib
    }

    /// The free disk left above the target once the booked checkouts and the
    /// new one have grown; None when that goes under the target.
    pub fn left_kib(&self) -> Option<u64> {
        self.free_kib.checked_sub(self.needed_kib())
    }

    /// `<free> free`, and what the checkouts that have not grown book of it.
    fn free_said(&self) -> String {
        let Booked { kib, checkouts } = self.booked;
        if checkouts == 0 {
            return format!("{} free", human(self.free_kib));
        }
        format!(
            "{} free, of which {} {} booked for {} that {} not grown yet",
            human(self.free_kib),
            human(kib),
            if checkouts == 1 { "is" } else { "are" },
            crate::text::counted(checkouts, "checkout", "checkouts"),
            if checkouts == 1 { "has" } else { "have" }
        )
    }

    /// Whether <host> has the room for a checkout of <lane>: what the
    /// checkout's record says of the disk when it has, and why it takes no
    /// checkout when it has not.
    fn judge(&self, host: &str, lane: Lane) -> std::result::Result<String, String> {
        match self.left_kib() {
            Some(left) => Ok(format!(
                "{}, which leaves {} above the target of {} once this checkout grows to about {}",
                self.free_said(),
                human(left),
                human(self.target_kib),
                human(self.grows_kib)
            )),
            None => Err(format!(
                "{host} has {}, and a {} lane checkout that grows to about {} would take it under the target of {}",
                self.free_said(),
                lane.word(),
                human(self.grows_kib),
                human(self.target_kib)
            )),
        }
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
    /// The lane has the most checkouts its rule allows; says so.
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
fn demand(queue: &Queue, lane: Lane, cap: usize, usable: &Where) -> Result<Demand> {
    let slots = queue.pool_size_where(usable)?;
    let waiting = queue.pool_tickets(usable)?;
    if waiting <= slots {
        return Ok(Demand::None);
    }
    if queue.lane_size(usable)? >= cap {
        return Ok(Demand::AtCap(format!(
            "{} lane has {cap} app checkouts, those that agents own included, the most a lane has",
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
/// each other lacks (`fitting_hosts`), judged with each host's bookings and
/// the size the lane's checkouts grow to, against <target_kib>.
fn fitting(
    at: RepoLane,
    target_kib: u64,
    probes: &[(Host, std::result::Result<Probe, String>)],
    room: Room,
) -> Result<Fitting> {
    let refusing: Vec<String> = host::refusing_builds_of(at.places, at.lane)?
        .into_iter()
        .map(|refusal| refusal.host)
        .collect();
    let mut booked = Vec::new();
    for (host, probe) in probes {
        if probe.is_ok() {
            booked.push((host.name.clone(), booked_on(at.places, &host.name)?));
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
        probes,
        Judged {
            refusing: &refusing,
            booked: &booked,
            grows_kib: grown_kib(at.places, at.repo, at.lane)?,
            target_kib,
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
/// free disk would go under <target_kib> once its checkouts grow takes none
/// (`DiskRoom`). <now> is the time the
/// checkout's record gives, in seconds since 1970. When builds adds none, it
/// says why.
pub fn grow(at: RepoLane, rule: &Rule, target_kib: u64, now: i64) -> Result<Grew> {
    grow_by(at, rule, target_kib, now, false)
}

/// `grow` for a build that finds its lane with no checkout at all: the lane
/// needs one whatever the queue says, and gets one only while it has none, so
/// two builds that find it empty at once add one between them.
pub fn grow_empty(at: RepoLane, rule: &Rule, target_kib: u64, now: i64) -> Result<Grew> {
    grow_by(at, rule, target_kib, now, true)
}

/// `grow`, or `grow_empty` when <empty> is set: the lane's demand is its lack
/// of a checkout, not the builds that wait.
fn grow_by(at: RepoLane, rule: &Rule, target_kib: u64, now: i64, empty: bool) -> Result<Grew> {
    let RepoLane {
        places,
        ssh,
        repo,
        lane,
    } = at;
    let queue = Queue::of(places, repo, lane);
    let cap = rule.lane_checkouts.of(lane);
    // A look with no demand asks no host: a build looks at every change that
    // may have made room, and asking takes a second or more. The demand is
    // read again under the guard that the addition holds, below.
    let needed = |queue: &Queue| -> Result<Option<String>> {
        let demanded = if empty {
            Demand::Waits(format!(
                "no app checkout of the {} lane is recorded",
                lane.word()
            ))
        } else {
            demand(queue, lane, cap, &rule.checkouts_usable())?
        };
        Ok(match demanded {
            Demand::None => None,
            Demand::AtCap(said) => {
                note(format!("{repo}'s {said}, so builds adds none"));
                None
            }
            Demand::Waits(reason) => Some(reason),
        })
    };
    if !empty {
        let _guard = queue.guard()?;
        if needed(&queue)?.is_none() {
            return Ok(Grew::Unneeded);
        }
    }
    // Under a rule that runs every app build on this Mac, no host takes a
    // checkout: the caller adds one here (`grow_here`).
    let apps_here = rule.apps_on_this_mac;
    let probes = if apps_here {
        Vec::new()
    } else {
        host::probe_all(places, ssh, host::read_remote(places)?)
    };
    let room = if empty {
        Room::Optional
    } else {
        Room::Required
    };
    let lane_guard = queue.guard()?;
    let mut set = places.app_checkouts_recorded(repo, lane)?;
    if empty && !set.is_empty() {
        return Ok(Grew::Unneeded);
    }
    let Some(reason) = needed(&queue)? else {
        return Ok(Grew::Unneeded);
    };
    let (fits, mut lacks) = fitting(at, target_kib, &probes, room)?;
    for fit in fits {
        let host = fit.host.clone();
        match add_on_host(at, &fit, target_kib, (&reason, now), &mut set)? {
            Ok((entry, why)) => {
                announce_added(at, lane_guard, (&entry, &why), &host.name)?;
                return Ok(Grew::Added);
            }
            Err(lack) => lacks.push(lack),
        }
    }
    if !apps_here {
        note(format!(
            "no host can take another {} lane checkout of {repo}: {}",
            lane.word(),
            lacks.join("; ")
        ));
    }
    Ok(Grew::NoHost {
        reason,
        lacks,
        room,
    })
}

/// Adds a checkout of <at>'s lane on <fit>'s host, which `fitting` says can
/// take one, to <set> and records the set, under the host's guard, once the
/// bookings of the host's checkouts, read again under the guard, leave it
/// room above <target_kib>; the caller holds the
/// lane's queue guard. <reason> and the time are what the record says. Returns
/// the new entry and why builds added it, or why the host takes no more.
fn add_on_host(
    at: RepoLane,
    fit: &Fit,
    target_kib: u64,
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
        ..
    } = fit;
    let _host_guard = queue::guard_at(&places.app_host_guard_file(&host.name))?;
    let disk = DiskRoom::read(
        places,
        (repo, lane),
        &host.name,
        (probe.free_kib, target_kib),
    )?;
    let disk_said = match disk.judge(&host.name, lane) {
        Ok(said) => said,
        Err(lack) => return Ok(Err(lack)),
    };
    let taken: Vec<String> = places.app_checkout_entries(repo)?;
    let entry = (1..)
        .map(|n| entry_of(&host.name, &builds_name(lane, n)))
        .find(|entry| !taken.contains(entry))
        .expect("some number names no checkout");
    let why = format!(
        "{reason}, and host {} had {unreserved} of {} cores unreserved and {disk_said}",
        host.name, probe.cores,
    );
    let added_by = AddedBy::Builds {
        at: now,
        why: why.clone(),
        booked: true,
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
/// adds one on the same terms as `grow` (the host answers, it has unreserved
/// cores and disk room above <target_kib>). Fails naming
/// why when the host takes none, and for a host builds does not know.
pub fn ensure_on(at: RepoLane, target_kib: u64, name: &str, now: i64) -> Result<()> {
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
    let (fits, lacks) = fitting(at, target_kib, &probes, Room::Required)?;
    let reason = format!("a build chose host {name}, which has none");
    let Some(fit) = fits.into_iter().next() else {
        fail!(
            "host {name} cannot take a {} lane checkout of {repo}: {}",
            lane.word(),
            lacks.join("; ")
        );
    };
    match add_on_host(at, &fit, target_kib, (&reason, now), &mut set)? {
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
    /// Frees disk on this Mac until it has the KiB it is given, by deleting
    /// what the free-space floor may (floor.rs `keep_floor`): the build
    /// folders of worktrees no agent works in, shared caches' idle contents
    /// and app checkouts no build holds (cleanup.rs `make_room`).
    pub make_room: &'a dyn Fn(u64) -> Result<()>,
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
/// takes one only with disk room for it above <target_kib> (`DiskRoom`);
/// when it lacks that, `Here::make_room` deletes what the floor may delete
/// until it has that, once, and waits for the deletion to end, unless
/// <cleaning> says it may not. It checks the caps and the disk room again
/// under this Mac's host guard, which it holds until the lane's set records
/// the checkout, so additions here at the same time count each other. The checkout is recorded as builds' own, <now> is the time the record gives, in
/// seconds since 1970. Returns why this Mac takes none when it should have
/// taken one, and None when it added one or none was needed.
pub fn grow_here(
    at: RepoLane,
    rule: &Rule,
    target_kib: u64,
    now: i64,
    reason: &str,
    (room, cleaning): (Room, Cleaning),
    here: &Here,
) -> Result<Option<Vec<String>>> {
    let RepoLane {
        places,
        ssh: _,
        repo,
        lane,
    } = at;
    if let Some(lack) = lane_cap_lack(places, rule, (repo, lane))? {
        return Ok(Some(vec![lack]));
    }
    let local = host::Host::local();
    let mut probe = (here.probe)();
    let mut made_room = false;
    let (fits, lacks) = loop {
        let probes = [(local.clone(), probe.clone())];
        let (fits, lacks) = fitting(at, target_kib, &probes, room)?;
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
                let disk = DiskRoom::read(
                    places,
                    (repo, lane),
                    &local.name,
                    (read.free_kib, target_kib),
                )?;
                (!fitting(at, 0, &roomy, room)?.0.is_empty() && disk.left_kib().is_none())
                    .then(|| disk.needed_kib())
            }
            Err(_) => None,
        };
        if let Some(needed_kib) = short_of_disk
            && !made_room
            && cleaning == Cleaning::May
        {
            made_room = true;
            (here.make_room)(needed_kib)?;
            probe = (here.probe)();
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
    let host_guard = queue::guard_at(&places.app_host_guard_file(&local.name))?;
    if let Some(lack) = lane_cap_lack(places, rule, (repo, lane))? {
        return Ok(Some(vec![lack]));
    }
    let disk = DiskRoom::read(
        places,
        (repo, lane),
        &local.name,
        (probe.free_kib, target_kib),
    )?;
    let disk_said = match disk.judge("this Mac", lane) {
        Ok(said) => said,
        Err(lack) => return Ok(Some(vec![lack])),
    };
    let why = format!(
        "{reason}, and this Mac had {unreserved} of {} cores unreserved and {disk_said} while no host could take one",
        probe.cores,
    );
    let entry = (here.add)(AddedBy::Builds {
        at: now,
        why: why.clone(),
        booked: true,
    })?;
    drop(host_guard);
    queue::repoint(places, repo, lane)?;
    note(format!(
        "builds added {entry} to {repo}'s {} app checkouts on this Mac: {why}",
        lane.word()
    ));
    Ok(None)
}

/// Why <repo>'s <lane> may not take another checkout: it has the most its
/// rule allows (`Rule::lane_checkouts`),
/// the checkouts that agents own counted. None when it may.
pub fn lane_cap_lack(
    places: &Places,
    rule: &Rule,
    (repo, lane): (&str, Lane),
) -> Result<Option<String>> {
    let size = Queue::of(places, repo, lane).lane_size(&rule.checkouts_usable())?;
    let cap = rule.lane_checkouts.of(lane);
    if size >= cap {
        return Ok(Some(format!(
            "{repo}'s {} lane has {size} app checkouts, those that agents own included, the most a lane has",
            lane.word()
        )));
    }
    Ok(None)
}

/// What `fitting_hosts` judges the hosts by besides their probes.
struct Judged<'a> {
    /// The hosts that refuse the lane's builds.
    refusing: &'a [String],
    /// What each host that answered has booked (`booked_on`).
    booked: &'a [(String, Booked)],
    /// The size the lane's new checkout grows to (`grown_kib`).
    grows_kib: u64,
    /// The free disk under which builds removes checkouts.
    target_kib: u64,
    /// The cores of each host that no reservation holds
    /// (`reservations::unreserved`).
    unreserved: &'a [(String, u32)],
    room: Room,
}

/// The hosts that may take a checkout of <lane>, the one with the most room
/// first: the most unreserved cores, then the most free disk left above the
/// target: of the hosts in <probes>, those that answer, take
/// jobs, are Macs, are not in `refusing`, have
/// `CHECKOUT_CORES` unreserved when
/// `room` requires it, and have disk room for the checkout (`DiskRoom`).
/// With them, what each other host lacks. The caller checks the disk room
/// again under the host's guard.
fn fitting_hosts(
    lane: Lane,
    probes: &[(Host, std::result::Result<Probe, String>)],
    judged: Judged,
) -> (Vec<Fit>, Vec<String>) {
    let Judged {
        refusing,
        booked,
        grows_kib,
        target_kib,
        unreserved,
        room,
    } = judged;
    let mut fits: Vec<Fit> = Vec::new();
    let mut lacks = Vec::new();
    for (host, probe) in probes {
        // The disk room below judges the free disk, with the host's bookings.
        if let Some(why) = host::passed_over(host, probe, 0) {
            lacks.push(why.to_string());
            continue;
        }
        let Ok(probe) = probe else {
            unreachable!("passed_over passes over a host that does not answer");
        };
        let free = unreserved
            .iter()
            .find(|(name, _)| *name == host.name)
            .map(|(_, free)| *free)
            .expect("`fitting` gives every host that answered its unreserved cores");
        let disk = DiskRoom {
            free_kib: probe.free_kib,
            booked: booked
                .iter()
                .find(|(name, _)| *name == host.name)
                .map(|(_, booked)| *booked)
                .expect("`fitting` gives every host that answered its bookings"),
            grows_kib,
            target_kib,
        };
        let need = Capacity {
            host: host.name.clone(),
            cores: probe.cores,
        }
        .request(CHECKOUT_CORES);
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
                "{} has {free} of {} cores unreserved, under the {need} that a new checkout of the {} lane needs",
                host.name,
                probe.cores,
                lane.word()
            ));
        } else if let Err(lack) = disk.judge(&host.name, lane) {
            lacks.push(lack);
        } else {
            fits.push(Fit {
                host: host.clone(),
                probe: probe.clone(),
                unreserved: free,
                left_kib: disk.left_kib().expect("`judge` passed the disk room"),
            });
        }
    }
    fits.sort_by_key(|fit| std::cmp::Reverse((fit.unreserved, fit.left_kib)));
    (fits, lacks)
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
/// seconds since 1970, as `relieve` judges its order (None for a checkout a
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
    let mut found = Vec::new();
    for repo in places.repo_folder_names()? {
        for lane in crate::repo_lanes::with_files(places, &repo)? {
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
    // Each kind keeps the order of least recently used first.
    found.sort_by(|a, b| {
        a.owned.cmp(&b.owned).then_with(|| {
            a.used
                .cmp(&b.used)
                .then_with(|| (&a.repo, &a.entry).cmp(&(&b.repo, &b.entry)))
        })
    });
    Ok(found)
}

/// Removes <checkout> for the free-space floor, for <why>, at <now>: under
/// its lane's queue guard, so that two removals at once never leave a lane
/// with no checkout, it keeps the lane's last checkout and one a build holds,
/// and otherwise removes the checkout's worktree and build folders on its host
/// (`remove_on_host`), and takes it out of its lane with a line in the lane's
/// removal record. The guard stays held meanwhile, so a build waits for the
/// lane's set. With <run> dry it removes
/// nothing. Returns the line that says what it removed or would remove, or
/// why it kept the checkout.
fn remove_for_floor(
    (places, ssh): (&Places, &Ssh),
    checkout: &Removable,
    (why, now): (&str, i64),
    run: Run,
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
    if let Err(said) = remove_on_host(places, ssh, (repo, *lane, entry), &lock) {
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

/// A volume whose free disk `relieve` raises to a target.
pub struct Disk<'a> {
    /// How the volume is named in the removal's reason ("host m1").
    pub place: &'a str,
    /// The free disk to reach, in KiB.
    pub target_kib: u64,
    /// The volume's free disk now, read again after each removal.
    pub read: &'a dyn Fn() -> std::result::Result<u64, String>,
}

/// Removes the app checkouts that <pick> picks and no build holds or used in
/// the last `WARM_SECONDS`, those no agent owns first and the one no build
/// used for longest first, while <disk>
/// has less free than its target, after the floor deleted everything else it
/// may: the floor's last step, for this Mac and for each host, which only this
/// Mac can take, since the lanes' sets are here. Each lane keeps its last
/// checkout (`remove_for_floor`). With <run> dry, it says which checkout it
/// would remove first. <now> is the time it judges by, in seconds since 1970.
/// Gives <report> each line that says what it removed (Ok) or kept (Err), and
/// returns the first checkout it removed or, on a dry run, would remove.
pub fn relieve(
    at: (&Places, &Ssh),
    pick: &dyn Fn(&str) -> bool,
    disk: &Disk,
    (now, run): (i64, Run),
    report: &mut dyn FnMut(std::result::Result<String, String>),
) -> Result<Option<Removable>> {
    let (places, ssh) = at;
    let mut removed = None;
    let Disk {
        place,
        target_kib,
        read,
    } = *disk;
    let mut free_kib = match read() {
        Ok(free) => free,
        Err(said) => {
            report(Err(format!("kept {place}'s app checkouts: {said}")));
            return Ok(removed);
        }
    };
    if free_kib >= target_kib {
        return Ok(removed);
    }
    for checkout in removable(places, ssh, pick)? {
        if free_kib >= target_kib {
            break;
        }
        if let Some(used) = checkout.used.filter(|used| now - used < WARM_SECONDS) {
            report(Err(format!(
                "kept {}: a build used it {} minutes ago, within the last {} hours",
                checkout.shown(),
                minutes_since(now, used),
                WARM_SECONDS / 3600
            )));
            continue;
        }
        let why = format!(
            "{place} had {} free, under the target of {}, after its own prune, and {}{}",
            human(free_kib),
            human(target_kib),
            checkout.unused(now),
            checkout.owner_note()
        );
        match remove_for_floor((places, ssh), &checkout, (&why, now), run)? {
            Ok(line) => report(Ok(line)),
            Err(kept) => {
                report(Err(kept));
                continue;
            }
        }
        removed.get_or_insert(checkout);
        if run.dry() {
            break;
        }
        match read() {
            Ok(free) => free_kib = free,
            Err(said) => {
                report(Err(format!(
                    "{place} did not answer after the removal: {said}"
                )));
                break;
            }
        }
    }
    Ok(removed)
}

/// Removes the app checkouts on <host>, a host other than this Mac, whatever
/// its disk holds and however recently a build used them, under a rule that
/// runs every app build on this Mac (`Rule::apps_on_this_mac`): no build
/// takes one. Returns the line for each checkout it removed or kept, such as
/// one a build holds, which the next prune removes. With <run> dry it removes
/// nothing. <now> is the time the removal record gives, in seconds since 1970.
pub fn remove_checkouts_on(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    (now, run): (i64, Run),
) -> Result<Vec<String>> {
    let on_host = |entry: &str| split(entry).is_some_and(|(on, _)| on == host.name);
    let mut lines = Vec::new();
    for checkout in removable(places, ssh, &on_host)? {
        let why = format!(
            "every app build runs only on this Mac, so host {} keeps no app checkout, and {}{}",
            host.name,
            checkout.unused(now),
            checkout.owner_note()
        );
        match remove_for_floor((places, ssh), &checkout, (&why, now), run)? {
            Ok(line) | Err(line) => lines.push(line),
        }
    }
    Ok(lines)
}

/// `relieve` to <target_kib> on <host>: the line for each checkout it removed
/// or kept.
pub fn relieve_host(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    (target_kib, now): (u64, i64),
    run: Run,
) -> Result<Vec<String>> {
    let on_host = |entry: &str| split(entry).is_some_and(|(on, _)| on == host.name);
    let place = format!("host {}", host.name);
    let disk = Disk {
        place: &place,
        target_kib,
        read: &|| host::probe(places, ssh, host).map(|probe| probe.free_kib),
    };
    let mut lines = Vec::new();
    relieve((places, ssh), &on_host, &disk, (now, run), &mut |line| {
        lines.push(line.unwrap_or_else(|kept| kept))
    })?;
    Ok(lines)
}

/// For every recorded host, for `builds prune`, after each host's own prune:
/// under a rule that runs every app build on this Mac, removes the host's app
/// checkouts (`remove_checkouts_on`); else `relieve_host` to <target_kib>,
/// the target that additions keep above (`DiskRoom`). Prints what it did.
pub fn relieve_hosts(
    places: &Places,
    ssh: &Ssh,
    target_kib: u64,
    run: Run,
    now: i64,
) -> Result<()> {
    let apps_here = crate::reservations::Rule::live(places)?.apps_on_this_mac;
    for host in host::read_remote(places)? {
        let lines = if apps_here {
            remove_checkouts_on(places, ssh, &host, (now, run))?
        } else {
            relieve_host(places, ssh, &host, (target_kib, now), run)?
        };
        for line in lines {
            note(line);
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
    (repo, lane): (&str, Lane),
    (rule, target_kib): (&Rule, u64),
    (reason, room, cleaning): (&str, Room, Cleaning),
) -> Result<Option<Vec<String>>> {
    let places = &tool.places;
    let at = crate::lane_size::RepoLane {
        places,
        ssh,
        repo,
        lane,
    };
    let local = crate::host::Host::local();
    let here = crate::lane_size::Here {
        probe: &|| crate::host::probe(places, ssh, &local),
        make_room: &|needed_kib| crate::cleanup::make_room(tool, needed_kib),
        add: &|added_by| {
            crate::worktree::add_builds_local_app_checkout(tool, ssh, repo, lane, added_by)
        },
    };
    // Checked before the probe and the room-making, which delete build
    // folders for a checkout this Mac could not add.
    let lacks = match crate::worktree::clone_lack(&places.home, repo) {
        Some(lack) => Some(vec![lack]),
        None => crate::lane_size::grow_here(
            at,
            rule,
            target_kib,
            crate::app_timing::now(),
            reason,
            (room, cleaning),
            &here,
        )?,
    };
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
