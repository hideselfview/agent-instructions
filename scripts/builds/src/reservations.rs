//! Each host's record of what it has and who holds it: its cores, its
//! memory, each of its simulator devices by name, its Gradle daemons and its
//! windows. Every `builds cargo` run and every step of an app build asks the
//! record once for everything it needs (`Ask`): its cores (`Booking`), which
//! for a step are what the measured runs of its work kept busy (bookings.rs
//! `busy`) and otherwise the number its `.app-build` lists for its kind of
//! job or that its caller passes, the memory its kind of job books
//! (bookings.rs), and the things it uses (`Things`): a simulator device, the
//! Gradle daemons, the windows. It gets all of them at once on one host, or
//! it waits holding none of them. Its tools run with the cores it gets:
//! cargo's `-j`, the test threads, and `BUILDS_CORES` for the commands of a
//! step, which pass it to xcodebuild's `-jobs` and Gradle's `--max-workers`.
//! No load average decides anything.
//!
//! A host admits a job when it has the cores the job asks for unreserved
//! (the job reserves them, or more for a step that its recorded runs show
//! can use the cores no one else will need, `start_cores`), when the memory booked there with
//! the job's still fits in the memory the host can book, and when each thing
//! the job uses is free. The memory the host can book is its memory less the
//! reserve that macOS and the person's own apps use, which builds reads live
//! on the host each time the job looks for room (host_room.rs). Each job
//! books its kind's memory, each simulator device a job leases books a
//! running device's size, each other device books what the rule's
//! `IdleDevice` says (`HostNow::idle_memory`), and the Gradle daemons book a
//! daemon's size each, as many as run or as jobs use them, whichever is more
//! (`booked`). A host whose memory pressure is not normal takes no job
//! (`HostNow::pressure_normal`). A host where no job holds cores takes a job
//! whatever its memory, while its pressure is normal: a job that waited
//! there would wait while the host runs nothing. Each job's commands carry its
//! reservation's id, by which the host finds its processes (job_signal.rs).
//!
//! The line's rule is one function, `decide`: it weighs what a job asks for
//! (`Request`) against the ledger and what each of its hosts has now
//! (`HostNow`), under a `Rule`, and takes the job's things through a `Taker`.
//! `reserve` runs it on the live records under `Rule::live` with the lock
//! files of the build volume, and a replay runs it on simulated hosts
//! (replay/sim.rs).
//!
//! A thing is a lock file on the build volume (host_lock.rs): a device's
//! lease (simulator_lock.rs), the Gradle lock that steps hold shared and the
//! stop of unused daemons exclusive, and the window lock (window_lock.rs). The
//! job takes each one under the ledger's lock and passes the device's and the
//! windows' lock to its commands, so a lease lasts as long as the processes
//! that hold it. A reservation names the things it holds, so the record says
//! who holds each, and a job lets its things go before it removes its
//! record, so the change to the ledger that wakes a waiting job comes once
//! they are free. A job takes the first free device of its host, the booted
//! ones that builds last saw (simulator_log.rs) before the others, and a new
//! device's name when every device builds knows is leased: the memory that
//! devices book is what limits how many run at once.
//!
//! This Mac places every job, so the ledger is a folder here, `reservations`
//! beside the file `hosts`: one file per reservation, `reserved.<pid>.<n>`,
//! named by the process that holds it, and one file per job that waits,
//! `waiting.<time>.<pid>.<n>`. A reservation counts while its process runs,
//! and a read of the folder deletes the file of one that ended
//! (`live_runs`). A placement takes the folder's lock before it reads the
//! ledger and keeps it until it has written its reservation, so the sum of
//! the reservations on a host never passes its cores however many jobs ask at
//! once.
//!
//! The ledger is part of the state that `builds install` moves when it
//! changes the format of the state (`install_gate::FORMAT`). Each process that
//! reads or writes the ledger holds a state use or an app build's use of the
//! install gate (install_gate.rs) for its life, or runs under one, so such an
//! install waits for every job that waits for or holds a record, and a job
//! that begins meanwhile waits at the gate.
//!
//! Waiting jobs go by priority (`Priority`: the person's builds, then those of
//! items placed first, then the rest), and within a priority in the order they
//! began to wait, for each host (`HostNow::kept_by`). Under `Rule::BASE`, a
//! job ahead keeps a later job off a host only while it has room there itself
//! and waits there for no thing another reservation holds that the later job
//! does not use: jobs that fit start in line order, a job ahead that lacks
//! room on a host keeps no later job that fits there waiting, and the jobs
//! that want a held thing, such as the windows, take it in line order. A rule that
//! only a replay tries (`Rule::line_keeps_hosts`) keeps a later job off every
//! host that a job ahead of it waits for, unless that job waits there only
//! for a thing the later job does not use and keeps its cores and memory
//! there with the later job running. A running job keeps what it got, unless
//! a person's job (`Ask::person`) needs its cores.
//!
//! A person's job starts at once, with the cores its booking says, even when
//! no host has them free, whatever the memory, and while builds is paused. It
//! takes the free cores
//! of the host that needs the fewest other jobs stopped, and for the rest it
//! marks as suspended the fewest running jobs of other priorities whose cores
//! cover them, the lowest priority and newest first (`Suspension`). Each marked
//! job's own process says in its record that it starts no command from then on
//! (`Suspended::wait_until_running`), and the person's job then stops the
//! processes of each marked job once, on the job's host, the tree's root first
//! (job_signal.rs), and starts once every one has stopped. A person's job
//! waits for a thing another job holds, as any job does.
//! A suspended job's cores stay counted as its own, and the person's job
//! counts only the cores it took from the free ones (`Ledger::reserved_on`), so
//! the reservations of a host never pass its cores. The job resumes when the
//! reservation that suspended it ends or its process exits, since a mark counts
//! only while that reservation is in the ledger (`read_locked`); the time a
//! job spent suspended does not count against its step's limit
//! (`Suspended::quiet_since`).
//! A waiting job sleeps in a kqueue that watches the folder and the processes
//! that hold reservations (lock_wake.rs `Change`), and reads the ledger again
//! when an entry is added or removed or a holder exits. A thing whose lock a
//! process holds that no reservation names, such as a test run whose builds
//! process was killed, frees with no change to the ledger, so the job also
//! waits for the lock itself (`Change::watch_lock`). A job waits for memory
//! only on a host where another job holds cores, whose end changes the
//! ledger.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_lock::Access;
use crate::host_room::Measured;
use crate::job_signal::{Action, Stopper};
use crate::output::note;
use crate::places::Places;

/// The numbers of cores a job may book: the person wants every job to book
/// few, so that jobs progress across tasks.
pub const BOOKABLE: [u32; 3] = [1, 2, 4];

/// The cores a job books, and where the number came from, for the lines
/// that name each booking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Booking {
    pub cores: u32,
    /// What gave the number: the `.app-build` line (`cores step macos-tests
    /// 4`), the flag (`--cores 2`), or the measured runs of the step's work.
    pub from: String,
}

impl Booking {
    /// The number of cores a line or a flag gave, when it is one a job may
    /// book.
    fn checked(cores: u32, from: String) -> Result<Booking> {
        if !BOOKABLE.contains(&cores) {
            fail!("{from} books {cores} cores; a job books 1, 2 or 4");
        }
        Ok(Booking { cores, from })
    }

    /// The booking of a job whose work's measured runs kept <busy> cores
    /// busy (bookings.rs `Busy`): their high percentile, at least 1.
    pub fn measured(busy: &crate::bookings::Busy) -> Booking {
        Booking {
            cores: busy.high.max(1),
            from: format!(
                "{} of {}",
                crate::text::plural(busy.runs, "measured run"),
                busy.work
            ),
        }
    }

    /// The booking of the `.app-build` line `cores <kind> <name> <cores>`.
    pub fn listed(kind: &str, name: &str, cores: u32) -> Result<Booking> {
        Booking::checked(cores, format!("`cores {kind} {name} {cores}`"))
    }

    /// The booking of a run that uses its host's things and books no cores,
    /// for the lines that name it: <from> says what it is.
    pub fn none(from: &str) -> Booking {
        Booking {
            cores: 0,
            from: from.to_string(),
        }
    }

    /// The booking of `--cores <cores>`: 1, 2 or 4.
    pub fn flagged(cores: u32) -> Result<Booking> {
        Booking::checked(cores, format!("`--cores {cores}`"))
    }

    /// The booking of `--person --cores <cores>`: any number of cores at
    /// least one, of which a host gives at most its own.
    pub fn flagged_for_person(cores: std::num::NonZeroU32) -> Booking {
        Booking {
            cores: cores.get(),
            from: format!("`--person --cores {cores}`"),
        }
    }

    /// The booking of the `--cores` of a command's <args>, when it has one:
    /// 1, 2 or 4, or any number when <person> says the command has `--person`.
    pub fn of_flag(args: &crate::args::Args, person: bool) -> Result<Option<Booking>> {
        args.value("cores")?
            .map(|text| match (text.parse::<u32>(), person) {
                (Ok(cores), true) => match std::num::NonZeroU32::new(cores) {
                    Some(cores) => Ok(Booking::flagged_for_person(cores)),
                    None => fail!("`--cores 0` books no cores"),
                },
                (Ok(cores), false) => Booking::flagged(cores),
                (Err(_), true) => fail!("--cores is {text:?}, not a number of cores"),
                (Err(_), false) => {
                    fail!("--cores is {text:?}, not a number of cores (1, 2 or 4)")
                }
            })
            .transpose()
    }
}

/// How many nice values the processes of every job builds runs for an agent
/// run below the process that started them, so that the control processes
/// (the agents' sessions, `builds health`, the dashboard daemon and ssh) keep
/// their share of the CPU on an oversubscribed host, whatever nice value they
/// run at themselves. Not macOS's background class, which confines a process
/// to the efficiency cores.
pub const NICE: libc::c_int = 5;

/// Lowers this process by `NICE`, once, which every process it starts
/// inherits. Says so when the system refuses, since the job then outranks the
/// control processes.
fn lower_priority() {
    static LOWERED: std::sync::Once = std::sync::Once::new();
    LOWERED.call_once(|| {
        // SAFETY: getpriority and setpriority read and set this process's nice
        // value.
        let refused = unsafe {
            let now = libc::getpriority(libc::PRIO_PROCESS, 0);
            libc::setpriority(libc::PRIO_PROCESS, 0, now + NICE) != 0
        };
        if refused {
            note(format!(
                "builds could not lower its priority by {NICE}: {}",
                std::io::Error::last_os_error()
            ));
        }
    });
}

/// The variable that tells the commands of a step, and the `builds cargo` runs
/// among them, how many cores the step reserved. A command that starts a
/// build tool passes it on: xcodebuild's `-jobs`, Gradle's `--max-workers`,
/// the number of test threads.
pub const VARIABLE: &str = "BUILDS_CORES";

/// How often a waiting job says that it still waits. A step's time limit
/// counts from its last output, so a job in line is not a stuck one.
const SAY_EVERY_SECONDS: i64 = 60;

/// What a job is, which sets how many cores it asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Cargo,
    /// Any other command an agent runs through `builds run` (adhoc_run.rs):
    /// it books the cores and memory its caller or its measured runs give.
    Run,
    Xcodebuild,
    Gradle,
    Simulator,
    /// A running job that takes back the cores it gave back while it waited
    /// for another builds job (`Lent::take_back`): it needs all of them, since
    /// its tools got their count when it started.
    Resumes,
}

impl Job {
    /// The cores a job of this kind that books <booked> cores asks for: its
    /// booking, or for a job of the person's (<person>) in the simulator
    /// one, since the device and the app under test run outside the step's
    /// processes, so no other job can suspend them for the cores.
    pub fn asked_cores(self, person: bool, booked: u32) -> u32 {
        if self == Job::Simulator && person {
            1
        } else {
            booked
        }
    }

    /// Whether the tools of a job of this kind take a core count: cargo's
    /// `-j`, xcodebuild's `-jobs` and Gradle's `--max-workers`, so that the
    /// job runs on fewer cores more slowly. A step in the simulator runs as
    /// its app under test and its device run, whatever its cores, and a job
    /// that takes its cores back has tools that got their count already. A
    /// `builds run` command is any program, which may ignore `BUILDS_CORES`
    /// and keep every thread busy, so the job needs all the cores it books.
    pub fn takes_core_count(self) -> bool {
        !matches!(self, Job::Simulator | Job::Resumes | Job::Run)
    }

    /// The job of the largest step of an app build in <lane>: Gradle for the
    /// android lane, xcodebuild for any other.
    pub fn of_lane(lane: crate::lane::Lane) -> Job {
        if lane == crate::lane::Lane::ANDROID {
            Job::Gradle
        } else {
            Job::Xcodebuild
        }
    }

    fn word(self) -> &'static str {
        match self {
            Job::Cargo => "cargo",
            Job::Run => "run",
            Job::Xcodebuild => "xcodebuild",
            Job::Gradle => "gradle",
            Job::Simulator => "simulator",
            Job::Resumes => "resumes",
        }
    }

    fn parse(word: &str) -> Option<Job> {
        [
            Job::Cargo,
            Job::Run,
            Job::Xcodebuild,
            Job::Gradle,
            Job::Simulator,
            Job::Resumes,
        ]
        .into_iter()
        .find(|job| job.word() == word)
    }
}

/// Which jobs take cores that free up first, the way Kubernetes priority
/// classes order pending pods, and which running jobs a person's job
/// suspends first: the priority decides which waiting job takes the cores that
/// free up, and a person's job never suspends a job of the person's priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// The person's own builds: those with no owner, run from a main checkout,
    /// and those that carry `--person`.
    Person,
    /// The builds of items placed first in the queue (`--priority first`).
    First,
    /// Every other job.
    Normal,
}

impl Priority {
    fn word(self) -> &'static str {
        match self {
            Priority::Person => "person",
            Priority::First => "first",
            Priority::Normal => "normal",
        }
    }

    fn parse(word: &str) -> Option<Priority> {
        [Priority::Person, Priority::First, Priority::Normal]
            .into_iter()
            .find(|priority| priority.word() == word)
    }
}

/// The priority of a job that runs in <checkout>: the person's for a main
/// checkout, the first for a worktree an item placed first runs in, and the
/// normal one for any other. Fails when the work lists cannot be read, since
/// a job would otherwise wait at the wrong place in line without a word.
pub fn priority_of(
    places: &Places,
    checkout: Option<&crate::checkout::Checkout>,
) -> Result<Priority> {
    let Some(checkout) = checkout else {
        return Ok(Priority::Normal);
    };
    if checkout.is_main() {
        return Ok(Priority::Person);
    }
    priority_in(places, &checkout.top.display().to_string())
}

/// The priority of a job of the side worktree <worktree>: the first when an
/// item placed first runs there, else the normal one. Fails when a project's
/// lists cannot be read.
pub fn priority_in(places: &Places, worktree: &str) -> Result<Priority> {
    let loaded = match crate::lists::store::load_all(places) {
        Ok(loaded) => loaded,
        Err(why) => fail!("reading the work lists to place a job in line: {why}"),
    };
    for project in loaded {
        let lists = match project.lists {
            Ok(lists) => lists,
            Err(why) => fail!(
                "reading project {}'s work lists to place a job in line: {why}",
                project.project
            ),
        };
        let first = crate::lists::running::running_in(&lists, worktree)
            .iter()
            .any(|item| {
                item.priority
                    .as_ref()
                    .is_some_and(|priority| priority.level == crate::lists::item::Level::First)
            });
        if first {
            return Ok(Priority::First);
        }
    }
    Ok(Priority::Normal)
}

/// Where a job stands in line, and whether it is a person's (`--person`),
/// which takes the cores of other jobs it needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Standing {
    pub priority: Priority,
    pub person: bool,
}

impl Standing {
    /// A job that waits its turn at <priority>.
    pub fn waits(priority: Priority) -> Standing {
        Standing {
            priority,
            person: false,
        }
    }

    /// The standing of a job that runs the person's way when <person> says
    /// so, else waits its turn at <priority>.
    pub fn of(priority: Priority, person: bool) -> Standing {
        if person {
            Standing {
                priority: Priority::Person,
                person,
            }
        } else {
            Standing::waits(priority)
        }
    }
}

/// A run that the person made with `--person`: each job of it runs the
/// person's way (`Standing`), with <cores> cores when the run has `--cores N`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Person {
    pub cores: Option<std::num::NonZeroU32>,
}

impl Person {
    /// The person's run that <args> ask for, when they have `--person`.
    /// `--cores` without it fails: a job books more than 4 cores only for
    /// the person.
    pub fn of_args(args: &crate::args::Args) -> Result<Option<Person>> {
        if !args.switch("person") {
            if args.value("cores")?.is_some() {
                fail!("--cores is for a person's run: add --person");
            }
            return Ok(None);
        }
        let cores = Booking::of_flag(args, true)?.map(|booking| {
            std::num::NonZeroU32::new(booking.cores).expect("a person's --cores books a core")
        });
        Ok(Some(Person { cores }))
    }
}

/// A host and the cores it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capacity {
    pub host: String,
    pub cores: u32,
}

impl Capacity {
    /// The most cores a job that asks for <cores> reserves on this host: what
    /// it asks for, at most the host's cores, and at least one unless it asks
    /// for none.
    pub fn request(&self, cores: u32) -> u32 {
        if cores == 0 {
            return 0;
        }
        cores.min(self.cores).max(1)
    }
}

/// What a job asks a host for: the cores it asks for, the memory its own
/// processes book, and the things it uses. A job that books nothing of its
/// own asks for none (`Default`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Need {
    pub cores: u32,
    /// Whether its tools take a core count (`Job::takes_core_count`), so
    /// that a rule may start it on fewer cores than it asks for
    /// (`Rule::starts_short_from`).
    pub takes_core_count: bool,
    pub memory: u64,
    pub things: Things,
    /// Whether the job takes back cores it lent (`Job::Resumes`), which
    /// starts whatever the host's memory pressure: its processes run already.
    pub takes_back: bool,
}

impl Need {
    /// What a job of <job> that books <booked> cores and <memory> and uses
    /// <things> asks a host for, as a waiting job (`Job::asked_cores`).
    pub fn of(job: Job, booked: u32, memory: u64, things: Things) -> Need {
        Need::of_cores(job, job.asked_cores(false, booked), memory, things)
    }

    /// What a job of <job> that asks for <cores> asks a host for.
    fn of_cores(job: Job, cores: u32, memory: u64, things: Things) -> Need {
        Need {
            cores,
            takes_core_count: job.takes_core_count(),
            memory,
            things,
            takes_back: job == Job::Resumes,
        }
    }
}

/// How the line admits jobs and what they book: builds' own rule
/// (`Rule::live`), or another that a replay tries against the recorded jobs
/// (replay/mod.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    /// Whether a job keeps off a host that a job ahead of it in line waits
    /// for (`HostNow::kept_by`); without it, a job keeps off only a host
    /// where a job ahead of it has room.
    pub line_keeps_hosts: bool,
    /// The fewest cores a job whose tools take a core count starts with on a
    /// host that has fewer free than it asks for; None when every job waits
    /// for all the cores it asks for.
    pub starts_short_from: Option<u32>,
    /// Of the latest measured runs of a job's work, the share in percent
    /// that kept at most its booking's cores busy (bookings.rs `Busy`).
    pub booking_percentile: usize,
    /// Which of the hosts with room for a job it goes to (`place`).
    pub placement: Placement,
    /// Whether a running job's reservation follows the cores its processes
    /// keep busy, interval by interval, instead of keeping its booking: a
    /// replay alone runs it (replay/sim.rs).
    pub tracks_cpu: bool,
    /// Whether every app build runs on this Mac alone: no app checkout is
    /// added on a host, a host's checkouts take no build, and the prune
    /// removes them (lock.rs `Where::Here`, lane_size.rs, prune.rs); a replay
    /// runs the recorded builds here (replay/record.rs `jobs`).
    pub apps_on_this_mac: bool,
    /// Whether a cargo run goes to a host other than this Mac whenever one
    /// has room for it, whichever host is warm, and to this Mac only when no
    /// other has (`place`); a person's run goes where `bump` starts it.
    pub cargo_off_this_mac: bool,
    /// How many of this Mac's simulator devices (`builds-1` on) builds keeps
    /// booted: the builds daemon boots each it finds shut down
    /// (simulator_lock.rs `boot_shut_down`). With 0, a device boots when a run
    /// leases it.
    pub devices_booted: usize,
    /// Whether a job that waits only for memory that idle devices book has
    /// an idle device of this Mac shut down (`HostNow::devices_to_shut_down`).
    pub shuts_idle_devices: bool,
    /// What a booted device no job runs in books (`IdleDevice`).
    pub idle_device: IdleDevice,
    /// The most app checkouts each lane has on this Mac (`LaneCaps`).
    pub lane_checkouts: LaneCaps,
    /// The share in percent of what a job's processes use, what a running or
    /// idle device uses and what the Gradle daemons use that each books
    /// (`memory_booking`).
    pub memory_percent: u64,
    /// The most memory one job books, after `memory_percent`
    /// (`job_booking`); None books what the job's processes use.
    pub job_memory_cap: Option<u64>,
}

/// The most app checkouts a lane has, those that agents own included
/// (lane_size.rs): the same for every lane of a platform. A checkout holds
/// a built tree of 5 to 42 GiB, so the counts decide how much of this Mac's
/// build volume the lanes' checkouts take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneCaps {
    pub mac: usize,
    pub ios: usize,
    pub android: usize,
    /// A lane of the web platform.
    pub web: usize,
}

impl LaneCaps {
    /// The most checkouts <lane> has.
    pub fn of(&self, lane: crate::lane::Lane) -> usize {
        use boards::app_build::Platform;
        match lane.platform() {
            Platform::Mac => self.mac,
            Platform::Ios => self.ios,
            Platform::Android => self.android,
            Platform::Web => self.web,
        }
    }

    fn set(&mut self, platform: &str, count: usize) -> bool {
        use boards::app_build::Platform;
        match Platform::parse(platform) {
            Some(Platform::Mac) => self.mac = count,
            Some(Platform::Ios) => self.ios = count,
            Some(Platform::Android) => self.android = count,
            Some(Platform::Web) => self.web = count,
            None => return false,
        }
        true
    }
}

/// What a booted simulator device that no job runs in books on its host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleDevice {
    /// The memory its processes use now, which a job reads each time it
    /// looks for room (`HostNow::idle_memory`).
    Measured,
    /// This many bytes, whatever its processes use. The person set 0.5 GB on
    /// 2026-12-08: exact accounting is not the point, and memory must never
    /// get badly overcommitted, which a host's memory pressure guards
    /// (`HostNow::pressure_normal`).
    Fixed(u64),
}

/// Which of the hosts with room for a job, past its preferred one, it goes
/// to first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// The host with the most unreserved cores.
    MostFreeCores,
    /// The host with the largest share of its cores unreserved.
    MostFreeShare,
    /// The host where, after the job books, the largest share of the host's
    /// bookable memory is left (`HostNow::memory_left`); for the first step
    /// of an app build, after the largest booking of any step of the build.
    MostMemoryLeft,
    /// `MostMemoryLeft` for the first step of an app build, and
    /// `MostFreeCores` for any other job.
    BuildsMostMemoryLeft,
}

impl Placement {
    /// Whether the rule places the first step of an app build, which picks
    /// the host of all its steps, by the memory left.
    pub fn places_builds_by_memory(self) -> bool {
        matches!(
            self,
            Placement::MostMemoryLeft | Placement::BuildsMostMemoryLeft
        )
    }
}

impl Rule {
    /// The app checkouts a build may take under this rule: only those on this
    /// Mac when every app build runs here, else any.
    pub fn checkouts_usable(&self) -> crate::lock::Where {
        if self.apps_on_this_mac {
            crate::lock::Where::Here
        } else {
            crate::lock::Where::Anywhere
        }
    }

    /// The rule that every word of a rule's name changes: each job books the
    /// 80th percentile of its measured runs, a job whose tools take a core
    /// count starts on 2 free cores, a job keeps off only a host where a job
    /// ahead of it has room, app builds run on any host, a cargo run goes
    /// where it is warm, builds boots a device when a run leases it, shuts an
    /// idle device down for a waiting job's memory, and books an idle device
    /// what its processes use: the rule builds ran under before 2026-12-08.
    pub const BASE: Rule = Rule {
        line_keeps_hosts: false,
        starts_short_from: Some(2),
        booking_percentile: 80,
        placement: Placement::MostFreeCores,
        tracks_cpu: false,
        apps_on_this_mac: false,
        cargo_off_this_mac: false,
        devices_booted: 0,
        shuts_idle_devices: true,
        idle_device: IdleDevice::Measured,
        memory_percent: 100,
        job_memory_cap: None,
        // On 2026-11-16, the busiest day recorded (85 android and 101 mac
        // runs), 4 builds at once, waiting or building, covered 97% of the
        // minutes the mac lane had any and 90% of the android lane's.
        lane_checkouts: LaneCaps {
            mac: 4,
            ios: 4,
            android: 4,
            web: 4,
        },
    };

    /// The name of the rule live builds runs under when the file
    /// `Places::live_rule_file` does not exist: every app build on this Mac,
    /// a cargo run on m1 whenever it has room, 2 devices booted and never
    /// shut down, an idle device booking 2 GiB, 2 app checkouts for each
    /// lane, every other memory booking halved, and no job booking more than
    /// 4 GiB.
    pub const DEFAULT_NAME: &'static str = "apps-local+cargo-m1+devices-2+never-shut+idle-2048m+checkouts-mac-2+checkouts-ios-2+checkouts-android-2+mem-50+job-max-4g";

    /// The rule that <name> names: `BASE` with each word of the name, joined
    /// with `+`, applied in order (`change`).
    pub fn named(name: &str) -> Result<Rule> {
        Rule::BASE.changed_by(name)
    }

    /// The rule live builds runs under: the rule the first line of
    /// `Places::live_rule_file` names, else `DEFAULT_NAME`'s. A file that
    /// names no rule fails, naming the file.
    pub fn live(places: &Places) -> Result<Rule> {
        let file = places.live_rule_file();
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if crate::fail::gone(&error) => Rule::DEFAULT_NAME.to_string(),
            Err(error) => fail!("reading {}: {error}", file.display()),
        };
        let name = text.lines().next().unwrap_or("").trim();
        Rule::named(name).map_err(|error| {
            crate::fail::Fail::Message(format!("{}: {}", file.display(), error.text()))
        })
    }

    /// This rule with the words of <changes>, joined with `+`, applied in
    /// order:
    ///   `p50` to `p90`: each job books that percentile of its kind's
    ///   measured runs; `line` and `no-line`: a job keeps off a host that a
    ///   job ahead of it waits for, or does not; `short` and `whole`: a job
    ///   whose tools take a core count starts on 2 or more of the free
    ///   cores, or waits for all it books; `share`, `memfit` and
    ///   `memfit-builds`: where a job goes (`Placement`); `tracks-cpu`: a
    ///   running job's reservation follows the cores it keeps busy;
    ///   `apps-local` and `apps-anywhere`, `cargo-m1` and `cargo-anywhere`:
    ///   where app builds run and where a cargo run prefers (`Rule`);
    ///   `devices-N`: builds keeps N devices booted; `never-shut` and
    ///   `shut-for-memory`: an idle device never shuts down, or shuts down
    ///   for a waiting job's memory; `idle-<N>m` and `idle-measured`: a
    ///   booted idle device books N MiB, or what its processes use;
    ///   `mem-<N>`: every memory booking is N percent of what it would be;
    ///   `checkouts-<platform>-N`: a lane of the platform (mac, ios, android
    ///   or web) has at most N app checkouts; `before-2026-12-08`: the settings
    ///   that the rule of 2026-12-08 changed, as `BASE` has them. `memfit` and `memfit-builds` place app builds on a host, so
    ///   they do not join with `apps-local`.
    pub fn changed_by(mut self, changes: &str) -> Result<Rule> {
        for word in changes.split('+') {
            self.change(word)?;
        }
        if self.apps_on_this_mac && self.placement.places_builds_by_memory() {
            fail!(
                "a rule with apps-local runs every app build on this Mac, and memfit places app builds on a host: they do not join"
            );
        }
        Ok(self)
    }

    fn change(&mut self, word: &str) -> Result<()> {
        match word {
            "line" => self.line_keeps_hosts = true,
            "no-line" => self.line_keeps_hosts = false,
            "short" => self.starts_short_from = Some(2),
            "whole" => self.starts_short_from = None,
            "share" => self.placement = Placement::MostFreeShare,
            "memfit-builds" => self.placement = Placement::BuildsMostMemoryLeft,
            "memfit" => self.placement = Placement::MostMemoryLeft,
            "tracks-cpu" => self.tracks_cpu = true,
            "apps-local" => self.apps_on_this_mac = true,
            "apps-anywhere" => self.apps_on_this_mac = false,
            "cargo-m1" => self.cargo_off_this_mac = true,
            "cargo-anywhere" => self.cargo_off_this_mac = false,
            "never-shut" => self.shuts_idle_devices = false,
            "shut-for-memory" => self.shuts_idle_devices = true,
            "idle-measured" => self.idle_device = IdleDevice::Measured,
            "job-max-none" => self.job_memory_cap = None,
            "before-2026-12-08" => {
                self.apps_on_this_mac = Rule::BASE.apps_on_this_mac;
                self.cargo_off_this_mac = Rule::BASE.cargo_off_this_mac;
                self.devices_booted = Rule::BASE.devices_booted;
                self.shuts_idle_devices = Rule::BASE.shuts_idle_devices;
                self.idle_device = Rule::BASE.idle_device;
                self.memory_percent = Rule::BASE.memory_percent;
                self.job_memory_cap = Rule::BASE.job_memory_cap;
                self.lane_checkouts = Rule::BASE.lane_checkouts;
            }
            _ => {
                let number = |digits: &str| digits.parse::<usize>().ok();
                if let Some(percentile) = word
                    .strip_prefix('p')
                    .and_then(number)
                    .filter(|percentile| (50..=90).contains(percentile))
                {
                    self.booking_percentile = percentile;
                } else if let Some(percent) = word
                    .strip_prefix("mem-")
                    .and_then(number)
                    .filter(|percent| (1..=100).contains(percent))
                {
                    self.memory_percent = percent as u64;
                } else if let Some(gib) = word
                    .strip_prefix("job-max-")
                    .and_then(|rest| rest.strip_suffix('g'))
                    .and_then(number)
                    .filter(|gib| *gib > 0)
                {
                    self.job_memory_cap = Some(gib as u64 * (1 << 30));
                } else if let Some(count) = word.strip_prefix("devices-").and_then(number) {
                    self.devices_booted = count;
                } else if let Some(mib) = word
                    .strip_prefix("idle-")
                    .and_then(|rest| rest.strip_suffix('m'))
                    .and_then(number)
                {
                    self.idle_device = IdleDevice::Fixed(mib as u64 * (1 << 20));
                } else if word
                    .strip_prefix("checkouts-")
                    .and_then(|rest| rest.rsplit_once('-'))
                    .and_then(|(platform, count)| Some((platform, number(count)?)))
                    .is_some_and(|(platform, count)| {
                        count >= 1 && self.lane_checkouts.set(platform, count)
                    })
                {
                } else {
                    fail!(
                        "a rule's name is words joined with +: p50 to p90, line, no-line, short, whole, share, memfit, memfit-builds, tracks-cpu, apps-local, apps-anywhere, cargo-m1, cargo-anywhere, devices-<N>, never-shut, shut-for-memory, idle-<N>m, idle-measured, mem-<1 to 100>, checkouts-<mac|ios|android|web>-<N>, before-2026-12-08; not {word:?}"
                    )
                }
            }
        }
        Ok(())
    }

    /// The memory that a job, a device or the Gradle daemons book when their
    /// processes use <used>: the share the rule books (`memory_percent`).
    /// Every booking of measured memory passes through here, so a replay of
    /// the rule books what the live rule does; an idle device's fixed share
    /// (`IdleDevice::Fixed`) is a size the person set and books as it is.
    pub(crate) fn memory_booking(&self, used: u64) -> u64 {
        (u128::from(used) * u128::from(self.memory_percent) / 100) as u64
    }

    /// The memory one job books when its processes use <used>: its
    /// `memory_booking`, at most `job_memory_cap`. The devices and the
    /// Gradle daemons, which a host books once for every job, have no cap.
    pub(crate) fn job_booking(&self, used: u64) -> u64 {
        let booked = self.memory_booking(used);
        self.job_memory_cap.map_or(booked, |cap| booked.min(cap))
    }

    /// The fewest cores a job that asks for <need> and <asked> cores of a
    /// host starts with there.
    fn least_cores(&self, need: Need, asked: u32) -> u32 {
        match self.starts_short_from {
            Some(least) if need.takes_core_count => asked.min(least),
            _ => asked,
        }
    }
}

/// The things of a host a job uses besides its cores and memory, which its
/// reservation holds by name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Things {
    /// Whether it runs in one of the host's simulator devices.
    pub simulator: bool,
    /// Whether it uses the host's Gradle daemons.
    pub gradle: bool,
    /// How it uses the host's windows, when it opens any.
    pub window: Option<WindowUse>,
}

/// How a job uses its host's windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowUse {
    /// The access it takes the window lock with (window_lock.rs).
    pub access: Access,
    /// Whether it draws window scenes, which a host other than this Mac needs
    /// a display for (host_display.rs `Windows`); None when builds cannot
    /// tell.
    pub draws: Option<bool>,
}

/// Answers whether the host of a name is the only one that can show the
/// windows of a job now, one that draws window scenes when the flag says so.
pub type ShowsWindowsAlone<'a> = &'a (dyn Fn(&str, bool) -> Result<bool> + Sync);

/// What a job asks the records of its hosts for, which the line's rule
/// (`decide`) weighs: the same for a live job (`Ask`) and for a job a replay
/// runs on simulated hosts (replay/sim.rs).
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub job: Job,
    /// Where the job stands in line, and whether it takes other jobs' cores
    /// (`--person`): such a job runs while builds is paused and suspends the
    /// fewest jobs that free the cores of its booking.
    pub standing: Standing,
    /// The cores the job books.
    pub booking: &'a Booking,
    /// The most cores the job's kind kept busy in its recorded runs
    /// (bookings.rs `busy_cores`): a job that starts on a host whose
    /// unreserved cores pass what it asks for and what the other waiting jobs
    /// and the builds that wait for an app checkout there will need books
    /// the rest too, up to this many (`start_cores`). None for a job with no
    /// record, which books what it asks for.
    pub busy_at_most: Option<u32>,
    /// The memory the job's own processes book (bookings.rs).
    pub memory: u64,
    /// The things of its host the job uses.
    pub things: Things,
    /// The hosts that can take the job, in the order that breaks a tie: a
    /// cargo run and a remote job list the hosts other than this Mac first, as
    /// a step's build does.
    pub hosts: &'a [Capacity],
    /// The host the job prefers while it has room for the job: the warm host
    /// of a cargo run, the host of an agent's own checkout.
    pub preferred: Option<&'a str>,
    /// What each step of the app build the job starts books, when the job is
    /// the build's first step (`Placement::MostMemoryLeft` places the build
    /// by the largest); empty for any other job.
    pub steps: &'a [Need],
}

/// What a live job asks for: its request, what names it, and how builds
/// reaches its hosts.
#[cfg_attr(test, derive(Clone, Copy))]
pub struct Ask<'a> {
    pub request: Request<'a>,
    /// What the job is, for a line that names who holds or waits for cores:
    /// "bae's mac-1, step test".
    pub what: &'a str,
    /// The worktree the job is for, which the dashboard names beside the job.
    pub worktree: Option<&'a str>,
    /// Asked of a host in <hosts>, for a job that leaves the only host that
    /// can show windows to the window steps that wait for it while another
    /// host has room (cargo_place.rs); None for a job that does not.
    pub shows_windows_alone: Option<ShowsWindowsAlone<'a>>,
    /// The memory of the host of each name in <hosts> now
    /// (`HostMemory::of`), which the job reads again each time it looks for
    /// room.
    pub memory_of: &'a (dyn Fn(&str) -> Result<HostMemory> + Sync),
    /// The live rule the job read when its ask started, which it keeps while
    /// it waits.
    pub rule: Rule,
    /// What stops and continues the processes of a job on the host of each
    /// name in <hosts>.
    pub stopper: &'a (dyn Fn(&str) -> Arc<dyn Stopper> + Sync),
    /// What shuts down an idle simulator device of a host of <hosts> that
    /// the job has shut down to make room for itself
    /// (`HostNow::devices_to_shut_down`), writing that to the host's
    /// simulator log (simulator_lock.rs `shut_down_idle`).
    pub shut_down: &'a (dyn Fn(&ShutDown) -> Result<()> + Sync),
}

/// An idle simulator device that a waiting job has builds shut down to make
/// room for itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutDown {
    pub host: String,
    /// The device's name: `builds-2`.
    pub device: String,
    /// The job that asks: "bae's mac-1, step test".
    pub by: String,
    /// Why, for the simulator log.
    pub why: String,
}

impl Request<'_> {
    /// The cores the job asks for (`Job::asked_cores`).
    fn cores(&self) -> u32 {
        self.job
            .asked_cores(self.standing.person, self.booking.cores)
    }

    /// What the job asks a host for.
    fn need(&self) -> Need {
        Need::of_cores(self.job, self.cores(), self.memory, self.things)
    }
}

/// The locks of the things a reservation holds, which it lets go before it
/// removes its record.
#[derive(Default)]
struct Holds {
    devices: Vec<crate::simulator_lock::Lease>,
    gradle: Option<crate::host_lock::Held>,
    window: Option<crate::host_lock::Held>,
}

impl Holds {
    /// What these locks hold, as a reservation's record names it, with the
    /// window lock held with <window>.
    fn named(&self, window: Option<Access>) -> Named {
        Named {
            devices: self
                .devices
                .iter()
                .map(crate::simulator_lock::Lease::device)
                .collect(),
            gradle: self.gradle.is_some(),
            window,
        }
    }
}

impl std::fmt::Debug for Holds {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output
            .debug_struct("Holds")
            .field(
                "devices",
                &self
                    .devices
                    .iter()
                    .map(crate::simulator_lock::Lease::device)
                    .collect::<Vec<_>>(),
            )
            .field("gradle", &self.gradle.is_some())
            .field("window", &self.window.is_some())
            .finish()
    }
}

/// The cores, memory and things a job holds on a host until the value
/// drops, which lets the things go and deletes the ledger's record of them.
#[derive(Debug)]
pub struct Reservation {
    path: PathBuf,
    pub host: String,
    /// When its job asked for it and got it, and the cores it got, which
    /// its tools run with.
    pub grant: Grant,
    /// What its job waited for between its ask and its grant (`WaitClock`).
    waits: Vec<Waited>,
    /// The locks of its things.
    holds: Holds,
    /// When the job's commands stood still while a person's job had its
    /// cores.
    suspended: Arc<Suspended>,
    /// Whether the job runs `NICE` below its starter (`lower_priority`): every job but the
    /// person's.
    lowered: bool,
    /// Set when the job ends, which tells `watch` to end.
    ending: Arc<AtomicBool>,
    /// The thread that stops and continues the job's commands as the ledger
    /// says (`watch`); None for a reservation a test wrote.
    watcher: Option<std::thread::JoinHandle<()>>,
}

/// When a job asked for its reservation and got it, in milliseconds since
/// 1970, and the cores its tools ran with: the cores it got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Grant {
    pub asked_ms: i64,
    pub granted_ms: i64,
    pub tools: u32,
}

impl Grant {
    /// The grant in the columns of <row> from <at> on, in the order of the
    /// fields.
    fn from_row(row: &rusqlite::Row, at: usize) -> rusqlite::Result<Grant> {
        Ok(Grant {
            asked_ms: row.get(at)?,
            granted_ms: row.get(at + 1)?,
            tools: row.get(at + 2)?,
        })
    }
}

/// What a live reservation gave its job: its grant and what it waited for
/// before it (`WaitClock`), which the store records for a replay
/// (cargo_run_reservation.rs, app_build_step_reservation.rs).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Given {
    pub grant: Grant,
    pub waits: Vec<Waited>,
}

impl Given {
    /// What <reservation> gave its job: its grant, and its waits before it
    /// with those of its job's processes that took its cores back
    /// (`Held::back`), which its record in the ledger keeps.
    pub fn of(reservation: &Reservation) -> Result<Given> {
        let dir = dir_of_record(&reservation.path);
        let lock = lock_dir(&dir)?;
        let id = reservation.id();
        let Some(held) = read_locked(&dir, &lock)?
            .reserved
            .into_iter()
            .find(|held| held.id == id)
        else {
            fail!(
                "the ledger has no record of reservation {id} ({}), which still runs",
                reservation.host
            );
        };
        Ok(Given {
            grant: reservation.grant,
            waits: added(reservation.waits.clone(), held.back),
        })
    }
}

/// <waits> with <more> added, by host and reason.
fn added(waits: Vec<Waited>, more: Vec<Waited>) -> Vec<Waited> {
    let mut sums: std::collections::BTreeMap<(String, WaitReason), u64> = Default::default();
    for waited in waits.into_iter().chain(more) {
        *sums.entry((waited.host, waited.reason)).or_default() += waited.ms;
    }
    sums.into_iter()
        .map(|((host, reason), ms)| Waited { host, reason, ms })
        .collect()
}

/// The waits that a record's field <text> lists, each `host:reason:ms`,
/// comma-separated (`Held::record`); None for text that is not such a list.
fn waits_in(text: &str) -> Option<Vec<Waited>> {
    entries_in(text, |parts| {
        Some(Waited {
            host: parts.next()?.to_string(),
            reason: WaitReason::parse(parts.next()?)?,
            ms: parts.next()?.parse().ok()?,
        })
    })
}

/// What <read> makes of each entry of a record's field <text>: its entries
/// comma-separated, each one's parts colon-separated. None when <read> makes
/// nothing of an entry or leaves a part of it unread.
fn entries_in<T>(
    text: &str,
    read: impl Fn(&mut std::str::Split<'_, char>) -> Option<T>,
) -> Option<Vec<T>> {
    text.split(',')
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let mut parts = entry.split(':');
            let found = read(&mut parts)?;
            parts.next().is_none().then_some(found)
        })
        .collect()
}

/// A grant as the store records it: its figures, and what its job waited
/// for (cargo_run_wait.rs, app_build_step_wait.rs), None for a grant that
/// builds recorded before it kept waits.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Granted {
    pub grant: Grant,
    pub waits: Option<Vec<Waited>>,
}

impl From<Given> for Granted {
    fn from(given: Given) -> Granted {
        Granted {
            grant: given.grant,
            waits: Some(given.waits),
        }
    }
}

/// The columns a store keeps of a grant: its figures, then whether builds
/// kept what its job waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrantRow {
    pub grant: Grant,
    pub waits_kept: bool,
}

impl GrantRow {
    /// The grant in the columns of <row> from <at> on: its ask, its grant,
    /// its tools and whether builds kept its waits.
    pub fn from_row(row: &rusqlite::Row, at: usize) -> rusqlite::Result<GrantRow> {
        Ok(GrantRow {
            grant: Grant::from_row(row, at)?,
            waits_kept: row.get(at + 3)?,
        })
    }

    /// The grant that <row> joined in its columns from <at> on (`from_row`);
    /// None when it joined none, so that its ask is NULL.
    pub fn joined(row: &rusqlite::Row, at: usize) -> rusqlite::Result<Option<GrantRow>> {
        match row.get::<_, Option<i64>>(at)? {
            Some(_) => GrantRow::from_row(row, at).map(Some),
            None => Ok(None),
        }
    }

    /// The grant, with <waits>, the waits the store kept of it, when builds
    /// kept them.
    pub fn with_waits(self, waits: Vec<Waited>) -> Granted {
        Granted {
            grant: self.grant,
            waits: self.waits_kept.then_some(waits),
        }
    }
}

/// How long a job waited for one of its hosts for one reason, in
/// milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Waited {
    pub host: String,
    pub reason: WaitReason,
    pub ms: u64,
}

impl Waited {
    /// The wait that a store row of <what> records as its host, its reason's
    /// word (`WaitReason::word`) and its milliseconds.
    pub fn from_stored((host, reason, ms): (String, String, i64), what: &str) -> Result<Waited> {
        let Some(reason) = WaitReason::parse(&reason) else {
            fail!("{what} waited for {host} for {reason:?}, which builds does not know");
        };
        Ok(Waited {
            host,
            reason,
            ms: ms as u64,
        })
    }
}

/// The time a job has waited for each of its hosts, by reason, as the looks
/// of its wait find it: the time from one look to the next counts for the
/// reasons the first one found. A live wait and a replay's line count with
/// it alike (replay/sim.rs).
#[derive(Clone, Debug, Default)]
pub(crate) struct WaitClock {
    waited: std::collections::BTreeMap<(String, WaitReason), u64>,
    /// When the last look was, in milliseconds since 1970, and the reasons it
    /// found; None before the first look and after a look that found none.
    last: Option<(i64, Vec<(String, WaitReason)>)>,
}

impl WaitClock {
    /// Counts the time to a look at <at_ms> for the reasons of the last look,
    /// and keeps the reasons of <looks> as this look's.
    pub(crate) fn look(&mut self, at_ms: i64, looks: &[Look]) {
        let reasons: Vec<(String, WaitReason)> = looks
            .iter()
            .map(|look| (look.host.clone(), look.reason))
            .collect();
        if let Some((last_ms, found)) = self.last.take() {
            let ms = at_ms.saturating_sub(last_ms).max(0) as u64;
            for key in found {
                *self.waited.entry(key).or_default() += ms;
            }
        }
        self.last = (!reasons.is_empty()).then_some((at_ms, reasons));
    }

    /// What the job waited for, by host and then reason.
    pub(crate) fn waits(self) -> Vec<Waited> {
        self.waited
            .into_iter()
            .map(|((host, reason), ms)| Waited { host, reason, ms })
            .collect()
    }
}

/// Reserves on this Mac the cores of <booking> and the <memory> of a job of
/// kind <job>, waiting in line while it has too few cores unreserved or too
/// little memory unbooked.
pub fn reserve_here_as(
    (places, rule): (&Places, Rule),
    ssh: &crate::host::Ssh,
    (job, memory): (Job, u64),
    standing: Standing,
    (what, worktree): (&str, Option<&str>),
    booking: &Booking,
    say: &dyn Fn(String),
) -> Result<Reservation> {
    let local = crate::host::Host::local();
    let hosts = [Capacity {
        host: local.name.clone(),
        cores: local.cores,
    }];
    match reserve(
        places,
        &Ask {
            request: Request {
                job,
                booking,
                busy_at_most: None,
                memory,
                things: Things::default(),
                standing,
                hosts: &hosts,
                preferred: None,
                steps: &[],
            },
            what,
            worktree,
            shows_windows_alone: None,
            memory_of: &|_| HostMemory::of(places, ssh, &local),
            rule,
            stopper: &|_| crate::job_signal::Over::on(places, ssh, &local),
            shut_down: &|shut| crate::simulator_lock::shut_down_idle(places, ssh, &local, shut),
        },
        say,
        &crate::lock::takeover_stopped,
    )? {
        Some(held) => Ok(held),
        None => fail!("stopped while waiting for cores"),
    }
}

impl Reservation {
    /// The id that marks the job's processes in their environment
    /// (job_signal.rs).
    pub fn id(&self) -> String {
        id_of(&self.path)
    }

    /// The cores it holds, which its job's tools run with.
    pub fn cores(&self) -> u32 {
        self.grant.tools
    }

    /// The variables that give the job's commands the cores its tools run
    /// with (`VARIABLE`) and mark its processes as the job's (job_signal.rs
    /// `VARIABLE`).
    pub fn variables(&self) -> [(&'static str, String); 2] {
        [
            (VARIABLE, self.grant.tools.to_string()),
            (crate::job_signal::VARIABLE, self.id()),
        ]
    }

    /// What says when the job's commands stand still, for the time limits that
    /// count only while they run.
    pub fn suspended(&self) -> Arc<Suspended> {
        self.suspended.clone()
    }

    /// The name of the simulator device the job leased, when it asked for
    /// one: `builds-2`.
    pub fn device(&self) -> Option<String> {
        self.holds
            .devices
            .first()
            .map(crate::simulator_lock::Lease::device)
    }

    /// The simulator devices the reservation holds, each with its lease.
    pub fn devices(&self) -> &[crate::simulator_lock::Lease] {
        &self.holds.devices
    }

    /// The lock of the Gradle daemons, when the reservation holds it.
    pub fn gradle(&self) -> Option<&crate::host_lock::Held> {
        self.holds.gradle.as_ref()
    }

    /// The words <command> that start a command on a host, under `nice -n 5`
    /// for a job that runs that far below its starter, and as they are for the
    /// person's.
    pub fn niced(&self, command: Vec<String>) -> Vec<String> {
        if !self.lowered {
            return command;
        }
        ["nice", "-n", &NICE.to_string()]
            .map(String::from)
            .into_iter()
            .chain(command)
            .collect()
    }

    /// A reservation of <cores> of <host> in the ledger of <places>, as a run
    /// of this process holds it, which ends with the value.
    #[cfg(test)]
    pub fn in_ledger_for_test(places: &Places, host: &str, cores: u32) -> Reservation {
        let dir = dir_of(places);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!(
            "reserved.{}.{}",
            std::process::id(),
            900_000 + cores
        ));
        std::fs::write(
            &path,
            format!("{host}\t{cores}\t0\trun\t\t\t\ta test\t\ta test\tnormal\t\t0\t\t\t\n"),
        )
        .unwrap();
        Reservation::for_test(path, host, cores)
    }

    /// A job in the ledger of <places> that waits for <host>'s windows, of
    /// the normal priority, until the test ends, and <draws> as
    /// `WindowUse::draws` says.
    #[cfg(test)]
    pub fn window_wait_for_test(places: &Places, host: &str, draws: Option<bool>) {
        let dir = dir_of(places);
        std::fs::create_dir_all(&dir).unwrap();
        let number = MADE.fetch_add(1, Ordering::SeqCst);
        let path = dir.join(format!("waiting.{:040}.{}.{number}", 1, std::process::id()));
        let window = window_word(Some(WindowUse {
            access: Access::Exclusive,
            draws,
        }));
        std::fs::write(
            path,
            format!("normal\txcodebuild\t1\t0\t0\t0\t{window}\ta window step\t\t{host}\t\n"),
        )
        .unwrap();
    }

    /// A reservation of <cores> of <host>, whose record is <path>, which a
    /// test wrote.
    #[cfg(test)]
    pub fn for_test(path: PathBuf, host: &str, cores: u32) -> Reservation {
        let now = millis(crate::job_claim::now_nanos());
        Reservation {
            path,
            host: host.to_string(),
            grant: Grant {
                asked_ms: now,
                granted_ms: now,
                tools: cores,
            },
            waits: Vec::new(),
            holds: Holds::default(),
            lowered: false,
            suspended: Arc::new(Suspended::default()),
            ending: Arc::new(AtomicBool::new(false)),
            watcher: None,
        }
    }
}

impl Drop for Reservation {
    /// A file that stays counts the cores until its process ends, which makes
    /// the jobs behind it wait, so a failure to remove it says so. The removal
    /// takes the ledger's lock, so that no job marks this one as suspended
    /// between its look at the record and its write.
    fn drop(&mut self) {
        self.ending.store(true, Ordering::SeqCst);
        // The things go first, so a job that the removal wakes finds them free.
        self.holds = Holds::default();
        let removed = lock_dir(&dir_of_record(&self.path)).and_then(|_lock| {
            match std::fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => fail!("{error}"),
            }
        });
        if let Err(error) = removed {
            note(format!(
                "builds could not remove {}, which keeps {} cores of {} reserved until this process ends: {}",
                self.path.display(),
                self.cores(),
                self.host,
                error.text()
            ));
        }
        // The removal changed the ledger's folder, which wakes the watcher.
        if let Some(watcher) = self.watcher.take()
            && watcher.join().is_err()
        {
            note(format!(
                "builds' watcher of the reservation {} panicked: its commands may stay stopped",
                self.path.display()
            ));
        }
    }
}

/// The milliseconds since 1970 of <nanos>, nanoseconds since 1970.
fn millis(nanos: u128) -> i64 {
    (nanos / 1_000_000) as i64
}

/// The folder of the record <path>.
fn dir_of_record(path: &Path) -> PathBuf {
    path.parent()
        .expect("each record is in the ledger's folder")
        .to_path_buf()
}

/// When a job's commands stood still: from a stop to the next continue. The
/// job's own process shares it with `watch`.
#[derive(Debug, Default)]
pub struct Suspended {
    state: Mutex<Stillness>,
}

#[derive(Debug, Default)]
struct Stillness {
    /// When the commands stopped, while they stand still.
    since: Option<Instant>,
    /// Each time they stood still and then went on.
    spans: Vec<(Instant, Instant)>,
    /// What wakes each command that waits for the job to go on.
    waiters: Vec<libc::c_int>,
}

impl Suspended {
    pub(crate) fn stop(&self) {
        let mut state = self.state.lock().expect("no thread panicked holding it");
        state.since.get_or_insert_with(Instant::now);
    }

    /// Returns once the job's commands may start, which a job's own process
    /// waits for before it starts one: a command that starts while the job
    /// stands still would run on the cores a person's job took. Fails when a
    /// stop signal comes meanwhile. The wait sleeps in a kqueue that counts
    /// the stop signals, which `go_on` wakes through a descriptor.
    pub fn wait_until_running(&self) -> Result<()> {
        loop {
            let wake;
            {
                let mut state = self.state.lock().expect("no thread panicked holding it");
                if state.since.is_none() {
                    return Ok(());
                }
                wake = crate::lock_wake::Wake::new(libc::SIGUSR2)?;
                state.waiters.push(wake.notifier()?);
            }
            wake.wait()?;
            crate::lock::refuse_when_stopped("waited while a person's job has this job's cores")?;
        }
    }

    fn go_on(&self) {
        let mut state = self.state.lock().expect("no thread panicked holding it");
        if let Some(since) = state.since.take() {
            state.spans.push((since, Instant::now()));
        }
        for waiter in state.waiters.drain(..) {
            // SAFETY: <waiter> is a descriptor this job made for its waiter,
            // which reads the byte from the other end.
            let sent = unsafe { libc::write(waiter, [0u8].as_ptr().cast(), 1) };
            let error = std::io::Error::last_os_error();
            // SAFETY: <waiter> is this job's own descriptor.
            unsafe { libc::close(waiter) };
            // A waiter whose end is closed has stopped waiting; any other
            // failure leaves it asleep.
            if sent != 1 && error.raw_os_error() != Some(libc::EPIPE) {
                note(format!(
                    "builds could not wake a command that waits for its job to go on: {error}"
                ));
            }
        }
    }

    /// How long the job's commands have run since <at>: the time since then
    /// less the time they stood still.
    pub fn quiet_since(&self, at: Instant) -> Duration {
        let state = self.state.lock().expect("no thread panicked holding it");
        let now = Instant::now();
        let still: Duration = state
            .spans
            .iter()
            .copied()
            .chain(state.since.map(|since| (since, now)))
            .map(|(from, to)| to.saturating_duration_since(from.max(at)))
            .sum();
        now.saturating_duration_since(at).saturating_sub(still)
    }
}

/// A job's record while it waits; dropping it deletes the file.
struct Waiting {
    path: PathBuf,
    /// The record's fields before its looks, each followed by its tab.
    head: String,
    /// The looks the record lists now.
    looks: Vec<Look>,
}

impl Waiting {
    /// Writes the record of a job that has not looked yet: <head>, then no
    /// looks.
    fn write(path: PathBuf, head: String) -> Result<Waiting> {
        crate::whole_file::write(&path, format!("{head}\n"))?;
        Ok(Waiting {
            path,
            head,
            looks: Vec::new(),
        })
    }

    /// Makes the record list <looks>, and leaves it as it is when it lists
    /// them already. The caller holds the ledger's lock, under which every
    /// reader reads the record, so the write rewrites the file in place: a
    /// whole-file write renames a new file onto it, which changes the
    /// ledger's folder and so wakes every waiting job (lock_wake.rs
    /// `Change`), and each would look again, read its hosts' memory and
    /// find figures that moved.
    fn rewrite(&mut self, looks: Vec<Look>) -> Result<()> {
        if looks == self.looks {
            return Ok(());
        }
        let text = format!("{}{}\n", self.head, looks_text(&looks));
        std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.path)
            .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()))
            .context(|| format!("rewriting {}", self.path.display()))?;
        self.looks = looks;
        Ok(())
    }
}

impl Drop for Waiting {
    /// A file that stays makes every job behind this one wait for its hosts
    /// until this process ends, so a failure to remove it says so.
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            note(format!(
                "builds could not remove {}, which keeps other jobs waiting behind this one until this process ends: {error}",
                self.path.display()
            ));
        }
    }
}

/// Why a job's commands stand still: the person's job whose reservation has
/// the id `by` took its cores.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suspension {
    /// The person's job marked the job; its commands run until its own process
    /// stops them.
    Asked { by: String },
    /// The job's own process starts no command now.
    Stopped { by: String },
}

impl Suspension {
    pub fn by(&self) -> &str {
        match self {
            Suspension::Asked { by } | Suspension::Stopped { by } => by,
        }
    }

    fn text(suspension: &Option<Suspension>) -> String {
        match suspension {
            None => String::new(),
            Some(Suspension::Asked { by }) => format!("asked:{by}"),
            Some(Suspension::Stopped { by }) => format!("stopped:{by}"),
        }
    }

    fn parse(text: &str) -> Option<Option<Suspension>> {
        if text.is_empty() {
            return Some(None);
        }
        let (word, by) = text.split_once(':')?;
        let by = by.to_string();
        match word {
            "asked" => Some(Some(Suspension::Asked { by })),
            "stopped" => Some(Some(Suspension::Stopped { by })),
            _ => None,
        }
    }
}

/// The things of its host a reservation holds, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Named {
    /// The simulator devices it leases: `builds-2`.
    pub devices: Vec<String>,
    /// Whether it holds the Gradle lock: shared for a job that uses the
    /// daemons, exclusive for a stop of unused ones.
    pub gradle: bool,
    /// How it holds the window lock.
    pub window: Option<Access>,
}

/// What a reservation holds its host's things for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// A job runs with them, and books <memory> for its own processes
    /// (bookings.rs).
    Run { memory: u64 },
    /// The builds daemon looks at unused devices and daemons to stop them
    /// (simulator_lock.rs `stop_unused`): it books nothing of its own, and each
    /// device it holds stays booked as it was.
    Upkeep,
}

impl Use {
    /// Its fields in a record: its word, then the memory a run books (empty
    /// for upkeep).
    fn fields(self) -> (&'static str, String) {
        match self {
            Use::Run { memory } => ("run", memory.to_string()),
            Use::Upkeep => ("upkeep", String::new()),
        }
    }

    /// The use that <word> and <memory>, `fields`', name; None for fields
    /// that name none.
    fn parse(word: &str, memory: &str) -> Option<Use> {
        match (word, memory) {
            ("run", memory) => Some(Use::Run {
                memory: memory.parse().ok()?,
            }),
            ("upkeep", "") => Some(Use::Upkeep),
            _ => None,
        }
    }
}

/// The word of <access> in a record: empty for none.
fn access_word(access: Option<Access>) -> &'static str {
    match access {
        None => "",
        Some(Access::Shared) => "shared",
        Some(Access::Exclusive) => "exclusive",
    }
}

/// The access that <word>, `access_word`'s, names; None for a word that
/// names none of them.
fn parse_access(word: &str) -> Option<Option<Access>> {
    match word {
        "" => Some(None),
        "shared" => Some(Some(Access::Shared)),
        "exclusive" => Some(Some(Access::Exclusive)),
        _ => None,
    }
}

/// The words after a waiting job's access word that say it draws window
/// scenes, and that builds cannot tell whether it does.
const DRAWS: &str = " draws";
const MAY_DRAW: &str = " may-draw";

/// How a waiting job's record writes how it uses the windows.
fn window_word(window: Option<WindowUse>) -> String {
    let Some(WindowUse { access, draws }) = window else {
        return access_word(None).to_string();
    };
    let draws = match draws {
        Some(true) => DRAWS,
        Some(false) => "",
        None => MAY_DRAW,
    };
    format!("{}{draws}", access_word(Some(access)))
}

/// The window use that <word>, `window_word`'s, names; None for a word that
/// names none.
fn parse_window(word: &str) -> Option<Option<WindowUse>> {
    let (word, draws) = if let Some(access) = word.strip_suffix(DRAWS) {
        (access, Some(true))
    } else if let Some(access) = word.strip_suffix(MAY_DRAW) {
        (access, None)
    } else {
        (word, Some(false))
    };
    match parse_access(word)? {
        Some(access) => Some(Some(WindowUse { access, draws })),
        None => (draws == Some(false)).then_some(None),
    }
}

/// The names in <field>, a record's comma-separated list.
fn names_in(field: &str) -> Vec<String> {
    field
        .split(',')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// A reservation in the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub pid: i32,
    /// The id its job's processes carry (`Reservation::id`).
    pub id: String,
    pub host: String,
    /// The cores it holds, which its job's tools run with and its commands
    /// get in `VARIABLE`.
    pub cores: u32,
    /// What it holds its things for.
    pub uses: Use,
    /// The things it holds.
    pub named: Named,
    pub what: String,
    /// The worktree its job is for, when it is for one.
    pub worktree: Option<String>,
    /// What gave its cores (`Booking::from`).
    pub from: String,
    /// Where its job stands in line, and whether it runs the person's way,
    /// as it took its cores and takes them back (`lend`).
    pub standing: Standing,
    /// When it started, in nanoseconds since 1970.
    pub started: u128,
    /// The processes of its job that gave its cores back while they wait
    /// for another builds job (`lend`), each while it runs (`read_locked`):
    /// while one is listed, the reservation holds none of its cores.
    pub lent: Vec<i32>,
    /// How long its job's processes waited in line to take its cores back
    /// (`Lent::take_back`), by host and reason, which the job records with
    /// its waits before its grant (`Given::of`).
    pub back: Vec<Waited>,
    /// Why its commands stand still; None while they run, and when the job
    /// that marked it is gone (`read_locked`).
    pub suspension: Option<Suspension>,
}

impl Held {
    /// The cores it holds now: its cores, or none while a process of its job
    /// has given them back (`lent`).
    pub fn reserves(&self) -> u32 {
        if self.lent.is_empty() { self.cores } else { 0 }
    }

    /// The text of its record in the ledger, whose last field is the
    /// suspension (`suspension_in`).
    pub(crate) fn record(&self) -> String {
        let (uses, memory) = self.uses.fields();
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.host,
            self.cores,
            memory,
            uses,
            self.named.devices.join(","),
            if self.named.gradle { "1" } else { "" },
            access_word(self.named.window),
            field(&self.what),
            field(self.worktree.as_deref().unwrap_or("")),
            field(&self.from),
            self.standing.priority.word(),
            if self.standing.person { "1" } else { "" },
            self.started,
            self.lent
                .iter()
                .map(i32::to_string)
                .collect::<Vec<_>>()
                .join(","),
            self.back
                .iter()
                .map(|waited| format!("{}:{}:{}", waited.host, waited.reason.word(), waited.ms))
                .collect::<Vec<_>>()
                .join(","),
            Suspension::text(&self.suspension)
        )
    }
}

/// What a waiting job's latest look found on one of its hosts: why it waits
/// there (`HostNow::why_waits`), the memory it would add to what is booked
/// there, its device's with its own, and the memory the host had left to
/// book.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Look {
    pub host: String,
    pub reason: WaitReason,
    pub adds: u64,
    pub left: u64,
}

/// The text of <looks> in a waiting job's record: each `host:reason:adds:left`,
/// comma-separated.
fn looks_text(looks: &[Look]) -> String {
    looks
        .iter()
        .map(|look| {
            format!(
                "{}:{}:{}:{}",
                look.host,
                look.reason.word(),
                look.adds,
                look.left
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The looks that a record's field <text> lists (`looks_text`); None for
/// text that is not such a list.
fn looks_in(text: &str) -> Option<Vec<Look>> {
    entries_in(text, |parts| {
        Some(Look {
            host: parts.next()?.to_string(),
            reason: WaitReason::parse(parts.next()?)?,
            adds: parts.next()?.parse().ok()?,
            left: parts.next()?.parse().ok()?,
        })
    })
}

/// A job that waits in the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiter {
    pub pid: i32,
    /// When it began to wait, in nanoseconds since 1970.
    pub joined: u128,
    pub(crate) number: u64,
    pub priority: Priority,
    pub job: Job,
    pub what: String,
    /// The worktree it is for, when it is for one.
    pub worktree: Option<String>,
    /// The cores it asks for, before a host's own cores cap them.
    pub cores: u32,
    /// The memory its own processes book.
    pub memory: u64,
    /// The things it asks for.
    pub things: Things,
    /// The hosts that can take it.
    pub hosts: Vec<String>,
    /// What its latest look found on each of its hosts, in the order of
    /// <hosts>; empty before its first look.
    pub looks: Vec<Look>,
}

impl Waiter {
    /// Where the job stands in line: by priority, then by when it began to
    /// wait.
    fn order(&self) -> (Priority, u128, i32, u64) {
        (self.priority, self.joined, self.pid, self.number)
    }

    /// What it asks a host for.
    fn need(&self) -> Need {
        Need::of_cores(self.job, self.cores, self.memory, self.things)
    }
}

/// The reservations and the waiting jobs, the waiting ones in the order they
/// began to wait.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    pub reserved: Vec<Held>,
    pub waiting: Vec<Waiter>,
}

impl Ledger {
    /// What the jobs that open windows and wait for <host> may draw: `true`
    /// when one of them may draw window scenes, `false` when one may draw
    /// none. Empty when none waits.
    fn window_draws_waiting_for(&self, host: &str) -> BTreeSet<bool> {
        self.waiting
            .iter()
            .filter(|waiter| waiter.hosts.iter().any(|name| name == host))
            .filter_map(|waiter| waiter.things.window)
            .flat_map(|window| match window.draws {
                Some(draws) => vec![draws],
                None => vec![false, true],
            })
            .collect()
    }

    /// The cores reserved on each host that has a reservation. A
    /// suspended job keeps its cores, and the person's job that suspended it
    /// counts only the cores of its own that the suspended jobs' cores leave
    /// uncovered, so the cores of a host never count past its own.
    pub fn reserved_on(&self) -> HashMap<String, u32> {
        let mut reserved: HashMap<String, u32> = HashMap::new();
        for held in &self.reserved {
            let taken = self.covered_for(&held.id);
            *reserved.entry(held.host.clone()).or_default() +=
                held.reserves() - held.reserves().min(taken);
        }
        reserved
    }

    /// The cores that the jobs the person's job of the reservation <id>
    /// suspended hold for it: they count them as their own.
    pub fn covered_for(&self, id: &str) -> u32 {
        self.reserved
            .iter()
            .filter(|held| {
                held.suspension
                    .as_ref()
                    .is_some_and(|suspension| suspension.by() == id)
            })
            .map(Held::reserves)
            .sum()
    }
}

/// How many files this process has made, so that two reservations of one
/// process have two names.
static MADE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn dir_of(places: &Places) -> PathBuf {
    crate::host::hosts_file(places).with_file_name("reservations")
}

enum Name {
    Reserved,
    Waiting { joined: u128, number: u64 },
}

/// What a file name in the ledger's folder says: the process, and a
/// reservation or a waiting job. None for a file that names neither.
fn parse(name: &str) -> Option<(i32, Name)> {
    let mut parts = name.split('.');
    let named = match parts.next()? {
        "reserved" => {
            let pid = parts.next()?.parse().ok()?;
            parts.next()?.parse::<u64>().ok()?;
            (pid, Name::Reserved)
        }
        "waiting" => {
            let joined = parts.next()?.parse().ok()?;
            let pid = parts.next()?.parse().ok()?;
            let number = parts.next()?.parse().ok()?;
            (pid, Name::Waiting { joined, number })
        }
        _ => return None,
    };
    parts.next().is_none().then_some(named)
}

/// The files in the record folder <dir> that name a run whose process runs,
/// each with what <read> made of its name: the run's pid and what else the
/// name says, or None for a file that names no run. The file of a run whose
/// process ended is deleted.
pub fn live_runs<T>(
    dir: &Path,
    read: impl Fn(&str) -> Option<(i32, T)>,
) -> Result<Vec<(PathBuf, T)>> {
    let mut live = Vec::new();
    let entries = std::fs::read_dir(dir).context(|| format!("listing {}", dir.display()))?;
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", dir.display()))?
            .path();
        let Some((pid, named)) = read(&crate::checkout::file_name(&path)) else {
            continue;
        };
        if !crate::procs::runs(pid) {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => fail!("removing {}: {error}", path.display()),
            }
            continue;
        }
        live.push((path, named));
    }
    Ok(live)
}

/// The id of the reservation whose record is <path>, which marks its job's
/// processes (job_signal.rs): the record's name after `reserved.`.
fn id_of(path: &Path) -> String {
    crate::checkout::file_name(path)
        .strip_prefix("reserved.")
        .expect("each reservation's record is named `reserved.<pid>.<n>`")
        .to_string()
}

/// The reservation of the job that started <pid>, if one did: the nearest
/// reservation of `Use::Run` held by a process that <pid> descends from, by
/// the processes <processes> lists. A job's commands run below the process
/// that holds its reservation. A reservation of `Use::Upkeep` belongs to no
/// job: a long-lived process (the dashboard) holds one for its own upkeep,
/// and the runs it starts are not inside it.
pub fn held_by_ancestor(
    places: &Places,
    processes: &crate::procs::Processes,
    pid: i32,
) -> Result<Option<Held>> {
    if !dir_of(places).is_dir() {
        return Ok(None);
    }
    let ledger = read(places)?;
    Ok(processes
        .ancestry(pid)
        .into_iter()
        .skip(1)
        .find_map(|ancestor| {
            ledger
                .reserved
                .iter()
                .find(|held| held.pid == ancestor.pid && matches!(held.uses, Use::Run { .. }))
        })
        .cloned())
}

/// A process of a job that gave the job's cores back while it waits for
/// another builds job (`lend`), until it takes them back
/// (`Lent::take_back`).
pub struct Lent {
    /// The job's reservation as it was when the process gave its cores back.
    held: Held,
}

/// Gives back the cores of the job that the process <pid> runs in, as it
/// starts to wait for another builds job: of the reservation of `Use::Run`
/// that <pid> holds, or else the nearest process it descends from, by the
/// processes <processes> lists. The reservation then holds none of its cores,
/// so other jobs run on them, until a process of the job takes them back
/// (`Lent::take_back`) or every process that gave them back has ended. None
/// for a process in no job's reservation in this ledger, such as a job's
/// process on another host, and for a job that holds no cores.
pub fn lend(
    places: &Places,
    processes: &crate::procs::Processes,
    pid: i32,
) -> Result<Option<Lent>> {
    if !dir_of(places).is_dir() {
        return Ok(None);
    }
    let (dir, lock) = open(places)?;
    let ledger = read_locked(&dir, &lock)?;
    let Some(held) = processes.ancestry(pid).into_iter().find_map(|process| {
        ledger.reserved.iter().find(|held| {
            held.pid == process.pid && matches!(held.uses, Use::Run { .. }) && held.cores > 0
        })
    }) else {
        return Ok(None);
    };
    let mut given = held.clone();
    if !given.lent.contains(&pid) {
        given.lent.push(pid);
    }
    crate::whole_file::write(&dir.join(format!("reserved.{}", held.id)), given.record())?;
    Ok(Some(Lent { held: held.clone() }))
}

impl Lent {
    /// What the job is: "bae's mac-1, step test".
    pub fn what(&self) -> &str {
        &self.held.what
    }

    /// The cores the job gave back.
    pub fn cores(&self) -> u32 {
        self.held.cores
    }

    /// Takes the job's cores back before the process goes on: at once when
    /// another process of the job took them back or the job has ended, and
    /// else in line on the job's host, as `reserve` admits a job, for all the
    /// cores its tools run with. It stands where the job stood when its
    /// reservation started, waits through a pause, since the job runs
    /// already, and takes the cores of other jobs when it is the person's.
    /// <ssh> reaches the job's host, and <say> says that it waits.
    pub fn take_back(
        self,
        places: &Places,
        ssh: &crate::host::Ssh,
        say: &dyn Fn(String),
    ) -> Result<()> {
        let rule = Rule::live(places)?;
        let host = crate::host::named(places, &self.held.host)?;
        let capacity = Capacity {
            host: host.name.clone(),
            cores: host.cores,
        };
        self.take_back_on(
            (places, rule),
            say,
            capacity,
            &|_| HostMemory::of(places, ssh, &host),
            &|_| crate::job_signal::Over::on(places, ssh, &host),
            &|shut| crate::simulator_lock::shut_down_idle(places, ssh, &host, shut),
        )
    }

    /// `take_back` on <host>, whose memory <memory_of> reads, whose jobs'
    /// processes <stopper> stops and continues, and whose idle simulator
    /// devices <shut_down> shuts down (`Ask`).
    fn take_back_on(
        self,
        (places, rule): (&Places, Rule),
        say: &dyn Fn(String),
        host: Capacity,
        memory_of: &(dyn Fn(&str) -> Result<HostMemory> + Sync),
        stopper: &(dyn Fn(&str) -> Arc<dyn Stopper> + Sync),
        shut_down: &(dyn Fn(&ShutDown) -> Result<()> + Sync),
    ) -> Result<()> {
        let held = &self.held;
        let hosts = [host];
        let booking = Booking {
            cores: held.cores,
            from: held.from.clone(),
        };
        let ask = Ask {
            request: Request {
                job: Job::Resumes,
                standing: held.standing,
                booking: &booking,
                busy_at_most: None,
                // The reservation keeps the memory it booked.
                memory: 0,
                things: Things::default(),
                hosts: &hosts,
                preferred: None,
                steps: &[],
            },
            what: &held.what,
            worktree: held.worktree.as_deref(),
            shows_windows_alone: None,
            memory_of,
            rule,
            stopper,
            shut_down,
        };
        let back = Back {
            id: held.id.clone(),
            started: held.started,
        };
        match reserve_stopping_within(
            places,
            &ask,
            say,
            (&crate::lock::takeover_stopped, STOP_WITHIN),
            back,
        )? {
            Some(()) => Ok(()),
            None => fail!(
                "{} stopped while it waited to take its cores back",
                held.what
            ),
        }
    }
}

/// One line of a record: its fields without tabs and newlines, which separate
/// them.
pub(crate) fn field(text: &str) -> String {
    text.replace(['\t', '\n'], " ")
}

/// The ledger, read under the folder's lock <_lock>, which the caller holds.
fn read_locked(dir: &Path, _lock: &std::fs::File) -> Result<Ledger> {
    let mut ledger = Ledger::default();
    for (path, (pid, name)) in live_runs(dir, |file| {
        parse(file).map(|(pid, name)| (pid, (pid, name)))
    })? {
        // A holder that ended its reservation removed the file after the
        // listing.
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => fail!("reading {}: {error}", path.display()),
        };
        let fields: Vec<&str> = text.trim_end_matches('\n').split('\t').collect();
        match (name, &fields[..]) {
            (
                Name::Reserved,
                [
                    host,
                    cores,
                    memory,
                    uses,
                    devices,
                    gradle,
                    window,
                    what,
                    worktree,
                    from,
                    priority,
                    person,
                    started,
                    lent,
                    back,
                    suspension,
                ],
            ) => {
                let (Ok(cores), Ok(started), Ok(lent), Some(back)) = (
                    cores.parse(),
                    started.parse(),
                    lent.split(',')
                        .filter(|pid| !pid.is_empty())
                        .map(str::parse::<i32>)
                        .collect::<std::result::Result<Vec<_>, _>>(),
                    waits_in(back),
                ) else {
                    fail!("{} is not a reservation: {text:?}", path.display());
                };
                // A process that gave the cores back and ended took them back
                // with it: the job's processes that run use them again.
                let lent = lent
                    .into_iter()
                    .filter(|pid| crate::procs::runs(*pid))
                    .collect();
                let person = match *person {
                    "1" => true,
                    "" => false,
                    _ => fail!("{} is not a reservation: {text:?}", path.display()),
                };
                let (Some(priority), Some(suspension), Some(uses), Some(window)) = (
                    Priority::parse(priority),
                    Suspension::parse(suspension),
                    Use::parse(uses, memory),
                    parse_access(window),
                ) else {
                    fail!("{} is not a reservation: {text:?}", path.display());
                };
                // A person's job stands at the person's priority
                // (`Standing::of`).
                if person && priority != Priority::Person {
                    fail!("{} is not a reservation: {text:?}", path.display());
                }
                ledger.reserved.push(Held {
                    pid,
                    id: id_of(&path),
                    host: host.to_string(),
                    cores,
                    uses,
                    named: Named {
                        devices: names_in(devices),
                        gradle: *gradle == "1",
                        window,
                    },
                    what: what.to_string(),
                    worktree: (!worktree.is_empty()).then(|| worktree.to_string()),
                    from: from.to_string(),
                    standing: Standing { priority, person },
                    started,
                    lent,
                    back,
                    suspension,
                });
            }
            (
                Name::Waiting { joined, number },
                [
                    priority,
                    job,
                    cores,
                    memory,
                    simulator,
                    gradle,
                    window,
                    what,
                    worktree,
                    hosts,
                    looks,
                ],
            ) => {
                let (Some(job), Some(priority), Ok(cores), Ok(memory), Some(window), Some(looks)) = (
                    Job::parse(job),
                    Priority::parse(priority),
                    cores.parse(),
                    memory.parse(),
                    parse_window(window),
                    looks_in(looks),
                ) else {
                    fail!("{} is not a waiting job: {text:?}", path.display());
                };
                ledger.waiting.push(Waiter {
                    pid,
                    joined,
                    number,
                    priority,
                    job,
                    cores,
                    memory,
                    things: Things {
                        simulator: *simulator == "1",
                        gradle: *gradle == "1",
                        window,
                    },
                    what: what.to_string(),
                    worktree: (!worktree.is_empty()).then(|| worktree.to_string()),
                    hosts: hosts.split(',').map(str::to_string).collect(),
                    looks,
                });
            }
            _ => fail!("{} is no record of the ledger: {text:?}", path.display()),
        }
    }
    ledger.waiting.sort_by_key(Waiter::order);
    // A mark counts while the reservation that made it is in the ledger: once
    // that job ends or its process exits, the jobs it suspended run again,
    // whatever their records say.
    let ids: Vec<String> = ledger.reserved.iter().map(|held| held.id.clone()).collect();
    for held in &mut ledger.reserved {
        if held
            .suspension
            .as_ref()
            .is_some_and(|suspension| !ids.iter().any(|id| id == suspension.by()))
        {
            held.suspension = None;
        }
    }
    Ok(ledger)
}

/// The ledger's folder and lock for <places>.
pub(crate) fn open(places: &Places) -> Result<(PathBuf, std::fs::File)> {
    let dir = dir_of(places);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let lock = lock_dir(&dir)?;
    Ok((dir, lock))
}

/// The lock of the ledger's folder <dir>, which exists.
fn lock_dir(dir: &Path) -> Result<std::fs::File> {
    crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)
}

/// The ledger now.
pub fn read(places: &Places) -> Result<Ledger> {
    let (dir, lock) = open(places)?;
    read_locked(&dir, &lock)
}

/// How many cores each of <hosts> has no reservation on, in the order of
/// <hosts>.
pub fn unreserved(places: &Places, hosts: &[Capacity]) -> Result<Vec<(String, u32)>> {
    let reserved = read(places)?.reserved_on();
    Ok(hosts
        .iter()
        .map(|host| {
            let used = reserved.get(&host.host).copied().unwrap_or(0);
            (host.host.clone(), host.cores.saturating_sub(used))
        })
        .collect())
}

/// The memory of a host as a job reads it each time it looks for room: what
/// the host measured now (host_room.rs), and what each warm thing there
/// books (bookings.rs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostMemory {
    pub measured: Measured,
    pub warm: crate::bookings::Warm,
    /// Whether the host keeps simulator devices (host.rs
    /// `keeps_simulators`); a step in a device of a checkout on a host that
    /// keeps none runs on this Mac.
    pub keeps_simulators: bool,
}

impl HostMemory {
    /// The memory of <host> now, reached with <ssh>, with what its warm
    /// things book by the live stores.
    pub fn of(
        places: &Places,
        ssh: &crate::host::Ssh,
        host: &crate::host::Host,
    ) -> Result<HostMemory> {
        HostMemory::of_stores(places, ssh, host, &crate::bookings::stores(places)?)
    }

    /// `of`, with what the warm things book by <stores>.
    pub fn of_stores(
        places: &Places,
        ssh: &crate::host::Ssh,
        host: &crate::host::Host,
        stores: &[PathBuf],
    ) -> Result<HostMemory> {
        Ok(HostMemory {
            measured: crate::host_room::of(places, ssh, host)?,
            warm: crate::bookings::warm(stores, &host.name)?,
            keeps_simulators: crate::host::keeps_simulators(places, &host.name)?,
        })
    }
}

/// What one holder books on its host: its own memory, the devices it runs
/// in, and whether it uses the Gradle daemons.
#[derive(Clone, Copy)]
struct Load<'a> {
    memory: u64,
    devices: &'a [String],
    gradle: bool,
}

impl<'a> Load<'a> {
    /// What a job that asks for <need> books when it runs in <device>, the
    /// device it would take (`HostNow::device_for`).
    fn of(need: Need, device: &'a Option<String>) -> Load<'a> {
        Load {
            memory: need.memory,
            devices: device.as_slice(),
            gradle: need.things.gradle,
        }
    }
}

impl Held {
    /// What it books; nothing for a stop of unused things (`Use::Upkeep`).
    fn load(&self) -> Option<Load<'_>> {
        match self.uses {
            Use::Run { memory } => Some(Load {
                memory,
                devices: &self.named.devices,
                gradle: self.named.gradle,
            }),
            Use::Upkeep => None,
        }
    }
}

/// One of builds' simulator devices on a host, as a job reads it when it
/// looks for room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeviceNow {
    /// Its name: `builds-2`.
    pub(crate) name: String,
    /// Whether builds last saw it booted (simulator_log.rs `last_seen`).
    pub(crate) booted: bool,
    /// The memory its processes use now (host_room.rs); None when none run.
    pub(crate) memory: Option<u64>,
    /// When a run last used it (simulator_lock.rs `idle_since`); None when
    /// no run has leased it.
    pub(crate) idle_since: Option<std::time::SystemTime>,
}

/// What one host of an ask has now, given the reservations of the ledger
/// and the devices builds last saw there, and the rule the line admits jobs
/// by.
pub(crate) struct HostNow<'a> {
    host: &'a Capacity,
    memory: HostMemory,
    /// Its unreserved cores.
    free: u32,
    /// Whether a reservation holds cores there.
    busy: bool,
    /// The reservations there.
    held: Vec<&'a Held>,
    /// The devices of builds there that builds has seen, in number order.
    devices: Vec<DeviceNow>,
    /// The memory of the devices of builds there whose processes run and
    /// that builds has not seen yet, such as one created since its last
    /// reading.
    unseen_memory: u64,
    /// How many devices those are.
    unseen_devices: usize,
    rule: Rule,
}

impl<'a> HostNow<'a> {
    /// What <host> has now, with <memory>, given <ledger>, under <rule>, which
    /// the caller read once (`Rule::live`): the devices builds last saw there, each with what its
    /// processes use now and when a run last used it.
    fn of(
        places: &Places,
        host: &'a Capacity,
        ledger: &'a Ledger,
        memory: HostMemory,
        rule: Rule,
    ) -> Result<HostNow<'a>> {
        let seen = crate::simulator_log::last_seen(places, &host.host)?;
        let measured = &memory.measured.devices;
        let devices = seen
            .iter()
            .map(|device| {
                let used: Vec<u64> = device
                    .ids
                    .iter()
                    .filter_map(|id| measured.get(id).copied())
                    .collect();
                Ok(DeviceNow {
                    name: device.name.clone(),
                    booted: device.booted,
                    memory: (!used.is_empty()).then(|| used.iter().sum()),
                    idle_since: crate::simulator_lock::idle_since(
                        places,
                        &host.host,
                        &device.name,
                    )?,
                })
            })
            .collect::<Result<_>>()?;
        let unseen: Vec<u64> = measured
            .iter()
            .filter(|(id, _)| !seen.iter().any(|device| device.ids.contains(id)))
            .map(|(_, bytes)| *bytes)
            .collect();
        Ok(HostNow::new(
            host,
            ledger,
            memory,
            (devices, unseen.iter().sum(), unseen.len()),
            rule,
        ))
    }

    /// What <host> has with <memory>, given <ledger>, with the devices of
    /// builds there, the memory of those builds has not seen and how many
    /// they are (<devices>), under <rule>.
    pub(crate) fn new(
        host: &'a Capacity,
        ledger: &'a Ledger,
        memory: HostMemory,
        (devices, unseen_memory, unseen_devices): (Vec<DeviceNow>, u64, usize),
        rule: Rule,
    ) -> HostNow<'a> {
        let held: Vec<&Held> = ledger
            .reserved
            .iter()
            .filter(|held| held.host == host.host)
            .collect();
        HostNow {
            host,
            free: host
                .cores
                .saturating_sub(ledger.reserved_on().get(&host.host).copied().unwrap_or(0)),
            busy: held.iter().any(|held| held.reserves() > 0),
            held,
            devices,
            unseen_memory,
            unseen_devices,
            memory,
            rule,
        }
    }

    /// The name of the host.
    pub(crate) fn name(&self) -> &str {
        &self.host.host
    }

    /// The fewest cores a job that asks for <need> starts with there
    /// (`Rule::least_cores`).
    fn least(&self, need: Need) -> u32 {
        self.rule.least_cores(need, self.host.request(need.cores))
    }

    /// How much room the host has for <request>, for `place` to rank it by
    /// under its rule's placement: its unreserved cores, their share of its
    /// cores in thousandths, or the share of its bookable memory left in
    /// thousandths.
    fn room(&self, request: &Request) -> i64 {
        match self.rule.placement {
            Placement::MostFreeCores => i64::from(self.free),
            Placement::MostFreeShare => i64::from(self.free * 1000 / self.host.cores.max(1)),
            Placement::BuildsMostMemoryLeft if request.steps.is_empty() => i64::from(self.free),
            Placement::MostMemoryLeft | Placement::BuildsMostMemoryLeft => {
                // The job's own need first, which any host counts, then the
                // build's other steps. A step in a simulator device runs on
                // this Mac when the host keeps none, and books memory there.
                let own = request.need();
                let others = request
                    .steps
                    .iter()
                    .copied()
                    .filter(|need| !need.things.simulator || self.memory.keeps_simulators);
                let needs: Vec<Need> = std::iter::once(own).chain(others).collect();
                self.memory_left(&needs)
            }
        }
    }

    /// The share of the host's bookable memory, in thousandths, left after
    /// the job books the most that any of <needs> books there: each need's
    /// own memory, its simulator device's running size and the Gradle
    /// daemons' size (`booked`), as they book when the need's step runs here.
    /// Negative when the largest does not fit.
    pub(crate) fn memory_left(&self, needs: &[Need]) -> i64 {
        let bookable = self.memory.measured.bookable();
        let most = needs
            .iter()
            .map(|need| {
                let device = self.device_for(*need);
                self.booked(&[Load::of(*need, &device)])
            })
            .max()
            .expect("a job's room is judged by at least its own need");
        let left = i128::from(bookable) - i128::from(most);
        (left * 1000 / i128::from(bookable.max(1))) as i64
    }

    /// The cores a job that asks for <need> and has room there takes: what
    /// it asks for, or the free ones when they are fewer.
    fn takes(&self, need: Need) -> u32 {
        self.host.request(need.cores).min(self.free)
    }

    /// The memory booked on the host, with <extra> besides its
    /// reservations: each one's own memory, a running device's size for each
    /// device one runs in, the memory each other device's processes use now
    /// (`idle_memory`), and the Gradle daemons' size once while one of them
    /// runs or a holder uses them: the step meter measures the daemons of
    /// builds on a host together.
    fn booked(&self, extra: &[Load]) -> u64 {
        let loads: Vec<Load> = self
            .held
            .iter()
            .filter_map(|held| held.load())
            .chain(extra.iter().copied())
            .collect();
        let running: Vec<&str> = loads
            .iter()
            .flat_map(|load| load.devices.iter().map(String::as_str))
            .collect();
        let users = loads.iter().filter(|load| load.gradle).count() as u64;
        let warm = &self.memory.warm;
        let jobs = loads
            .iter()
            .map(|load| self.rule.job_booking(load.memory))
            .sum::<u64>();
        let shared = warm.device_running * running.len() as u64
            + if users > 0 || self.memory.measured.gradle_running {
                warm.gradle
            } else {
                0
            };
        jobs + self.rule.memory_booking(shared) + self.idle_memory(&running)
    }

    /// The memory that the devices no job runs in, all but <running>, book,
    /// by the rule's `IdleDevice`: the fixed share of each booted one, which
    /// `memory_percent` leaves as it is, or `memory_booking` of what the
    /// processes of each use now, measured while no step holds them.
    ///
    /// The person's rule (decision 1219): "an idle device books the memory
    /// it really uses once macOS compresses it (about 5 GB), not its peak".
    /// A process's footprint counts its compressed pages at their full size,
    /// so an idle device's footprint stays near what it used last (11 to 12
    /// GB on this Mac), while the host's memory in use counts the compressed
    /// pages at what the compressor keeps (host_room.rs). The memory builds
    /// can book is the host's less what is in use and is not builds' own
    /// footprint, so a device that books its own footprint now takes from
    /// what jobs can book what it adds to the memory in use: what it really
    /// uses, compressed or not, measured each time a job looks. (When builds'
    /// footprints pass the memory in use, the reserve stops at zero and the
    /// device takes its whole footprint.)
    fn idle_memory(&self, running: &[&str]) -> u64 {
        self.idle_devices(running)
            .map(|(_, bytes)| bytes)
            .sum::<u64>()
            + match self.rule.idle_device {
                IdleDevice::Measured => self.rule.memory_booking(self.unseen_memory),
                IdleDevice::Fixed(bytes) => bytes * self.unseen_devices as u64,
            }
    }

    /// The devices builds has seen that book memory and that no job runs in,
    /// all but <running>, each with what it books: its fixed share when it
    /// is booted, or what its processes use now.
    fn idle_devices<'b>(&'b self, running: &'b [&str]) -> impl Iterator<Item = (&'b str, u64)> {
        self.devices
            .iter()
            .filter(|device| !running.contains(&device.name.as_str()))
            .filter_map(|device| Some((device.name.as_str(), self.idle_booking(device)?)))
    }

    /// What <device> books while no job runs in it under the rule: its fixed
    /// share when it is booted, or what its processes use now. None when it
    /// books nothing.
    fn idle_booking(&self, device: &DeviceNow) -> Option<u64> {
        match self.rule.idle_device {
            IdleDevice::Measured => device.memory.map(|used| self.rule.memory_booking(used)),
            IdleDevice::Fixed(bytes) => device.booted.then_some(bytes),
        }
    }

    /// The devices the reservations there run in.
    fn running_devices(&self) -> Vec<&str> {
        self.held
            .iter()
            .filter_map(|held| held.load())
            .flat_map(|load| load.devices.iter().map(String::as_str))
            .collect()
    }

    /// Whether the memory booked with <load> fits: no reservation holds
    /// cores on the host, where a job that waited would wait while it runs
    /// nothing, or the booked memory fits in what the host can book.
    fn memory_fits(&self, load: Load) -> bool {
        !self.busy || self.booked(&[load]) <= self.memory.measured.bookable()
    }

    /// Whether the host's memory pressure is normal, which a job needs to
    /// start there: no job starts on a host whose pressure left normal, until
    /// it is normal again.
    fn pressure_normal(&self) -> bool {
        self.memory.measured.pressure == crate::host_memory::Pressure::Normal
    }

    /// Whether the host's memory pressure lets a job start: it is normal, or
    /// the job takes back cores it lent <takes_back>, whose processes run
    /// already.
    fn pressure_lets(&self, takes_back: bool) -> bool {
        takes_back || self.pressure_normal()
    }

    /// Whether the memory of <request>'s job, which runs in <devices>, fits
    /// there (`memory_fits`).
    pub(crate) fn memory_fits_with(&self, request: &Request, devices: &[String]) -> bool {
        self.pressure_lets(request.job == Job::Resumes)
            && self.memory_fits(Load {
                memory: request.memory,
                devices,
                gradle: request.things.gradle,
            })
    }

    /// Whether a job that asks for <need> and whose processes and things
    /// book <load> has room: the host has the cores it starts with
    /// unreserved (`least`) and the memory (`memory_fits`).
    fn fits(&self, need: Need, load: Load) -> bool {
        self.free >= self.least(need)
            && self.pressure_lets(need.takes_back)
            && self.memory_fits(load)
    }

    /// Whether a job that asks for <need> has room there now: `fits`, with
    /// the first device it would try (`devices_to_try`) when it uses one.
    fn has_room(&self, need: Need) -> bool {
        let device = self.device_for(need);
        self.fits(need, Load::of(need, &device))
    }

    /// Why a job that asks for <need> and did not start waits for the host:
    /// builds is <paused> for it; the first of the cores, the memory and its
    /// things that it lacks there; a job ahead that <kept> it off a host
    /// with room; else a lock that a process outside the ledger holds.
    fn why_waits(&self, need: Need, paused: bool, kept: bool) -> WaitReason {
        let things = self.waits_for(need.things);
        if paused {
            WaitReason::Paused
        } else if self.free < self.least(need) {
            WaitReason::Cores
        } else if !self.has_room(need) {
            WaitReason::Memory
        } else if things.window.is_some() {
            WaitReason::Windows
        } else if things.gradle {
            WaitReason::Gradle
        } else if things.simulator {
            WaitReason::Device
        } else if kept {
            WaitReason::Line
        } else {
            WaitReason::Lock
        }
    }

    /// What a look there finds for a job that asks for <need> and waits
    /// there for <reason>: the memory it would add to what is booked there,
    /// with the device it would take, and the memory left to book.
    fn look(&self, need: Need, reason: WaitReason) -> Look {
        let device = self.device_for(need);
        let booked = self.booked(&[]);
        let with = self.booked(&[Load::of(need, &device)]);
        Look {
            host: self.name().to_owned(),
            reason,
            // A job that takes an idle device books the device's running
            // size in place of what its processes use now, which may be more.
            adds: with.saturating_sub(booked),
            left: self.memory.measured.bookable().saturating_sub(booked),
        }
    }

    /// The devices any reservation there holds.
    fn held_devices(&self) -> Vec<&str> {
        self.held
            .iter()
            .flat_map(|held| held.named.devices.iter().map(String::as_str))
            .collect()
    }

    /// The devices a job tries there, in order: the booted ones that no
    /// reservation holds, the other ones builds knows that none holds, then
    /// a new device of each number that names none of them, from the lowest.
    pub(crate) fn devices_to_try(&self) -> impl Iterator<Item = String> + '_ {
        let held = self.held_devices();
        let free = |booted: bool| {
            self.devices
                .iter()
                .filter(move |device| {
                    device.booted == booted && !self.held_devices().contains(&device.name.as_str())
                })
                .map(|device| device.name.clone())
        };
        let new = (1..)
            .map(crate::simulator::device_name)
            .filter(move |name| {
                !held.contains(&name.as_str())
                    && !self.devices.iter().any(|device| device.name == *name)
            });
        free(true).chain(free(false)).chain(new)
    }

    /// Whether a stop of unused things holds a booted device there, which a
    /// job waits for rather than start a device of its own.
    fn stop_holds_booted(&self) -> bool {
        self.held.iter().any(|held| {
            matches!(held.uses, Use::Upkeep)
                && held.named.devices.iter().any(|name| {
                    self.devices
                        .iter()
                        .any(|device| device.name == *name && device.booted)
                })
        })
    }

    /// Whether <waiter>, a job ahead in line of a job that asks for <need>,
    /// keeps that job off the host: it waits for the host, unless it waits
    /// there only for a thing that a reservation holds and that the job does
    /// not use (`waits_for`), keeping the cores and memory it needs there
    /// with the job beside it, so that what the job takes leaves the waiter's
    /// wait as it is; or unless the job runs in the simulator on a booted
    /// device no job runs in, and the waiter waits only for memory that such
    /// devices book (`waits_for_idle_memory`). Under a rule where the line
    /// keeps no host (`Rule::line_keeps_hosts`), a waiter keeps the job off
    /// only while it has room there itself and waits for no held thing that
    /// the job does not use, so that the jobs that wake together start in
    /// line order, as a replay's line starts them, and a job that wants a
    /// held thing, such as the windows, takes it after the waiters ahead of
    /// it that want it.
    fn kept_by(&self, waiter: &Waiter, need: Need) -> bool {
        if !waiter.hosts.contains(&self.host.host) {
            return false;
        }
        if !self.rule.line_keeps_hosts {
            return self.has_room(waiter.need()) && !self.waits_for_a_thing_unused(waiter, need);
        }
        // The person's rule (decision 1219): "before shutting a simulator
        // down, we should also see if there's any work that could be run on
        // it first". A waiter that would have an idle device shut down for
        // its memory lets a simulator step run on one first.
        if need.things.simulator
            && self.idle_device_to_take().is_some()
            && self.waits_for_idle_memory(waiter.need())
        {
            return false;
        }
        if !self.waits_for_a_thing_unused(waiter, need) {
            return true;
        }
        let mut devices = self.devices_to_try();
        let waiter_device = waiter.things.simulator.then(|| devices.next()).flatten();
        let ask_device = need.things.simulator.then(|| devices.next()).flatten();
        let cores_kept = self.free.saturating_sub(self.takes(need)) >= self.least(waiter.need());
        let memory_kept = self.booked(&[
            Load {
                memory: waiter.memory,
                devices: waiter_device.as_slice(),
                gradle: waiter.things.gradle,
            },
            Load {
                memory: need.memory,
                devices: ask_device.as_slice(),
                gradle: need.things.gradle,
            },
        ]) <= self.memory.measured.bookable();
        !(cores_kept && memory_kept)
    }

    /// Whether <waiter> waits there for a thing that a reservation holds
    /// against it (`waits_for`) and that a job that asks for <need> does not
    /// use, so that the job can take what it asks for without taking what
    /// the waiter waits for.
    fn waits_for_a_thing_unused(&self, waiter: &Waiter, need: Need) -> bool {
        let waits = self.waits_for(waiter.things);
        (waits.window.is_some() && need.things.window.is_none())
            || (waits.gradle && !need.things.gradle)
            || (waits.simulator && !need.things.simulator)
    }

    /// Whether the host keeps its idle devices booted and shuts one down
    /// only for a waiting job's memory: this Mac (simulator_lock.rs
    /// `stops_idle_devices`), under a rule that shuts idle devices down
    /// (`Rule::shuts_idle_devices`).
    fn yields_idle_devices(&self) -> bool {
        self.rule.shuts_idle_devices && !crate::simulator_lock::stops_idle_devices(&self.host.host)
    }

    /// The device a job in the simulator would take there when it is a
    /// booted device that no reservation holds.
    fn idle_device_to_take(&self) -> Option<String> {
        let first = self.devices_to_try().next()?;
        self.devices
            .iter()
            .any(|device| device.name == first && device.booted)
            .then_some(first)
    }

    /// The device a job that asks for <need> would take there: the first it
    /// tries (`devices_to_try`) when it runs in the simulator.
    fn device_for(&self, need: Need) -> Option<String> {
        need.things
            .simulator
            .then(|| self.devices_to_try().next())
            .flatten()
    }

    /// The devices that a job that asks for <need> could have shut down
    /// there for its memory: the booted devices whose processes run, that no
    /// reservation holds and that the job would not take itself.
    fn idle_to_shut_down(&self, need: Need) -> Vec<&DeviceNow> {
        let own = self.device_for(need);
        let held = self.held_devices();
        self.devices
            .iter()
            .filter(|device| {
                device.booted
                    && device.memory.is_some()
                    && !held.contains(&device.name.as_str())
                    && own.as_deref() != Some(device.name.as_str())
            })
            .collect()
    }

    /// Whether a job that asks for <need> waits there only for memory that
    /// idle devices book: the host shuts its idle devices down for memory
    /// (`yields_idle_devices`), the job has the cores it starts with and
    /// none of its things is held against it (`waits_for`), its memory does
    /// not fit, and it might fit with the devices it could have shut down
    /// (`idle_to_shut_down`) gone: it would fit if they freed what the rule
    /// books for each (`idle_booking`). A shutdown frees only what the device adds to
    /// the memory in use, its compressed pages at their compressed size, and
    /// the bookable memory falls by the rest (`idle_memory`), which no
    /// reading tells apart for one device before it shuts down; so the job
    /// looks again after each shutdown, and has no device shut down only when
    /// it would not fit even with all of their footprint freed.
    fn waits_for_idle_memory(&self, need: Need) -> bool {
        if !self.yields_idle_devices()
            || self.free < self.least(need)
            || self.waits_for(need.things) != Things::default()
        {
            return false;
        }
        let device = self.device_for(need);
        let load = Load::of(need, &device);
        if self.memory_fits(load) {
            return false;
        }
        let freed: u64 = self
            .idle_to_shut_down(need)
            .iter()
            .filter_map(|device| self.idle_booking(device))
            .sum();
        freed > 0 && self.booked(&[load]).saturating_sub(freed) <= self.memory.measured.bookable()
    }

    /// Whether <waiter> runs in the simulator and would start there now on a
    /// booted device that no job runs in: the host has room for it with that
    /// device (`has_room`), none of its things is held against it
    /// (`waits_for`), and no job ahead of it in <waiting> keeps it off
    /// (`kept_by`).
    fn runs_on_an_idle_device(&self, waiter: &Waiter, waiting: &[Waiter]) -> bool {
        waiter.things.simulator
            && waiter.hosts.contains(&self.host.host)
            && self.idle_device_to_take().is_some()
            && self.has_room(waiter.need())
            && self.waits_for(waiter.things) == Things::default()
            && !waiting
                .iter()
                .filter(|ahead| ahead.order() < waiter.order())
                .any(|ahead| self.kept_by(ahead, waiter.need()))
    }

    /// The devices that the job that asks for <need> and stands at <mine> in
    /// line may shut down there to make room for itself, the one no run has
    /// used for longest first, of which it shuts down the first it can
    /// lease: those it could have shut down (`idle_to_shut_down`) when it
    /// waits only for memory that idle devices book (`waits_for_idle_memory`)
    /// and no other job of <waiting> would start on an idle device there
    /// (`runs_on_an_idle_device`); none otherwise.
    ///
    /// The person's rules for this Mac (decision 1219): "a device is never
    /// shut down for being idle"; "before shutting a device down, builds
    /// runs any waiting iOS simulator step that could use it there first";
    /// "only when no waiting step can use it does builds shut it down, and
    /// only when a waiting job cannot fit otherwise, the device idle longest
    /// first".
    fn devices_to_shut_down(&self, need: Need, mine: Order, waiting: &[Waiter]) -> Vec<&DeviceNow> {
        if !self.waits_for_idle_memory(need)
            || waiting.iter().any(|waiter| {
                waiter.order() != mine && self.runs_on_an_idle_device(waiter, waiting)
            })
        {
            return Vec::new();
        }
        let mut devices = self.idle_to_shut_down(need);
        devices.sort_by_key(|device| {
            (
                device.idle_since,
                crate::simulator::device_number(&device.name),
            )
        });
        devices
    }

    /// The things of <things> that a reservation holds there in a way that
    /// keeps a job that asks for them out: the windows, held alone or wanted
    /// alone; the Gradle lock, held by a stop of unused daemons; a booted
    /// device, held by a stop of unused devices (`stop_holds_booted`).
    pub(crate) fn waits_for(&self, things: Things) -> Things {
        let window = things.window.filter(|window| {
            self.held.iter().any(|held| {
                held.named.window.is_some_and(|holds| {
                    holds == Access::Exclusive || window.access == Access::Exclusive
                })
            })
        });
        Things {
            simulator: things.simulator && self.stop_holds_booted(),
            gradle: things.gradle
                && self
                    .held
                    .iter()
                    .any(|held| matches!(held.uses, Use::Upkeep) && held.named.gradle),
            window,
        }
    }
}

/// The lock files that processes outside the ledger hold and that a job
/// waits for, each with the flock mode the job wanted: their release changes
/// nothing in the ledger's folder.
type Unrecorded = Vec<(PathBuf, libc::c_int)>;

/// What a job got of a host's things, or what it waits for.
pub(crate) enum Taken<H> {
    All(H),
    Waits(Unrecorded),
}

/// What takes a host's things for a job the line places there: the lock
/// files on the build volume for a live job (`Locks`), the simulated hosts
/// of a replay (replay/sim.rs).
pub(crate) trait Taker {
    /// What holds the things a job got until it lets them go.
    type Holds;

    /// Takes on <now>'s host the things of <request>: the windows with its
    /// access, the Gradle daemons shared, and the first device of
    /// `HostNow::devices_to_try` that it can lease, then checks the memory
    /// and the memory pressure with that device (`HostNow::memory_fits_with`)
    /// when <memory> says so.
    fn take(
        &mut self,
        request: &Request,
        now: &HostNow,
        memory: bool,
    ) -> Result<Taken<Self::Holds>>;
}

/// Where a job goes: its host, the cores it reserves there, the things it
/// got and the running jobs it suspends (a person's job only).
pub(crate) struct Placed<H> {
    pub(crate) host: String,
    pub(crate) cores: u32,
    pub(crate) holds: H,
    pub(crate) victims: Vec<Held>,
}

/// Where a job stands in line: its priority, when it began to wait, and the
/// process and number of its record (`Waiter::order`).
pub(crate) type Order = (Priority, u128, i32, u64);

/// What a job's hosts have around them now, beside their records: the host
/// it leaves to window steps (`host_left_free`), the cores that the builds
/// that wait for an app checkout on each host will need (lane_demand.rs
/// `queued`), and whether builds is paused.
pub(crate) struct Around<'a> {
    pub(crate) left_free: Option<&'a str>,
    pub(crate) queued: &'a std::collections::BTreeMap<String, Vec<u32>>,
    pub(crate) paused: bool,
}

/// Why a job waits for a host at one look: the first of these that keeps it
/// off the host, in this order.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum WaitReason {
    /// builds is paused, and the job is not the person's.
    Paused,
    /// The host has fewer unreserved cores than the job starts with.
    Cores,
    /// The memory booked there with the job's passes what the host can book.
    Memory,
    /// A reservation holds the windows in a way that keeps the job out.
    Windows,
    /// A stop of unused Gradle daemons holds the Gradle lock.
    Gradle,
    /// A stop of unused devices holds a booted device.
    Device,
    /// The host has room for it, and a job ahead of it in line waits for the
    /// host (`HostNow::kept_by`).
    Line,
    /// A process outside the ledger holds a lock of a thing the job uses.
    Lock,
}

impl WaitReason {
    /// The word for it in the store and the replay's lines.
    pub fn word(self) -> &'static str {
        match self {
            WaitReason::Paused => "paused",
            WaitReason::Cores => "cores",
            WaitReason::Memory => "memory",
            WaitReason::Windows => "windows",
            WaitReason::Gradle => "gradle",
            WaitReason::Device => "device",
            WaitReason::Line => "line",
            WaitReason::Lock => "lock",
        }
    }

    /// The reason a word names (`word`).
    pub fn parse(word: &str) -> Option<WaitReason> {
        WaitReason::ALL
            .into_iter()
            .find(|reason| reason.word() == word)
    }

    /// Every reason, in the order `HostNow::why_waits` tries them.
    pub const ALL: [WaitReason; 8] = [
        WaitReason::Paused,
        WaitReason::Cores,
        WaitReason::Memory,
        WaitReason::Windows,
        WaitReason::Gradle,
        WaitReason::Device,
        WaitReason::Line,
        WaitReason::Lock,
    ];
}

/// What the line decides for a job now.
pub(crate) enum Decision<'n, 'a, H> {
    /// The job starts.
    Starts(Placed<H>),
    /// The job waits: for the lock files of <unrecorded>, which processes
    /// outside the ledger hold, and for room, with what this look found on
    /// each of its hosts (<looks>, in the order of `Request::hosts`).
    /// <shut_down> lists the idle devices it may have shut down to make room
    /// for itself, in the order it tries them
    /// (`HostNow::devices_to_shut_down`).
    Waits {
        unrecorded: Unrecorded,
        looks: Vec<Look>,
        shut_down: Vec<(&'n HostNow<'a>, &'n DeviceNow)>,
    },
}

/// What the line decides for the job of <request>, which stands at <mine> in
/// <ledger>'s line, given what each of its hosts has now (<now>, in the order
/// of `Request::hosts`) and <around> them, taking things with <taker>: a job
/// takes no host that a job ahead of it keeps it off (`HostNow::kept_by`),
/// and starts where `place` puts it; a person's job starts where `bump`
/// puts it, whatever the line; while builds is paused, only a person's job
/// starts. A job that waits may have an idle device shut down for its
/// memory, unless builds is paused or it is a person's job.
pub(crate) fn decide<'n, 'a, T: Taker>(
    request: &Request,
    mine: Order,
    ledger: &Ledger,
    now: &'n [HostNow<'a>],
    around: &Around,
    taker: &mut T,
) -> Result<Decision<'n, 'a, T::Holds>> {
    let need = request.need();
    let ahead: Vec<&Waiter> = ledger
        .waiting
        .iter()
        .filter(|waiter| waiter.order() < mine)
        .collect();
    let open: Vec<&HostNow> = now
        .iter()
        .filter(|now| !ahead.iter().any(|waiter| now.kept_by(waiter, need)))
        .collect();
    let chosen = if around.paused && !request.standing.person {
        Err(Vec::new())
    } else if request.standing.person {
        let hosts: Vec<&HostNow> = now.iter().collect();
        match bump(request, ledger, &hosts, around.left_free, taker)? {
            Some(placed) => placed,
            None => Err(Vec::new()),
        }
    } else {
        let wanted: HashMap<String, u32> = now
            .iter()
            .map(|now| {
                let name = &now.host.host;
                let waiting: u32 = ledger
                    .waiting
                    .iter()
                    .filter(|waiter| waiter.order() != mine && waiter.hosts.contains(name))
                    .map(|waiter| now.host.request(waiter.cores))
                    .sum();
                let builds: u32 = around
                    .queued
                    .get(name)
                    .into_iter()
                    .flatten()
                    .map(|cores| now.host.request(*cores))
                    .sum();
                (name.clone(), waiting + builds)
            })
            .collect();
        place(request, &open, &wanted, around.left_free, taker)?
    };
    Ok(match chosen {
        Ok(placed) => Decision::Starts(placed),
        Err(unrecorded) => Decision::Waits {
            unrecorded,
            looks: now
                .iter()
                .map(|host| {
                    let kept = !request.standing.person
                        && !open.iter().any(|open| std::ptr::eq(*open, host));
                    let paused = around.paused && !request.standing.person;
                    host.look(need, host.why_waits(need, paused, kept))
                })
                .collect(),
            shut_down: if around.paused || request.standing.person {
                Vec::new()
            } else {
                open.iter()
                    .flat_map(|now| {
                        now.devices_to_shut_down(need, mine, &ledger.waiting)
                            .into_iter()
                            .map(move |device| (*now, device))
                    })
                    .collect()
            },
        },
    })
}

/// The lock files of the build volume, which a live job takes its things
/// with, named for the job <what>.
struct Locks<'p> {
    places: &'p Places,
    what: &'p str,
}

impl Taker for Locks<'_> {
    type Holds = Holds;

    /// Each lock passes to the job's processes, but the Gradle lock, which
    /// frees when the job's own process ends. A lock that a process outside
    /// the ledger holds is one the job waits for.
    fn take(&mut self, request: &Request, now: &HostNow, memory: bool) -> Result<Taken<Holds>> {
        let (places, what) = (self.places, self.what);
        let host = now.host.host.as_str();
        let mut holds = Holds::default();
        let mut unrecorded = Vec::new();
        if let Some(WindowUse { access, .. }) = request.things.window {
            let file = places.app_window_lock_file(host);
            match crate::host_lock::try_hold(
                &file,
                what,
                (access, crate::host_lock::Descriptor::Inherited),
            )? {
                Ok(held) => holds.window = Some(held),
                Err(_) => {
                    if !now.held.iter().any(|held| held.named.window.is_some()) {
                        unrecorded.push((file, access.mode()));
                    }
                    return Ok(Taken::Waits(unrecorded));
                }
            }
        }
        if request.things.gradle {
            let file = places.app_gradle_lock_file(host);
            match crate::host_lock::try_hold(
                &file,
                what,
                (Access::Shared, crate::host_lock::Descriptor::Closed),
            )? {
                Ok(held) => holds.gradle = Some(held),
                Err(_) => {
                    if !now
                        .held
                        .iter()
                        .any(|held| matches!(held.uses, Use::Upkeep) && held.named.gradle)
                    {
                        unrecorded.push((file, libc::LOCK_SH));
                    }
                    return Ok(Taken::Waits(unrecorded));
                }
            }
        }
        if request.things.simulator {
            if now.stop_holds_booted() {
                return Ok(Taken::Waits(unrecorded));
            }
            for device in now.devices_to_try() {
                match crate::simulator_lock::try_take(
                    places,
                    host,
                    &device,
                    what,
                    crate::simulator_lock::LeaseFor::Run,
                )? {
                    Ok(lease) => {
                        holds.devices.push(lease);
                        break;
                    }
                    // A process outside the ledger leases it, such as a test run
                    // whose builds process ended.
                    Err(_) => unrecorded
                        .push((places.app_simulator_lock_file(host, &device), libc::LOCK_EX)),
                }
            }
        }
        let devices: Vec<String> = holds
            .devices
            .iter()
            .map(crate::simulator_lock::Lease::device)
            .collect();
        if memory && !now.memory_fits_with(request, &devices) {
            return Ok(Taken::Waits(unrecorded));
        }
        Ok(Taken::All(holds))
    }
}

/// Where <request> goes, out of <hosts> that no job ahead in line keeps it
/// off, and what it got there: the host, the cores reserved on it and its
/// things. A host has room when it has the cores the job starts with
/// unreserved and the memory for the job (`HostNow::fits`), and the job
/// reserves those cores. The job
/// tries the preferred host first when it has room for the whole request,
/// then the hosts with room by the room the rule's placement counts
/// (`HostNow::room`), the most first (the first in the order of the hosts on
/// a tie), and goes to the first whose
/// things <taker> gets (`Taker::take`), with the cores `start_cores` gives it
/// beside the <wanted> cores of each host. It tries <left_free>, the host it
/// leaves to window steps (`host_left_free`), after every other. Else the lock
/// files of the things it waits for that processes outside the ledger hold.
fn place<T: Taker>(
    request: &Request,
    hosts: &[&HostNow],
    wanted: &HashMap<String, u32>,
    left_free: Option<&str>,
    taker: &mut T,
) -> Result<std::result::Result<Placed<T::Holds>, Unrecorded>> {
    let need = request.need();
    let mut fitting: Vec<&HostNow> = hosts
        .iter()
        .copied()
        .filter(|now| now.has_room(need))
        .collect();
    let whole = |now: &HostNow| {
        Some(now.host.host.as_str()) == request.preferred
            && now.free >= now.host.request(request.cores())
    };
    // A stable sort keeps the order of the hosts on a tie.
    let off = |now: &HostNow| {
        now.rule.cargo_off_this_mac
            && request.job == Job::Cargo
            && now.host.host == crate::host::LOCAL
    };
    fitting.sort_by_key(|now| {
        (
            left_free == Some(now.host.host.as_str()),
            off(now),
            // A cargo run that goes off this Mac goes there whichever host
            // is warm.
            !(whole(now) || now.rule.cargo_off_this_mac && request.job == Job::Cargo),
            std::cmp::Reverse(now.room(request)),
        )
    });
    let mut unrecorded = Vec::new();
    for now in fitting {
        match taker.take(request, now, true)? {
            Taken::All(holds) => {
                return Ok(Ok(Placed {
                    host: now.host.host.clone(),
                    cores: start_cores(now, request, wanted[&now.host.host]),
                    holds,
                    victims: Vec::new(),
                }));
            }
            Taken::Waits(files) => unrecorded.extend(files),
        }
    }
    Ok(Err(unrecorded))
}

/// The cores <request> reserves on <now>'s host, which has room for it: what
/// it takes there (`HostNow::takes`), and, for a job whose recorded runs kept
/// more busy (`Request::busy_at_most`), the unreserved cores past those and
/// the <wanted> cores that the other waiting jobs and the builds that wait for
/// an app checkout will need there, up to that many. A job that comes later
/// waits for its cores as any job does: no running job shrinks.
fn start_cores(now: &HostNow, request: &Request, wanted: u32) -> u32 {
    let asked = now.takes(request.need());
    let Some(most) = request.busy_at_most else {
        return asked;
    };
    let spare = now.free.saturating_sub(asked).saturating_sub(wanted);
    asked + spare.min(most.saturating_sub(asked))
}

/// Where a person's <request> goes, and which running jobs it suspends to
/// start there at once, whatever the memory: for each of <hosts>, the jobs
/// that free the cores the job's booking lacks (`fewest`), and the host that
/// needs the fewest of them, one other than <left_free> (`host_left_free`),
/// the preferred one, then the one with the most free cores. The job reserves
/// the cores it asks for, or the host's cores with
/// the suspended jobs' counted as free when they are fewer. It gets the
/// host's things as any job does (`Taker::take`), and when it cannot, it
/// suspends no job and waits for them: the lock files of the things that
/// processes outside the ledger hold. None when no host has the cores the
/// other jobs could free.
fn bump<T: Taker>(
    request: &Request,
    ledger: &Ledger,
    hosts: &[&HostNow],
    left_free: Option<&str>,
    taker: &mut T,
) -> Result<Option<std::result::Result<Placed<T::Holds>, Unrecorded>>> {
    type Key = (usize, bool, bool, std::cmp::Reverse<u32>);
    let mut best: Option<(&HostNow, Vec<&Held>, Key)> = None;
    for now in hosts {
        let want = now.host.request(request.cores());
        let deficit = want.saturating_sub(now.free);
        let victims = if deficit == 0 {
            Vec::new()
        } else {
            match fewest(ledger, &now.host.host, deficit) {
                Some(victims) => victims,
                None => continue,
            }
        };
        let key = (
            victims.len(),
            left_free == Some(now.host.host.as_str()),
            Some(now.host.host.as_str()) != request.preferred,
            std::cmp::Reverse(now.free),
        );
        if best.as_ref().is_none_or(|(_, _, at)| key < *at) {
            best = Some((now, victims, key));
        }
    }
    let Some((now, victims, _)) = best else {
        return Ok(None);
    };
    let gained: u32 = victims.iter().map(|held| held.reserves()).sum();
    let cores = now.host.request(request.cores()).min(now.free + gained);
    Ok(Some(match taker.take(request, now, false)? {
        Taken::All(holds) => Ok(Placed {
            host: now.host.host.clone(),
            cores,
            holds,
            victims: victims.into_iter().cloned().collect(),
        }),
        Taken::Waits(files) => Err(files),
    }))
}

/// The fewest running jobs on <host> whose cores cover <deficit>, among those
/// of another priority than the person's that no job suspended already, and
/// of the sets of that size the one of the lowest priority and newest jobs:
/// each job in that order joins the set when the set can still reach
/// <deficit>. None when all of them together fall short.
fn fewest<'a>(ledger: &'a Ledger, host: &str, deficit: u32) -> Option<Vec<&'a Held>> {
    let mut candidates: Vec<&Held> = ledger
        .reserved
        .iter()
        .filter(|held| {
            held.host == host
                && held.reserves() > 0
                && held.standing.priority != Priority::Person
                && held.suspension.is_none()
        })
        .collect();
    candidates.sort_by_key(|held| {
        (
            std::cmp::Reverse(held.standing.priority),
            std::cmp::Reverse(held.started),
        )
    });
    let mut sizes: Vec<u32> = candidates.iter().map(|held| held.reserves()).collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    let (mut count, mut covered) = (0, 0);
    for size in &sizes {
        if covered >= deficit {
            break;
        }
        covered += size;
        count += 1;
    }
    if covered < deficit {
        return None;
    }
    let mut chosen: Vec<&Held> = Vec::new();
    let mut have = 0;
    for (at, held) in candidates.iter().enumerate() {
        if chosen.len() == count {
            break;
        }
        let mut later: Vec<u32> = candidates[at + 1..]
            .iter()
            .map(|held| held.reserves())
            .collect();
        later.sort_unstable_by(|a, b| b.cmp(a));
        let still = count - chosen.len() - 1;
        let reach = have + held.reserves() + later.iter().take(still).sum::<u32>();
        if reach >= deficit {
            chosen.push(held);
            have += held.reserves();
        }
    }
    Some(chosen)
}

/// How long a person's job waits for the jobs it suspended to stop their
/// commands before it fails, which drops its reservation and so lets them go
/// on.
const STOP_WITHIN: Duration = Duration::from_secs(30);

/// Waits until each of the <victims> that the person's job whose reservation
/// has the id <me> suspended has said that its commands stand still, or has
/// ended. Returns false when <stopped> says a takeover stopped this build
/// meanwhile. Fails when a job has not stopped within `STOP_WITHIN`.
fn await_stopped(
    dir: &Path,
    what: &str,
    me: &str,
    victims: &[Held],
    (within, stopped): (Duration, &dyn Fn() -> bool),
) -> Result<bool> {
    let deadline = Instant::now() + within;
    loop {
        let change = crate::lock_wake::Change::start(dir)?;
        let mut waiting: Vec<&Held> = Vec::new();
        for victim in victims {
            if !crate::procs::runs(victim.pid) {
                continue;
            }
            let record = dir.join(format!("reserved.{}", victim.id));
            let text = match std::fs::read_to_string(&record) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => fail!("reading {}: {error}", record.display()),
            };
            if suspension_in(&text, &record)? != Some(Suspension::Stopped { by: me.to_string() }) {
                waiting.push(victim);
            }
        }
        if waiting.is_empty() {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            fail!(
                "{} did not stop within {}s, so {what} did not start; its reservation ended, and the jobs it suspended go on",
                waiting
                    .iter()
                    .map(|held| held.what.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                within.as_secs_f32(),
            );
        }
        let exits: Vec<i32> = waiting.iter().map(|held| held.pid).collect();
        if !change.wait(&exits, "jobs to stand still", stopped, Some(deadline))? {
            return Ok(false);
        }
    }
}

/// The suspension that the text of the record <path> says, as the record
/// holds it.
fn suspension_in(text: &str, path: &Path) -> Result<Option<Suspension>> {
    let last = text
        .trim_end_matches('\n')
        .rsplit('\t')
        .next()
        .unwrap_or("");
    match Suspension::parse(last) {
        Some(suspension) => Ok(suspension),
        None => fail!("{} is not a reservation: {text:?}", path.display()),
    }
}

/// The record text <text> with <suspension> in place of its own.
fn with_suspension(text: &str, suspension: &Option<Suspension>, path: &Path) -> Result<String> {
    let body = text.trim_end_matches('\n');
    match body.rfind('\t') {
        Some(at) => Ok(format!(
            "{}\t{}\n",
            &body[..at],
            Suspension::text(suspension)
        )),
        None => fail!("{} is not a reservation: {text:?}", path.display()),
    }
}

/// Whether the job whose reservation has the id <by> still runs: its record
/// is in the ledger and its process exists.
fn suspender_runs(dir: &Path, by: &str) -> bool {
    dir.join(format!("reserved.{by}")).exists()
        && by
            .split('.')
            .next()
            .and_then(|pid| pid.parse().ok())
            .is_some_and(crate::procs::runs)
}

/// What a job's own process needs to stop and continue its commands.
struct Watch {
    dir: PathBuf,
    path: PathBuf,
    id: String,
    stopper: Arc<dyn Stopper>,
    suspended: Arc<Suspended>,
    ending: Arc<AtomicBool>,
    what: String,
}

impl Watch {
    /// The suspension of this job's record whose job still runs.
    fn marked(&self) -> Result<Option<Suspension>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => fail!("reading {}: {error}", self.path.display()),
        };
        Ok(suspension_in(&text, &self.path)?
            .filter(|suspension| suspender_runs(&self.dir, suspension.by())))
    }

    /// Replaces the suspension of the record with what <change> makes of it,
    /// under the ledger's lock. A record that is gone stays gone.
    fn rewrite(
        &self,
        change: impl Fn(Option<Suspension>, bool) -> Option<Option<Suspension>>,
    ) -> Result<()> {
        let _lock = lock_dir(&self.dir)?;
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => fail!("reading {}: {error}", self.path.display()),
        };
        let current = suspension_in(&text, &self.path)?;
        let runs = current
            .as_ref()
            .is_some_and(|suspension| suspender_runs(&self.dir, suspension.by()));
        if let Some(next) = change(current, runs) {
            crate::whole_file::write(&self.path, with_suspension(&text, &next, &self.path)?)?;
        }
        Ok(())
    }

    /// Says that this job's commands stand still for the job <by>.
    fn say_stopped(&self, by: &str) -> Result<()> {
        self.rewrite(|current, runs| match current {
            Some(suspension) if runs && suspension.by() == by => {
                Some(Some(Suspension::Stopped { by: by.to_string() }))
            }
            _ => None,
        })
    }

    /// Clears a suspension whose job is gone.
    fn clear(&self) -> Result<()> {
        self.rewrite(|current, runs| (current.is_some() && !runs).then_some(None))
    }

    /// Closes the job's gate (`Suspended`) when a running job marked it and
    /// says so in the record, and continues the job's processes and opens the
    /// gate when no running job has: each time the ledger changes, or a job
    /// that marked this one exits. Ends when the job does, continuing what
    /// it left stopped, and reports a failure after it has done so.
    fn run(&self) -> Result<()> {
        let closed = AtomicBool::new(false);
        let ran = self.watch(&closed);
        if closed.load(Ordering::SeqCst) {
            self.suspended.go_on();
            let continued = self.stopper.signal(&self.id, Action::Continue);
            return match (ran, continued) {
                (Err(error), Err(also)) => fail!(
                    "{}; and the commands of {} stay stopped: {}",
                    error.text(),
                    self.what,
                    also.text()
                ),
                (ran, Ok(())) => ran,
                (Ok(()), Err(also)) => Err(also),
            };
        }
        ran
    }

    /// The loop of `run`, which says in <closed> whether it left the gate
    /// closed.
    fn watch(&self, closed: &AtomicBool) -> Result<()> {
        let ending = || self.ending.load(Ordering::SeqCst);
        loop {
            let change = crate::lock_wake::Change::start(&self.dir)?;
            let asked = self.marked()?;
            if ending() {
                return Ok(());
            }
            let is_closed = closed.load(Ordering::SeqCst);
            match (&asked, is_closed) {
                (Some(suspension), false) => {
                    closed.store(true, Ordering::SeqCst);
                    self.suspended.stop();
                    self.say_stopped(suspension.by())?;
                }
                (Some(Suspension::Asked { by }), true) => self.say_stopped(by)?,
                (None, true) => {
                    self.stopper.signal(&self.id, Action::Continue)?;
                    closed.store(false, Ordering::SeqCst);
                    self.suspended.go_on();
                    self.clear()?;
                }
                (Some(Suspension::Stopped { .. }), true) | (None, false) => {}
            }
            let exits: Vec<i32> = asked
                .iter()
                .filter_map(|suspension| suspension.by().split('.').next()?.parse().ok())
                .collect();
            if !change.wait(&exits, &self.what, &ending, None)? {
                return Ok(());
            }
        }
    }
}

impl Reservation {
    /// The reservation of <held>, whose record is <path> in the ledger's
    /// folder <dir>, with the locks of its things (<holds>), which its job
    /// asked for at <asked> (nanoseconds since 1970), and its watcher on the
    /// thread that stops and continues its commands with <stopper>.
    fn start(
        dir: &Path,
        path: PathBuf,
        (held, holds, asked, waits): (&Held, Holds, u128, Vec<Waited>),
        stopper: Arc<dyn Stopper>,
        what: &str,
    ) -> Reservation {
        // The person's own jobs keep the priority they have.
        let lowered = held.standing.priority != Priority::Person;
        if lowered {
            lower_priority();
        }
        let suspended = Arc::new(Suspended::default());
        let ending = Arc::new(AtomicBool::new(false));
        let watch = Watch {
            dir: dir.to_path_buf(),
            path: path.clone(),
            id: held.id.clone(),
            stopper,
            suspended: suspended.clone(),
            ending: ending.clone(),
            what: what.to_string(),
        };
        let watcher = std::thread::spawn(move || {
            // A stop signal ends the job and its watcher together, which
            // needs no word.
            if let Err(error) = watch.run()
                && crate::lock::refuse_when_stopped("watched").is_ok()
            {
                note(format!(
                    "builds stopped watching whether {} stands still: {}",
                    watch.what,
                    error.text()
                ));
            }
        });
        Reservation {
            path,
            host: held.host.clone(),
            grant: Grant {
                asked_ms: millis(asked),
                granted_ms: millis(held.started),
                tools: held.cores,
            },
            waits,
            holds,
            lowered,
            suspended,
            ending,
            watcher: Some(watcher),
        }
    }
}

/// The memory of each host of <ask> now, read on all of them at once.
fn read_memories(ask: &Ask) -> Result<HashMap<String, HostMemory>> {
    crate::checkout::parallel_map(ask.request.hosts, |host| {
        (ask.memory_of)(&host.host).map(|memory| (host.host.clone(), memory))
    })
    .into_iter()
    .collect()
}

/// Joins the line, waits until a host of <ask> has room and its things, and
/// returns the reservation. <say> says that the job waits, at first and
/// again each minute. Returns None when <stopped> says a takeover stopped
/// this build while it waited. A stop signal fails the wait, and so does a
/// host whose memory cannot be read.
pub fn reserve(
    places: &Places,
    ask: &Ask,
    say: &dyn Fn(String),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Reservation>> {
    reserve_stopping_within(
        places,
        ask,
        say,
        (stopped, STOP_WITHIN),
        New {
            joined: crate::job_claim::now_nanos(),
        },
    )
}

/// What a job takes once the line gives it room on a host: a reservation of
/// its own (`New`), or the cores its job gave back (`Back`).
trait Claim {
    /// What the job has once it takes it.
    type Got;

    /// When the job began to wait, in nanoseconds since 1970, which places it
    /// in line.
    fn joined(&self) -> u128;

    /// The id of the reservation the job holds once it has room, which marks
    /// the jobs it suspends.
    fn id(&self, pid: u32, number: u64) -> String;

    /// Whether the job waits while builds is paused: a job that runs already
    /// finishes.
    fn waits_out_pause(&self) -> bool;

    /// What the job has already in <ledger>, with no room of its own.
    fn had(&self, ledger: &Ledger) -> Option<Self::Got>;

    /// The cores the job asks for in <ledger>, out of the <asked> ones.
    fn asks(&self, ledger: &Ledger, asked: &Booking) -> Booking;

    /// Writes the job's record to the ledger's folder <dir>, whose lock the
    /// caller holds, once <ledger> has room for it: the reservation <id> of
    /// <cores> of <host> with the locks of its things (<holds>), after it
    /// waited <waits> in line.
    fn start(
        &mut self,
        at: (&Path, &Ledger),
        placed: (&str, &str, u32, Holds),
        ask: &Ask,
        waits: Vec<Waited>,
    ) -> Result<Self::Got>;
}

/// A job that asks for a reservation of its own, which began to wait at
/// <joined>.
struct New {
    joined: u128,
}

impl Claim for New {
    type Got = Reservation;

    fn joined(&self) -> u128 {
        self.joined
    }

    fn id(&self, pid: u32, number: u64) -> String {
        format!("{pid}.{number}")
    }

    fn waits_out_pause(&self) -> bool {
        true
    }

    fn had(&self, _: &Ledger) -> Option<Reservation> {
        None
    }

    fn asks(&self, _: &Ledger, asked: &Booking) -> Booking {
        asked.clone()
    }

    fn start(
        &mut self,
        (dir, _): (&Path, &Ledger),
        (id, host, cores, holds): (&str, &str, u32, Holds),
        ask: &Ask,
        waits: Vec<Waited>,
    ) -> Result<Reservation> {
        let request = &ask.request;
        let path = dir.join(format!("reserved.{id}"));
        let held = Held {
            pid: std::process::id() as i32,
            id: id.to_string(),
            host: host.to_string(),
            cores,
            uses: Use::Run {
                memory: request.memory,
            },
            named: holds.named(request.things.window.map(|window| window.access)),
            what: ask.what.to_string(),
            worktree: ask.worktree.map(str::to_string),
            from: request.booking.from.clone(),
            standing: request.standing,
            started: crate::job_claim::now_nanos(),
            lent: Vec::new(),
            back: Vec::new(),
            suspension: None,
        };
        crate::whole_file::write(&path, held.record())?;
        Ok(Reservation::start(
            dir,
            path,
            (&held, holds, self.joined, waits),
            (ask.stopper)(host),
            ask.what,
        ))
    }
}

/// A process of the job whose reservation has the id <id>, which gave the
/// job's cores back (`lend`) and takes them back. It stands in line where
/// the job stood when its reservation started (<started>), ahead of every
/// job that asked after that.
struct Back {
    id: String,
    started: u128,
}

impl Claim for Back {
    type Got = ();

    fn joined(&self) -> u128 {
        self.started
    }

    fn id(&self, _: u32, _: u64) -> String {
        self.id.clone()
    }

    fn waits_out_pause(&self) -> bool {
        false
    }

    /// The job has its cores when another of its processes took them back,
    /// and needs none once its reservation has ended.
    fn had(&self, ledger: &Ledger) -> Option<()> {
        match ledger.reserved.iter().find(|held| held.id == self.id) {
            Some(held) if !held.lent.is_empty() => None,
            _ => Some(()),
        }
    }

    /// The cores that the jobs this person's job suspended do not hold for
    /// it, since they count theirs while it lends its own
    /// (`Ledger::reserved_on`): all of them for a job that suspended none.
    fn asks(&self, ledger: &Ledger, asked: &Booking) -> Booking {
        Booking {
            cores: asked.cores.saturating_sub(ledger.covered_for(&self.id)),
            from: asked.from.clone(),
        }
    }

    fn start(
        &mut self,
        (dir, ledger): (&Path, &Ledger),
        _: (&str, &str, u32, Holds),
        _: &Ask,
        waits: Vec<Waited>,
    ) -> Result<()> {
        let held = ledger
            .reserved
            .iter()
            .find(|held| held.id == self.id)
            .expect("`had` found the job's reservation in this ledger");
        let back = Held {
            lent: Vec::new(),
            back: added(held.back.clone(), waits),
            ..held.clone()
        };
        crate::whole_file::write(&dir.join(format!("reserved.{}", self.id)), back.record())
    }
}

/// The host of <ask> that its job leaves to window steps now
/// (`host_left_free`), read from the ledger with the ledger unlocked, since
/// the answer comes over ssh. None for a job that leaves no host to them.
fn host_left_free_now<'a>(places: &Places, ask: &Ask<'a>) -> Result<Option<&'a str>> {
    let Some(shows_windows_alone) = ask.shows_windows_alone else {
        return Ok(None);
    };
    host_left_free(ask.request.hosts, &read(places)?, shows_windows_alone)
}

/// The host of <hosts> that a job leaves to window steps under <ledger>: one
/// that a job that opens windows waits for and that alone can show windows
/// (<shows_windows_alone>, `Ask::shows_windows_alone`). Asks no host about
/// its windows while no such job waits.
pub(crate) fn host_left_free<'h>(
    hosts: &'h [Capacity],
    ledger: &Ledger,
    shows_windows_alone: ShowsWindowsAlone,
) -> Result<Option<&'h str>> {
    for capacity in hosts {
        for draws in ledger.window_draws_waiting_for(&capacity.host) {
            if shows_windows_alone(&capacity.host, draws)? {
                return Ok(Some(&capacity.host));
            }
        }
    }
    Ok(None)
}

/// `reserve` for the job that <claim> says what it takes, giving up on a
/// suspended job that has not stopped within <stop_within>.
fn reserve_stopping_within<C: Claim>(
    places: &Places,
    ask: &Ask,
    say: &dyn Fn(String),
    (stopped, stop_within): (&dyn Fn() -> bool, Duration),
    mut claim: C,
) -> Result<Option<C::Got>> {
    let request = &ask.request;
    if request.hosts.is_empty() {
        fail!("no host can take {}", ask.what);
    }
    let (dir, lock) = open(places)?;
    drop(lock);
    let pid = std::process::id();
    let number = MADE.fetch_add(1, Ordering::SeqCst);
    let joined = claim.joined();
    let waiting = dir.join(format!("waiting.{joined:040}.{pid}.{number}"));
    let hosts: Vec<&str> = request
        .hosts
        .iter()
        .map(|host| host.host.as_str())
        .collect();
    let flag = |on: bool| if on { "1" } else { "0" };
    // Deleted unless the job takes its reservation: a failure on the way
    // leaves no file of a job that waits for nothing.
    let mut pending = Waiting::write(
        waiting,
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t",
            request.standing.priority.word(),
            request.job.word(),
            request.cores(),
            request.memory,
            flag(request.things.simulator),
            flag(request.things.gradle),
            window_word(request.things.window),
            field(ask.what),
            field(ask.worktree.unwrap_or("")),
            hosts.join(",")
        ),
    )?;
    let mut said: Option<i64> = None;
    // Whether the last line said that builds is paused.
    let mut said_paused = false;
    // The watch starts before the ledger is first read, so a change made
    // after any reading wakes the next wait, and a lock that a pass watches
    // keeps its one watching thread through the later passes.
    let change = crate::lock_wake::Change::start(&dir)?;
    // The devices passed over for a holder outside the ledger that the wait
    // has noted (`hold_to_shut_down`).
    let mut noted_leases = std::collections::BTreeSet::new();
    let mut clock = WaitClock::default();
    loop {
        let rule = ask.rule;
        let memories = read_memories(ask)?;
        let alone = host_left_free_now(places, ask)?;
        // Read for a job that may book more than it asks for alone.
        let queued = match request.busy_at_most {
            Some(_) => crate::lane_demand::queued(places)?,
            None => std::collections::BTreeMap::new(),
        };
        let exits: Vec<i32>;
        let unrecorded: Unrecorded;
        let booked: Option<(C::Got, Vec<Held>, String)>;
        // The device the job has shut down, held while it shuts down.
        let mut shutting: Option<(Reservation, ShutDown)> = None;
        {
            let lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
            let ledger = read_locked(&dir, &lock)?;
            if let Some(got) = claim.had(&ledger) {
                return Ok(Some(got));
            }
            let booking = claim.asks(&ledger, request.booking);
            let request = &Request {
                booking: &booking,
                ..*request
            };
            // The window job may have started since `host_left_free` read.
            let left_free = alone.filter(|host| !ledger.window_draws_waiting_for(host).is_empty());
            let mine = (request.standing.priority, joined, pid as i32, number);
            let ahead = ledger
                .waiting
                .iter()
                .filter(|waiter| waiter.order() < mine)
                .count();
            let mut now = Vec::new();
            for host in request.hosts {
                let memory = memories
                    .get(&host.host)
                    .expect("`read_memories` reads every host of the ask")
                    .clone();
                now.push(HostNow::of(places, host, &ledger, memory, rule)?);
            }
            // Read under the ledger's lock, which `pause::set` takes too, so
            // a job that waits in line when builds is paused books nothing.
            // A person's job runs through the pause, and so does a job that
            // takes back the cores it gave back.
            let paused = match claim.waits_out_pause() {
                true => crate::pause::read(places)?,
                false => None,
            };
            let decision = decide(
                request,
                mine,
                &ledger,
                &now,
                &Around {
                    left_free,
                    queued: &queued,
                    paused: paused.is_some(),
                },
                &mut Locks {
                    places,
                    what: ask.what,
                },
            )?;
            let looked_ms = millis(crate::job_claim::now_nanos());
            match decision {
                Decision::Starts(Placed {
                    host,
                    cores,
                    holds,
                    victims,
                }) => {
                    let id = claim.id(pid, number);
                    // The suspended jobs first: a failure on the way leaves
                    // marks that name no reservation, which count for nothing.
                    for victim in &victims {
                        let marked = Held {
                            suspension: Some(Suspension::Asked { by: id.clone() }),
                            ..victim.clone()
                        };
                        crate::whole_file::write(
                            &dir.join(format!("reserved.{}", victim.id)),
                            marked.record(),
                        )?;
                    }
                    clock.look(looked_ms, &[]);
                    let got = claim.start(
                        (&dir, &ledger),
                        (&id, &host, cores, holds),
                        ask,
                        std::mem::take(&mut clock).waits(),
                    )?;
                    booked = Some((got, victims, id));
                    exits = Vec::new();
                    unrecorded = Vec::new();
                }
                Decision::Waits {
                    unrecorded: files,
                    looks,
                    shut_down,
                } => {
                    clock.look(looked_ms, &looks);
                    pending.rewrite(looks)?;
                    shutting = hold_to_shut_down(places, &dir, ask, &shut_down, &mut noted_leases)?;
                    let now_seconds = crate::job_claim::now_nanos() as i64 / 1_000_000_000;
                    if shutting.is_none()
                        && (said.is_none_or(|at| now_seconds - at >= SAY_EVERY_SECONDS)
                            || paused.is_some() != said_paused)
                    {
                        said = Some(now_seconds);
                        said_paused = paused.is_some();
                        if let Some(pause) = &paused {
                            say(format!("{}: {}", ask.what, pause.line()));
                        } else {
                            say(format!(
                                "{}: {} ahead in line, and no host has room for it and the things it uses ({}; it books {} of memory{})",
                                ask.what,
                                ahead,
                                describe(
                                    &ledger,
                                    rule,
                                    &now.iter().map(Shown::of).collect::<Vec<_>>()
                                ),
                                crate::text::human_bytes(rule.job_booking(request.memory)),
                                things_words(request.things)
                            ));
                        }
                    }
                    booked = None;
                    exits = ledger.reserved.iter().map(|held| held.pid).collect();
                    unrecorded = files;
                }
            }
        }
        if let Some((hold, shut)) = shutting {
            // The hold keeps every job off the device while it shuts down,
            // and its end wakes the jobs that wait.
            (ask.shut_down)(&shut).map_err(|error| {
                crate::fail::Fail::Message(format!(
                    "{} could not shut down {}'s idle simulator device {} to make room for itself: {}",
                    ask.what,
                    shut.host,
                    shut.device,
                    error.text()
                ))
            })?;
            drop(hold);
            continue;
        }
        if let Some((got, victims, id)) = booked {
            drop(pending);
            // The job starts once each job it suspended stands still.
            if !await_stopped(&dir, ask.what, &id, &victims, (stop_within, stopped))? {
                return Ok(None);
            }
            // Each marked job starts no command now, so one stop of its
            // processes leaves none running. A failure ends the reservation,
            // which lets the marked jobs go on.
            for victim in victims
                .iter()
                .filter(|victim| crate::procs::runs(victim.pid))
            {
                if let Err(error) = (ask.stopper)(&victim.host).signal(&victim.id, Action::Stop) {
                    fail!("{} could not be stopped: {}", victim.what, error.text());
                }
            }
            return Ok(Some(got));
        }
        for (file, mode) in &unrecorded {
            change.watch_lock(file, *mode)?;
        }
        if !change.wait(&exits, ask.what, stopped, None)? {
            return Ok(None);
        }
    }
}

/// The device that <ask>'s job shuts down to make room for itself: the
/// first of <candidates> (`Decision::Waits`) it can lease, held by a
/// reservation of `Use::Upkeep` in the ledger of <dir>, whose lock the caller
/// holds, so that no job takes it meanwhile. None when it shuts none down.
/// The job passes over a device that a process outside the ledger leases,
/// such as a test run whose builds process ended, since that process uses
/// it, and notes it once for each holder: <noted> keeps the holders the job's
/// wait has noted, by host and device.
fn hold_to_shut_down(
    places: &Places,
    dir: &Path,
    ask: &Ask,
    candidates: &[(&HostNow, &DeviceNow)],
    noted: &mut std::collections::BTreeSet<(String, String, String)>,
) -> Result<Option<(Reservation, ShutDown)>> {
    let what = format!("{}'s shutdown of an idle simulator device", ask.what);
    let found = candidates.iter().find_map(|(now, device)| {
        match crate::simulator_lock::try_take(
            places,
            &now.host.host,
            &device.name,
            &what,
            crate::simulator_lock::LeaseFor::Look,
        ) {
            Ok(Ok(lease)) => Some(Ok((*now, *device, lease))),
            Ok(Err(holder)) => {
                let message = format!(
                    "{}: {}'s idle simulator device {} is not shut down to make room, since {holder} leases it outside builds' record",
                    ask.what, now.host.host, device.name
                );
                if noted.insert((now.host.host.clone(), device.name.clone(), holder)) {
                    note(message);
                }
                None
            }
            Err(error) => Some(Err(error)),
        }
    });
    let Some(found) = found else {
        return Ok(None);
    };
    let (now, device, lease) = found?;
    let hold = upkeep_hold(
        dir,
        &now.host.host,
        &what,
        Holds {
            devices: vec![lease],
            ..Holds::default()
        },
    )?;
    let idle = match device
        .idle_since
        .map(|at| at.duration_since(std::time::UNIX_EPOCH))
    {
        Some(Ok(since)) => format!(
            "it has been idle longest: no run has used it since {}",
            crate::text::local_second(since.as_secs() as i64)
        ),
        Some(Err(_)) => format!(
            "it has been idle longest: its lease file {} gives a last use before 1970",
            places
                .app_simulator_lock_file(&now.host.host, &device.name)
                .display()
        ),
        None => "no run has leased it".to_string(),
    };
    let bookable = now.memory.measured.bookable();
    let why = format!(
        "the job waits for memory: it books {}, {} has {} of its {} of bookable memory unbooked, no waiting simulator step can run on {}, and {idle}",
        crate::text::human_bytes(now.rule.job_booking(ask.request.memory)),
        now.host.host,
        crate::text::human_bytes(bookable.saturating_sub(now.booked(&[]))),
        crate::text::human_bytes(bookable),
        device.name,
    );
    Ok(Some((
        hold,
        ShutDown {
            host: now.host.host.clone(),
            device: device.name.clone(),
            by: ask.what.to_string(),
            why,
        },
    )))
}

/// The words after a job's memory that name the things it uses: ", and a
/// simulator device, the Gradle daemons and the windows".
fn things_words(things: Things) -> String {
    let named: Vec<String> = [
        things.simulator.then_some("a simulator device"),
        things.gradle.then_some("the Gradle daemons"),
        things.window.map(|window| match window.access {
            Access::Shared => "the windows, shared",
            Access::Exclusive => "the windows alone",
        }),
    ]
    .into_iter()
    .flatten()
    .map(str::to_string)
    .collect();
    if named.is_empty() {
        String::new()
    } else {
        format!(", and uses {}", crate::text::and_list(&named))
    }
}

/// Why `hold_free` left one of the devices it looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Left {
    /// A reservation holds it: what its job runs.
    Reserved(String),
    /// A process outside the ledger leases it, such as a run whose builds
    /// process ended while the processes it started still run.
    Leased,
}

/// What `hold_free` holds, and what it found.
pub struct Upkeep {
    /// The reservation that holds the free things.
    pub hold: Reservation,
    /// Each device it left, with why.
    pub left: Vec<(String, Left)>,
    /// How many simulator jobs wait for the host.
    pub device_waiters: usize,
}

/// Holds the things of <host> that <what>, the builds daemon's stop of unused
/// devices and daemons or setup's move of a device, looks at, when no job
/// holds them: each of the <devices> that no reservation holds and no other
/// process leases, and the Gradle lock exclusively when <gradle> says so,
/// but not while a job uses the daemons or waits for them. The reservation,
/// of `Use::Upkeep`, names what it holds, books nothing, and lets each lock
/// go as it drops, keeping the time of its last use. A simulator job that
/// waits meanwhile waits for the devices it holds rather than start one.
pub fn hold_free(
    places: &Places,
    host: &str,
    what: &str,
    devices: &[String],
    gradle: bool,
) -> Result<Upkeep> {
    let (dir, lock) = open(places)?;
    let ledger = read_locked(&dir, &lock)?;
    let wanted = |thing: fn(&Things) -> bool| {
        ledger
            .waiting
            .iter()
            .any(|waiter| thing(&waiter.things) && waiter.hosts.iter().any(|name| name == host))
    };
    let held_here: Vec<&Held> = ledger
        .reserved
        .iter()
        .filter(|held| held.host == host)
        .collect();
    let looked = crate::host_lock::Descriptor::Closed;
    let mut holds = Holds::default();
    let mut left = Vec::new();
    for device in devices {
        if let Some(held) = held_here
            .iter()
            .find(|held| held.named.devices.contains(device))
        {
            left.push((device.clone(), Left::Reserved(held.what.clone())));
            continue;
        }
        match crate::simulator_lock::try_take(
            places,
            host,
            device,
            what,
            crate::simulator_lock::LeaseFor::Look,
        )? {
            Ok(lease) => holds.devices.push(lease),
            Err(_) => left.push((device.clone(), Left::Leased)),
        }
    }
    let device_waiters = ledger
        .waiting
        .iter()
        .filter(|waiter| waiter.things.simulator && waiter.hosts.iter().any(|name| name == host))
        .count();
    if gradle
        && !wanted(|things| things.gradle)
        && !held_here.iter().any(|held| held.named.gradle)
        && let Ok(held) = crate::host_lock::try_hold(
            &places.app_gradle_lock_file(host),
            what,
            (Access::Exclusive, looked),
        )?
    {
        holds.gradle = Some(held);
    }
    Ok(Upkeep {
        hold: upkeep_hold(&dir, host, what, holds)?,
        left,
        device_waiters,
    })
}

/// The reservation of `Use::Upkeep` on <host> for <what> that holds
/// <holds>, written to the ledger's folder <dir> under its lock, which the
/// caller holds: it books nothing, and its drop lets each lock go, then
/// takes the folder's lock to remove its record.
fn upkeep_hold(dir: &Path, host: &str, what: &str, holds: Holds) -> Result<Reservation> {
    let pid = std::process::id();
    let number = MADE.fetch_add(1, Ordering::SeqCst);
    let path = dir.join(format!("reserved.{pid}.{number}"));
    let held = Held {
        pid: pid as i32,
        id: format!("{pid}.{number}"),
        host: host.to_string(),
        cores: 0,
        uses: Use::Upkeep,
        named: holds.named(None),
        what: what.to_string(),
        worktree: None,
        from: "an upkeep hold, which books no cores".to_string(),
        standing: Standing::waits(Priority::Normal),
        started: crate::job_claim::now_nanos(),
        lent: Vec::new(),
        back: Vec::new(),
        suspension: None,
    };
    crate::whole_file::write(&path, held.record())?;
    Ok(Reservation {
        path,
        host: host.to_string(),
        // An upkeep hold takes what is free at once.
        grant: Grant {
            asked_ms: millis(held.started),
            granted_ms: millis(held.started),
            tools: 0,
        },
        waits: Vec::new(),
        holds,
        suspended: Arc::new(Suspended::default()),
        lowered: false,
        ending: Arc::new(AtomicBool::new(false)),
        watcher: None,
    })
}

/// What a host has for a job now, as `reserve` reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    /// Its unreserved cores.
    pub free: u32,
    /// The memory builds can book there that no job or warm thing books.
    pub unbooked: u64,
    /// Whether the job starts there now, as `reserve` admits it.
    pub starts: bool,
}

impl Room {
    /// The words that say what the host has, after "it has".
    pub fn words(&self) -> String {
        format!(
            "{} cores unreserved and {} of memory unbooked",
            self.free,
            crate::text::human_bytes(self.unbooked)
        )
    }
}

/// What <host>, reached with <ssh>, which has <cores> cores, has for a job
/// that asks for <need> now: the record's cores and memory there, as
/// `reserve` reads them.
pub fn room(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    (cores, rule): (u32, &Rule),
    need: Need,
) -> Result<Room> {
    let memory = HostMemory::of(places, ssh, host)?;
    let capacity = Capacity {
        host: host.name.clone(),
        cores,
    };
    let ledger = read(places)?;
    let now = HostNow::of(places, &capacity, &ledger, memory, *rule)?;
    Ok(Room {
        free: now.free,
        unbooked: now
            .memory
            .measured
            .bookable()
            .saturating_sub(now.booked(&[])),
        starts: now.has_room(need),
    })
}

/// What one host's line says: the host's cores, and when it was read, its
/// memory and what is booked of it, with the devices no job runs in that
/// book some of it.
struct Shown<'a> {
    host: &'a Capacity,
    /// None when the host's memory did not read.
    memory: Option<MemoryShown>,
}

/// What a host's line says of the memory it read.
struct MemoryShown {
    booked: u64,
    bookable: u64,
    /// Each device no job runs in that books memory, with what it books.
    idle: Vec<(String, u64)>,
    /// The devices no job runs in that are shut down.
    shut: Vec<String>,
    /// The memory of the devices builds has not seen yet.
    unseen: u64,
    /// The memory pressure level the host read.
    pressure: crate::host_memory::Pressure,
}

impl<'a> Shown<'a> {
    fn of(now: &HostNow<'a>) -> Shown<'a> {
        let running = now.running_devices();
        Shown {
            host: now.host,
            memory: Some(MemoryShown {
                booked: now.booked(&[]),
                bookable: now.memory.measured.bookable(),
                idle: now
                    .idle_devices(&running)
                    .map(|(name, bytes)| (name.to_string(), bytes))
                    .collect(),
                shut: now
                    .devices
                    .iter()
                    .filter(|device| !device.booted && !running.contains(&device.name.as_str()))
                    .map(|device| device.name.clone())
                    .collect(),
                unseen: now.rule.memory_booking(now.unseen_memory),
                pressure: now.memory.measured.pressure,
            }),
        }
    }
}

/// Each host of <shown> with its reserved and total cores, the memory booked
/// of what it can book when the caller read it, and what holds them, the
/// devices no job runs in among them: "m1 has 8 of 10 cores reserved and
/// 41.3G of its 52.0G of bookable memory booked (bae's mac-1, step test: 4
/// cores from `cores step test 4`, 2.0G, and builds-1; bae's mac-2, step
/// macos-tests: 3 cores from 20 measured runs of step macos-tests, 2.0G;
/// builds-2: idle, 11.3G)".
fn describe(ledger: &Ledger, rule: Rule, shown: &[Shown]) -> String {
    let reserved = ledger.reserved_on();
    shown
        .iter()
        .map(|shown| {
            let host = shown.host;
            let holders: Vec<String> = ledger
                .reserved
                .iter()
                .filter(|held| held.host == host.host)
                .map(|held| {
                    let things: Vec<String> = held
                        .named
                        .devices
                        .iter()
                        .cloned()
                        .chain(held.named.gradle.then(|| "the Gradle daemons".to_string()))
                        .chain(held.named.window.map(|_| "the windows".to_string()))
                        .collect();
                    format!(
                        "{}: {}{}{}{}",
                        held.what,
                        match held.uses {
                            Use::Run { memory } => format!(
                                "{} from {}, {}",
                                crate::text::counted(held.cores as usize, "core", "cores"),
                                held.from,
                                crate::text::human_bytes(rule.job_booking(memory))
                            ),
                            Use::Upkeep => "no cores".to_string(),
                        },
                        if things.is_empty() {
                            String::new()
                        } else {
                            format!(", and {}", crate::text::and_list(&things))
                        },
                        if held.lent.is_empty() {
                            ""
                        } else {
                            ", given back while it waits for another builds job"
                        },
                        match &held.suspension {
                            Some(suspension) => format!(
                                ", suspended until {} ends",
                                ledger
                                    .reserved
                                    .iter()
                                    .find(|other| other.id == suspension.by())
                                    .map(|other| other.what.as_str())
                                    .expect("a suspension names a reservation of the ledger")
                            ),
                            None => String::new(),
                        }
                    )
                })
                .chain(shown.memory.iter().flat_map(|memory| {
                    memory
                        .idle
                        .iter()
                        .map(|(name, bytes)| {
                            format!("{name}: idle, {}", crate::text::human_bytes(*bytes))
                        })
                        .chain(memory.shut.iter().map(|name| format!("{name}: shut down")))
                        .chain((memory.unseen > 0).then(|| {
                            format!(
                                "devices builds has not seen yet: {}",
                                crate::text::human_bytes(memory.unseen)
                            )
                        }))
                        .chain(
                            (memory.pressure != crate::host_memory::Pressure::Normal).then(|| {
                                format!(
                                    "memory pressure {}: no job starts here until it is normal",
                                    memory.pressure.word()
                                )
                            }),
                        )
                }))
                .collect();
            format!(
                "{} has {} of {} cores reserved{}{}",
                host.host,
                reserved.get(&host.host).copied().unwrap_or(0),
                host.cores,
                match &shown.memory {
                    Some(memory) => format!(
                        " and {} of its {} of bookable memory booked",
                        crate::text::human_bytes(memory.booked),
                        crate::text::human_bytes(memory.bookable)
                    ),
                    None => String::new(),
                },
                if holders.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", holders.join("; "))
                }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The lines that say, for each of <hosts>, how many of its cores are
/// reserved, how much of the memory builds can book there is booked, with
/// the memory <memory_of> reads, what holds them and its things, and which
/// jobs wait for it: for `builds host list`. A host whose memory does not
/// read says why in its line.
pub fn lines(
    places: &Places,
    hosts: &[Capacity],
    memory_of: &(dyn Fn(&str) -> Result<HostMemory> + Sync),
) -> Result<Vec<String>> {
    // The command that prints it (`host list`) holds no state use, so it
    // fails on a ledger that an install moved.
    crate::install_gate::require_this_format(places)?;
    let ledger = if dir_of(places).is_dir() {
        read(places)?
    } else {
        Ledger::default()
    };
    let rule = Rule::live(places)?;
    let memories = crate::checkout::parallel_map(hosts, |host| memory_of(&host.host));
    let mut lines = Vec::new();
    for (host, memory) in hosts.iter().zip(memories) {
        let mut line = match memory {
            Ok(memory) => describe(
                &ledger,
                rule,
                &[Shown::of(&HostNow::of(
                    places, host, &ledger, memory, rule,
                )?)],
            ),
            Err(error) => format!(
                "{}, and its memory did not read: {}",
                describe(&ledger, rule, &[Shown { host, memory: None }]),
                error.text()
            ),
        };
        let waiting: Vec<String> = ledger
            .waiting
            .iter()
            .filter(|waiter| waiter.hosts.contains(&host.host))
            .map(|waiter| format!("{} ({})", waiter.what, waiter.job.word()))
            .collect();
        if !waiting.is_empty() {
            line.push_str(&format!("; waiting: {}", waiting.join(", ")));
        }
        lines.push(line);
    }
    Ok(lines)
}

#[cfg(test)]
#[path = "reservations_tests.rs"]
mod tests;
