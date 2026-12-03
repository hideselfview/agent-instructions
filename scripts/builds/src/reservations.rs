//! Core and memory reservations, the way Kubernetes schedules by CPU and
//! memory requests. Each host has its cores as capacity. Every `builds cargo`
//! run and every step of an app build asks for up to the number of cores that
//! its `.app-build` lists for its kind of job or that its caller passes
//! (`Booking`), and for the memory its kind of job takes (`Job`), and starts on a host with at
//! least `LEAST` unreserved cores and that memory free, reserving what the
//! host has free up to that number of cores, and the whole memory. It runs
//! capped to the cores it got: cargo's `-j`, the test threads, and
//! `BUILDS_CORES` for the commands of a step, which pass it to xcodebuild's
//! `-jobs` and Gradle's `--max-workers`. So no host keeps `LEAST` or more
//! cores unreserved while a job that can run there waits. A job that fits
//! nowhere waits in line, and starts when a reservation ends or the host's
//! memory frees. No load average decides anything.
//!
//! A host's free memory is the memory its kernel counts as free
//! when the job is placed (host_memory.rs `Memory::available_kib`), less the
//! part of each running job's reservation that its processes have yet to
//! take (`free_kib`). The kernel's reading leaves out what the processes
//! take already, so each job's memory counts once: a host starts every job
//! its memory can hold, and never counts as free the memory a running job
//! may still take. Each job's commands carry its reservation's id, by which
//! the host finds its processes and the simulator devices they run in
//! (job_memory.rs). Memory that no job reserved, such as a Gradle daemon or
//! the person's apps, counts through the kernel. A step that runs in the
//! simulator reserves the memory of each device it may boot, and shuts the
//! devices down when it ends (app_build.rs). A host where no job holds a
//! reservation takes a job whatever its free memory: a job that waited there
//! would wait while the host runs nothing.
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
//! reads or writes the ledger holds a state use of the install gate
//! (install_gate.rs) for its life, so such an install waits for every job
//! that waits for or holds a record, and a job that begins meanwhile waits at
//! the gate.
//!
//! Waiting jobs go by priority (`Priority`: the person's builds, then those of
//! items placed first, then the rest), and within a priority in the order they
//! began to wait, for each host: a job takes no host that a job ahead of it
//! still waits for. Every job needs the same `LEAST` cores, so a job ahead
//! that waits for a host's cores waits only while that host has fewer than
//! `LEAST` cores free, and the jobs behind it could not start there either.
//! A job ahead that waits for a host's memory keeps the jobs behind it off
//! that host even when one of them needs less memory: none takes the memory
//! the job ahead waits for. A running job keeps the cores and memory it got,
//! unless a person's job (`Ask::person`) needs them.
//!
//! A person's job starts at once, with the cores its booking says, even when
//! no host has them free, and while builds is paused. It takes the free cores
//! of the host that needs the fewest other jobs stopped, and for the rest it
//! marks as suspended the fewest running jobs of other priorities whose cores
//! cover them, the lowest priority and newest first (`Suspension`). Each marked
//! job's own process says in its record that it starts no command from then on
//! (`Suspended::wait_until_running`), and the person's job then stops the
//! processes of each marked job once, on the job's host, the tree's root first
//! (job_signal.rs), and starts once every one has stopped.
//! A suspended job's cores stay counted as its own, and the person's job
//! counts only the cores it took from the free ones (`Ledger::reserved_on`), so
//! the reservations of a host never pass its cores. The job resumes when the
//! reservation that suspended it ends or its process exits, since a mark counts
//! only while that reservation is in the ledger (`read_locked`); the time a
//! job spent suspended does not count against its step's limit
//! (`Suspended::quiet_since`). A suspended job keeps its memory, so the person's
//! job still waits for a host that has too little.
//! A waiting job sleeps in a kqueue that watches the folder and the processes
//! that hold reservations (lock_wake.rs `Change`), and reads the ledger again
//! when an entry is added or removed or a holder exits. A job that a host's
//! memory keeps waiting also reads again every `MEMORY_POLL_SECONDS`, since
//! memory that no job reserved frees with no change to the ledger.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_memory::Reading;
use crate::job_signal::{Action, Stopper};
use crate::output::note;
use crate::places::Places;

/// The numbers of cores a job may book: the person wants every job to book
/// few, so that jobs progress across tasks.
pub const BOOKABLE: [u32; 3] = [1, 2, 4];

/// The cores a job books, and where the number came from, for the lines that
/// name each booking. A simulator or shots job books the number for each
/// device it boots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Booking {
    pub cores: u32,
    /// What gave the number: the `.app-build` line (`cores step macos-tests
    /// 4`) or the flag (`--cores 2`).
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

    /// The booking of the `.app-build` line `cores <kind> <name> <cores>`.
    pub fn listed(kind: &str, name: &str, cores: u32) -> Result<Booking> {
        Booking::checked(cores, format!("`cores {kind} {name} {cores}`"))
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

// The memory each kind of job takes, in MiB, rounded up to half a GiB. The
// figures of the app build steps are the 90th percentile of the peak memory
// their steps had (app_build_step_peaks.sql) over the 402 app build steps
// that m1 and this Mac ran on 2026-12-02 and 2026-12-03. A peak counts the
// build daemons (sccache's server, XCBBuildService) that the steps running
// at the same time share, so a step that ran alone took less. Xcodebuild
// steps peaked at 5633 MiB at the median and 8122 at the 90th percentile,
// Gradle steps at 3272 and 6406, and simulator and shots steps at 2599 and
// 5970; their processes leave out the devices'. No cargo run records its
// memory: a `builds cargo test` of builds itself on this Mac on 2026-12-03,
// which compiled the crate and its tests, peaked at 4687 MiB
// (step_measure.rs). An iPhone 17 device that this Mac booted on
// 2026-12-03 had 11 GiB of memory in its 288 processes after a minute
// (`footprint`), and the kernel could give 11.0 GiB less once it booted.

/// Memory a `builds cargo` or `builds lake` run reserves.
pub const CARGO_MIB: u64 = 5120;
/// Memory an app build's xcodebuild step reserves.
pub const XCODEBUILD_MIB: u64 = 8192;
/// Memory an app build's Gradle step reserves.
pub const GRADLE_MIB: u64 = 6656;
/// Memory an app build's simulator or shots step reserves.
pub const SIMULATOR_MIB: u64 = 6144;
/// Memory a step reserves for each simulator device it may boot.
pub const DEVICE_MIB: u64 = 11264;

/// The variable that tells the commands of a step, and the `builds cargo` runs
/// among them, how many cores the step reserved. A command that starts a
/// build tool passes it on: xcodebuild's `-jobs`, Gradle's `--max-workers`,
/// the number of test threads.
pub const VARIABLE: &str = "BUILDS_CORES";

/// How often a waiting job says that it still waits. A step's time limit
/// counts from its last output, so a job in line is not a stuck one.
const SAY_EVERY_SECONDS: i64 = 60;

/// The fewest cores a job starts with. A job of fewer cores than that asks
/// for what it asks, and a host with fewer cores than that gives its own.
pub const LEAST: u32 = 2;

/// What a job is, which sets how many cores it asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Cargo,
    Xcodebuild,
    Gradle,
    Simulator,
}

impl Job {
    /// The memory the job reserves, in KiB.
    pub fn memory_kib(self) -> u64 {
        1024 * match self {
            Job::Cargo => CARGO_MIB,
            Job::Xcodebuild => XCODEBUILD_MIB,
            Job::Gradle => GRADLE_MIB,
            Job::Simulator => SIMULATOR_MIB,
        }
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
            Job::Xcodebuild => "xcodebuild",
            Job::Gradle => "gradle",
            Job::Simulator => "simulator",
        }
    }

    fn parse(word: &str) -> Option<Job> {
        [Job::Cargo, Job::Xcodebuild, Job::Gradle, Job::Simulator]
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
    /// it asks for, at most the host's cores, and at least one.
    pub fn request(&self, cores: u32) -> u32 {
        cores.min(self.cores).max(1)
    }

    /// The fewest cores a job that asks for <cores> starts with on this host:
    /// `LEAST`, or the job's request when that is fewer.
    pub fn least(&self, cores: u32) -> u32 {
        self.request(cores).min(LEAST)
    }
}

/// What a job asks for.
pub struct Ask<'a> {
    pub job: Job,
    /// Where the job stands in line, and whether it takes other jobs' cores
    /// (`--person`): such a job runs while builds is paused and suspends the
    /// fewest jobs that free the cores of its booking.
    pub standing: Standing,
    /// The cores the job books.
    pub booking: &'a Booking,
    /// What the job is, for a line that names who holds or waits for cores:
    /// "bae's mac-1, step test".
    pub what: &'a str,
    /// The hosts that can take the job, in the order that breaks a tie: this
    /// Mac first.
    pub hosts: &'a [Capacity],
    /// The host the job prefers while it has room for the job: the warm host
    /// of a cargo run, the host of an agent's own checkout.
    pub preferred: Option<&'a str>,
    /// The most simulator devices the job may boot. It starts with one, and
    /// reserves the cores and memory of each other one that the host has
    /// free when the job is placed.
    pub simulators: usize,
    /// What the memory of the host of each name in <hosts> has for the job
    /// now (host_memory.rs `read`), which the job reads again each time it
    /// looks for room.
    pub memory: &'a (dyn Fn(&str) -> Result<Reading> + Sync),
    /// What stops and continues the processes of a job on the host of each
    /// name in <hosts>.
    pub stopper: &'a (dyn Fn(&str) -> Arc<dyn Stopper> + Sync),
}

impl Ask<'_> {
    /// The cores the job asks for with <devices> devices: its booking for
    /// each one a simulator job boots.
    fn cores(&self, devices: usize) -> u32 {
        match self.job {
            Job::Simulator => self.per_device() * devices.max(1) as u32,
            _ => self.booking.cores,
        }
    }

    /// The cores each simulator device of the job takes. A person's job takes
    /// one: the device and the app under test run outside the step's
    /// processes, so no other job can suspend them for the cores.
    fn per_device(&self) -> u32 {
        if self.standing.person {
            1
        } else {
            self.booking.cores
        }
    }

    /// The fewest devices the job starts with: one for a job that boots any.
    fn fewest_devices(&self) -> usize {
        self.simulators.min(1)
    }

    /// The memory the job reserves with <devices> devices, in KiB: its own
    /// and theirs.
    fn memory_kib(&self, devices: usize) -> u64 {
        self.job.memory_kib() + devices as u64 * DEVICE_MIB * 1024
    }

    /// The devices the job takes on a host where it got <cores> cores and has
    /// <free> KiB of memory free (None where no job holds a reservation):
    /// the most that both cover, up to `simulators`, and at least
    /// `fewest_devices`.
    fn devices(&self, cores: u32, free: Option<u64>) -> usize {
        let by_cores = (cores / self.per_device()) as usize;
        let by_memory = free.map_or(self.simulators, |free| {
            (free.saturating_sub(self.job.memory_kib()) / (DEVICE_MIB * 1024)) as usize
        });
        self.simulators
            .min(by_cores)
            .min(by_memory)
            .max(self.fewest_devices())
    }
}

/// The cores and memory a job holds on a host until the value drops, which
/// deletes the ledger's record of them.
#[derive(Debug)]
pub struct Reservation {
    path: PathBuf,
    pub host: String,
    pub cores: u32,
    pub memory_kib: u64,
    /// The simulator devices whose cores and memory the job holds.
    pub devices: usize,
    /// When the job's commands stood still while a person's job had its
    /// cores.
    suspended: Arc<Suspended>,
    /// Set when the job ends, which tells `watch` to end.
    ending: Arc<AtomicBool>,
    /// The thread that stops and continues the job's commands as the ledger
    /// says (`watch`); None for a reservation a test wrote.
    watcher: Option<std::thread::JoinHandle<()>>,
}

impl Reservation {
    /// The variables that give the job's commands its cores (`VARIABLE`) and
    /// mark its processes as the job's (job_memory.rs `VARIABLE`).
    pub fn variables(&self) -> [(&'static str, String); 2] {
        [
            (VARIABLE, self.cores.to_string()),
            (crate::job_memory::VARIABLE, id_of(&self.path)),
        ]
    }

    /// What says when the job's commands stand still, for the time limits that
    /// count only while they run.
    pub fn suspended(&self) -> Arc<Suspended> {
        self.suspended.clone()
    }

    /// A reservation of <cores> of <host> and no memory, whose record is
    /// <path>, which a test wrote.
    #[cfg(test)]
    pub fn for_test(path: PathBuf, host: &str, cores: u32) -> Reservation {
        Reservation {
            path,
            host: host.to_string(),
            cores,
            memory_kib: 0,
            devices: 0,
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
        let removed = lock_dir(&dir_of_record(&self.path)).and_then(|_lock| {
            match std::fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => fail!("{error}"),
            }
        });
        if let Err(error) = removed {
            note(format!(
                "builds could not remove {}, which keeps {} cores and {} of memory of {} reserved until this process ends: {}",
                self.path.display(),
                self.cores,
                crate::text::human(self.memory_kib),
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

/// A reservation in the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub pid: i32,
    /// The id its job's processes carry (`Reservation::id`).
    pub id: String,
    pub host: String,
    pub cores: u32,
    pub memory_kib: u64,
    pub what: String,
    /// What gave its cores (`Booking::from`).
    pub from: String,
    pub priority: Priority,
    /// When it started, in nanoseconds since 1970.
    pub started: u128,
    /// Why its commands stand still; None while they run, and when the job
    /// that marked it is gone (`read_locked`).
    pub suspension: Option<Suspension>,
}

impl Held {
    /// The text of its record in the ledger.
    fn record(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.host,
            self.cores,
            self.memory_kib,
            field(&self.what),
            field(&self.from),
            self.priority.word(),
            self.started,
            Suspension::text(&self.suspension)
        )
    }
}

/// A job that waits in the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiter {
    pub pid: i32,
    /// When it began to wait, in nanoseconds since 1970.
    pub joined: u128,
    number: u64,
    pub priority: Priority,
    pub job: Job,
    pub what: String,
    /// The hosts that can take it.
    pub hosts: Vec<String>,
}

impl Waiter {
    /// Where the job stands in line: by priority, then by when it began to
    /// wait.
    fn order(&self) -> (Priority, u128, i32, u64) {
        (self.priority, self.joined, self.pid, self.number)
    }
}

/// The reservations and the waiting jobs, the waiting ones in the order they
/// began to wait.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    pub reserved: Vec<Held>,
    pub waiting: Vec<Waiter>,
}

/// What the reservations on one host hold together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Use {
    pub cores: u32,
    pub memory_kib: u64,
}

impl Ledger {
    /// The cores and memory reserved on each host that has a reservation. A
    /// suspended job keeps its cores, and the person's job that suspended it
    /// counts only the cores of its own that the suspended jobs' cores leave
    /// uncovered, so the cores of a host never count past its own.
    pub fn reserved_on(&self) -> HashMap<String, Use> {
        let mut covered: HashMap<&str, u32> = HashMap::new();
        for held in &self.reserved {
            if let Some(suspension) = &held.suspension {
                *covered.entry(suspension.by()).or_default() += held.cores;
            }
        }
        let mut reserved: HashMap<String, Use> = HashMap::new();
        for held in &self.reserved {
            let used = reserved.entry(held.host.clone()).or_default();
            let taken = covered.get(held.id.as_str()).copied().unwrap_or(0);
            used.cores += held.cores - held.cores.min(taken);
            used.memory_kib += held.memory_kib;
        }
        reserved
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
/// processes (job_memory.rs): the record's name after `reserved.`.
fn id_of(path: &Path) -> String {
    crate::checkout::file_name(path)
        .strip_prefix("reserved.")
        .expect("each reservation's record is named `reserved.<pid>.<n>`")
        .to_string()
}

/// The reservation held by a process that <pid> descends from, if one does:
/// the nearest one, by the processes <processes> lists. A job's commands run
/// below the process that holds its reservation.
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
        .find_map(|ancestor| ledger.reserved.iter().find(|held| held.pid == ancestor.pid))
        .cloned())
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
                    memory_kib,
                    what,
                    from,
                    priority,
                    started,
                    suspension,
                ],
            ) => {
                let (Ok(cores), Ok(memory_kib), Ok(started)) =
                    (cores.parse(), memory_kib.parse(), started.parse())
                else {
                    fail!("{} is not a reservation: {text:?}", path.display());
                };
                let (Some(priority), Some(suspension)) =
                    (Priority::parse(priority), Suspension::parse(suspension))
                else {
                    fail!("{} is not a reservation: {text:?}", path.display());
                };
                ledger.reserved.push(Held {
                    pid,
                    id: id_of(&path),
                    host: host.to_string(),
                    cores,
                    memory_kib,
                    what: what.to_string(),
                    from: from.to_string(),
                    priority,
                    started,
                    suspension,
                });
            }
            (Name::Waiting { joined, number }, [priority, job, what, hosts]) => {
                let (Some(job), Some(priority)) = (Job::parse(job), Priority::parse(priority))
                else {
                    fail!("{} is not a waiting job: {text:?}", path.display());
                };
                ledger.waiting.push(Waiter {
                    pid,
                    joined,
                    number,
                    priority,
                    job,
                    what: what.to_string(),
                    hosts: hosts.split(',').map(str::to_string).collect(),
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
            let used = reserved.get(&host.host).map_or(0, |used| used.cores);
            (host.host.clone(), host.cores.saturating_sub(used))
        })
        .collect())
}

/// What one host of an ask has for its job, given what the reservations
/// there hold and the memory the host can give without swapping.
struct Room<'a> {
    host: &'a Capacity,
    /// The host's unreserved cores.
    free: u32,
    /// Whether the unreserved cores reach `Capacity::least`.
    cores: bool,
    /// The memory the host has free for the job (`free_kib`), None where no
    /// job holds a reservation.
    memory_kib: Option<u64>,
    /// Whether that memory covers the job with its fewest devices.
    memory: bool,
}

/// The memory a host can give the next job, of which <reading> says what
/// its kernel can give without swapping and what each job's processes take:
/// the memory the kernel can give, less the memory each of the jobs <held>
/// that run there reserved and its processes have yet to take. The reading
/// leaves out what the processes take, so a job past its reservation counts
/// for none.
fn free_kib<'a>(held: impl Iterator<Item = &'a Held>, reading: &Reading) -> u64 {
    let yet_to_take: u64 = held
        .map(|held| {
            // A job whose processes take no memory yet has no entry.
            let taken = reading.taken_kib.get(&held.id).copied().unwrap_or(0);
            held.memory_kib.saturating_sub(taken)
        })
        .sum();
    reading.available_kib.saturating_sub(yet_to_take)
}

/// What each host of <ask> that no job ahead in line waits for (<taken>)
/// has for the job, given the reservations of <ledger> and what <readings>
/// says of each host's memory. A host where no job holds a reservation has
/// the job's memory whatever its reading.
fn rooms<'a>(
    ask: &'a Ask,
    ledger: &Ledger,
    readings: &HashMap<String, Reading>,
    taken: &[&str],
) -> Vec<Room<'a>> {
    let reserved = ledger.reserved_on();
    ask.hosts
        .iter()
        .filter(|host| !taken.contains(&host.host.as_str()))
        .map(|host| {
            let used = reserved.get(&host.host);
            let free = host.cores.saturating_sub(used.map_or(0, |used| used.cores));
            let reading = readings
                .get(&host.host)
                .expect("`read_memory` reads every host of the ask");
            let here = ledger.reserved.iter().filter(|held| held.host == host.host);
            let memory_kib = used.map(|_| free_kib(here, reading));
            Room {
                host,
                free,
                cores: free >= host.least(ask.cores(ask.fewest_devices())),
                memory_kib,
                memory: memory_kib.is_none_or(|free| free >= ask.memory_kib(ask.fewest_devices())),
            }
        })
        .collect()
}

/// Where <ask> goes, out of <rooms>: the host, the cores reserved on it and
/// the devices the job takes. A host has room when it has
/// `Capacity::least` cores unreserved and the memory of the job with its
/// fewest devices free, and the job reserves what it asks for or the host's
/// unreserved cores when they are fewer, and then the devices those cores
/// and the host's free memory cover (`Ask::devices`), and no more cores than
/// those devices ask for. The choice: the preferred host when it has room for
/// the whole request, else the host with the most unreserved cores (the
/// first of those in the order of the hosts on a tie). None when no host has
/// room.
fn place(ask: &Ask, rooms: &[Room]) -> Option<(String, u32, usize)> {
    let fitting: Vec<(&Room, u32)> = rooms
        .iter()
        .filter(|room| room.cores && room.memory)
        .map(|room| {
            (
                room,
                room.host.request(ask.cores(ask.simulators)).min(room.free),
            )
        })
        .collect();
    let (room, got) = fitting
        .iter()
        .find(|(room, got)| {
            Some(room.host.host.as_str()) == ask.preferred
                && *got == room.host.request(ask.cores(ask.simulators))
        })
        .or_else(|| {
            // The first of the hosts with the most free cores.
            fitting
                .iter()
                .fold(None, |best: Option<&(&Room, u32)>, next| match best {
                    Some(best) if best.0.free >= next.0.free => Some(best),
                    _ => Some(next),
                })
        })?;
    let devices = ask.devices(*got, room.memory_kib);
    Some((
        room.host.host.clone(),
        (*got).min(ask.cores(devices)),
        devices,
    ))
}

/// Where a person's <ask> goes, and which running jobs it suspends to start
/// there at once: for each host that has the memory for the job, the jobs
/// that free the cores the job's booking lacks (`fewest`), and the host that
/// needs the fewest of them, the preferred one, then the one with the most
/// free cores. The cores the job gets are `place`'s, on that host with the
/// suspended jobs' cores counted as free. None when no host has the memory
/// and the cores the other jobs could free.
fn bump(ask: &Ask, ledger: &Ledger, rooms: &[Room]) -> Option<((String, u32, usize), Vec<Held>)> {
    type Key = (usize, bool, std::cmp::Reverse<u32>);
    let mut best: Option<(&Room, Vec<&Held>, Key)> = None;
    for room in rooms.iter().filter(|room| room.memory) {
        let want = room.host.request(ask.cores(ask.fewest_devices()));
        let deficit = want.saturating_sub(room.free);
        let victims = if deficit == 0 {
            Vec::new()
        } else {
            match fewest(ledger, &room.host.host, deficit) {
                Some(victims) => victims,
                None => continue,
            }
        };
        let key = (
            victims.len(),
            Some(room.host.host.as_str()) != ask.preferred,
            std::cmp::Reverse(room.free),
        );
        if best.as_ref().is_none_or(|(_, _, at)| key < *at) {
            best = Some((room, victims, key));
        }
    }
    let (room, victims, _) = best?;
    let gained: u32 = victims.iter().map(|held| held.cores).sum();
    let adjusted = Room {
        host: room.host,
        free: room.free + gained,
        cores: true,
        memory_kib: room.memory_kib,
        memory: true,
    };
    let placed = place(ask, std::slice::from_ref(&adjusted))?;
    Some((placed, victims.into_iter().cloned().collect()))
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
            held.host == host && held.priority != Priority::Person && held.suspension.is_none()
        })
        .collect();
    candidates.sort_by_key(|held| {
        (
            std::cmp::Reverse(held.priority),
            std::cmp::Reverse(held.started),
        )
    });
    let mut sizes: Vec<u32> = candidates.iter().map(|held| held.cores).collect();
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
        let mut later: Vec<u32> = candidates[at + 1..].iter().map(|held| held.cores).collect();
        later.sort_unstable_by(|a, b| b.cmp(a));
        let still = count - chosen.len() - 1;
        let reach = have + held.cores + later.iter().take(still).sum::<u32>();
        if reach >= deficit {
            chosen.push(held);
            have += held.cores;
        }
    }
    Some(chosen)
}

/// How long a person's job waits for the jobs it suspended to stop their
/// commands before it fails, which drops its reservation and so lets them go
/// on.
const STOP_WITHIN: Duration = Duration::from_secs(30);

/// Waits until each of the <victims> that the person's job <reservation>
/// suspended has said that its commands stand still, or has ended. Returns
/// false when <stopped> says a takeover stopped this build meanwhile. Fails
/// when a job has not stopped within `STOP_WITHIN`.
fn await_stopped(
    dir: &Path,
    what: &str,
    reservation: &Reservation,
    victims: &[Held],
    (within, stopped): (Duration, &dyn Fn() -> bool),
) -> Result<bool> {
    let me = id_of(&reservation.path);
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
            if suspension_in(&text, &record)? != Some(Suspension::Stopped { by: me.clone() }) {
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
    /// folder <dir>, with its watcher on the thread that stops and continues
    /// its commands with <stopper>.
    fn start(
        dir: &Path,
        path: PathBuf,
        held: &Held,
        devices: usize,
        stopper: Arc<dyn Stopper>,
        what: &str,
    ) -> Reservation {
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
            cores: held.cores,
            memory_kib: held.memory_kib,
            devices,
            suspended,
            ending,
            watcher: Some(watcher),
        }
    }
}

/// What the memory of each host of <ask> has for the job now, read on all
/// of them at once.
fn read_memory(ask: &Ask) -> Result<HashMap<String, Reading>> {
    crate::checkout::parallel_map(ask.hosts, |host| {
        (ask.memory)(&host.host).map(|reading| (host.host.clone(), reading))
    })
    .into_iter()
    .collect()
}

/// How often a job that waits for a host's memory reads it again: memory
/// that no job reserved frees with no change to the ledger.
const MEMORY_POLL_SECONDS: u64 = 15;

/// Joins the line, waits until a host of <ask> has room, and returns the
/// reservation. <say> says that the job waits, at first and again each
/// minute. Returns None when <stopped> says a takeover stopped this build
/// while it waited. A stop signal fails the wait, and so does a host whose
/// memory cannot be read.
pub fn reserve(
    places: &Places,
    ask: &Ask,
    say: &dyn Fn(String),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Reservation>> {
    reserve_polling(
        places,
        ask,
        say,
        stopped,
        (Duration::from_secs(MEMORY_POLL_SECONDS), STOP_WITHIN),
    )
}

/// `reserve`, reading the memory of a host that keeps the job waiting again
/// every <poll>, and giving up on a suspended job that has not stopped within
/// <stop_within>.
fn reserve_polling(
    places: &Places,
    ask: &Ask,
    say: &dyn Fn(String),
    stopped: &dyn Fn() -> bool,
    (poll, stop_within): (Duration, Duration),
) -> Result<Option<Reservation>> {
    if ask.hosts.is_empty() {
        fail!("no host can take {}", ask.what);
    }
    let (dir, lock) = open(places)?;
    drop(lock);
    let pid = std::process::id();
    let number = MADE.fetch_add(1, Ordering::SeqCst);
    let joined = crate::job_claim::now_nanos();
    let waiting = dir.join(format!("waiting.{joined:040}.{pid}.{number}"));
    let hosts: Vec<&str> = ask.hosts.iter().map(|host| host.host.as_str()).collect();
    crate::whole_file::write(
        &waiting,
        format!(
            "{}\t{}\t{}\t{}\n",
            ask.standing.priority.word(),
            ask.job.word(),
            field(ask.what),
            hosts.join(",")
        ),
    )?;
    // Deleted unless the job takes its reservation: a failure on the way
    // leaves no file of a job that waits for nothing.
    let pending = Waiting { path: waiting };
    let mut said: Option<i64> = None;
    // Whether the last line said that builds is paused.
    let mut said_paused = false;
    loop {
        // The watch starts before the ledger is read, so a change made after
        // the reading wakes the wait.
        let change = crate::lock_wake::Change::start(&dir)?;
        // Read before the ledger: a reservation that ends in between leaves
        // its job's memory in the reading and in no reservation, which
        // counts the host's free memory short, never long, and one made in
        // between has no processes in the reading and counts in full.
        let readings = read_memory(ask)?;
        let exits: Vec<i32>;
        let for_memory: bool;
        let booked: Option<(Reservation, Vec<Held>)>;
        {
            let lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
            let ledger = read_locked(&dir, &lock)?;
            let mine = (ask.standing.priority, joined, pid as i32, number);
            let ahead: Vec<&Waiter> = ledger
                .waiting
                .iter()
                .filter(|waiter| waiter.order() < mine)
                .collect();
            let taken: Vec<&str> = ahead
                .iter()
                .flat_map(|waiter| waiter.hosts.iter().map(String::as_str))
                .collect();
            let rooms = rooms(ask, &ledger, &readings, &taken);
            // Read under the ledger's lock, which `pause::set` takes too, so
            // a job that waits in line when builds is paused books nothing.
            // A person's job runs through the pause.
            let paused = crate::pause::read(places)?;
            let chosen = if paused.is_some() && !ask.standing.person {
                None
            } else if ask.standing.person {
                bump(ask, &ledger, &rooms)
            } else {
                place(ask, &rooms).map(|placed| (placed, Vec::new()))
            };
            if let Some(((host, cores, devices), victims)) = chosen {
                let memory_kib = ask.memory_kib(devices);
                let path = dir.join(format!("reserved.{pid}.{number}"));
                let id = format!("{pid}.{number}");
                // The suspended jobs first: a failure on the way leaves marks
                // that name no reservation, which count for nothing.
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
                let held = Held {
                    pid: pid as i32,
                    id,
                    host: host.clone(),
                    cores,
                    memory_kib,
                    what: ask.what.to_string(),
                    from: ask.booking.from.clone(),
                    priority: ask.standing.priority,
                    started: crate::job_claim::now_nanos(),
                    suspension: None,
                };
                crate::whole_file::write(&path, held.record())?;
                let reservation =
                    Reservation::start(&dir, path, &held, devices, (ask.stopper)(&host), ask.what);
                booked = Some((reservation, victims));
                exits = Vec::new();
                for_memory = false;
            } else {
                let now = crate::job_claim::now_nanos() as i64 / 1_000_000_000;
                if said.is_none_or(|at| now - at >= SAY_EVERY_SECONDS)
                    || paused.is_some() != said_paused
                {
                    said = Some(now);
                    said_paused = paused.is_some();
                    if let Some(pause) = &paused {
                        say(format!("{}: {}", ask.what, pause.line()));
                    } else {
                        say(format!(
                            "{}: {} ahead in line, and no host has {} unreserved and {} of memory free to take it ({})",
                            ask.what,
                            ahead.len(),
                            crate::text::counted(
                                ask.hosts
                                    .iter()
                                    .map(|host| host.least(ask.cores(ask.fewest_devices())))
                                    .min()
                                    .unwrap_or(1) as usize,
                                "core",
                                "cores"
                            ),
                            crate::text::human(ask.memory_kib(ask.fewest_devices())),
                            describe(ask.hosts, &ledger, Some(&readings))
                        ));
                    }
                }
                booked = None;
                exits = ledger.reserved.iter().map(|held| held.pid).collect();
                for_memory = rooms.iter().any(|room| room.cores && !room.memory);
            }
        }
        if let Some((reservation, victims)) = booked {
            drop(pending);
            // The job starts once each job it suspended stands still.
            if !await_stopped(
                &dir,
                ask.what,
                &reservation,
                &victims,
                (stop_within, stopped),
            )? {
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
            return Ok(Some(reservation));
        }
        let deadline = for_memory.then(|| std::time::Instant::now() + poll);
        if !change.wait(&exits, ask.what, stopped, deadline)? {
            return Ok(None);
        }
    }
}

/// Each of <hosts> with its reserved and total cores, its reserved memory,
/// the memory <readings> says it can give without swapping when the caller
/// read it and how much of that a new job gets (`free_kib`), and what holds
/// them: "m1 has 8 of 10 cores and 14.0G of memory reserved, and can give
/// 6.7G without swapping, 2.1G of it to a new job (bae's mac-1, step test: 4
/// cores, 8.0G)".
fn describe(
    hosts: &[Capacity],
    ledger: &Ledger,
    readings: Option<&HashMap<String, Reading>>,
) -> String {
    let reserved = ledger.reserved_on();
    hosts
        .iter()
        .map(|host| {
            let holders: Vec<String> = ledger
                .reserved
                .iter()
                .filter(|held| held.host == host.host)
                .map(|held| {
                    format!(
                        "{}: {} from {}, {}{}",
                        held.what,
                        crate::text::counted(held.cores as usize, "core", "cores"),
                        held.from,
                        crate::text::human(held.memory_kib),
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
                .collect();
            let used = reserved.get(&host.host).copied().unwrap_or_default();
            format!(
                "{} has {} of {} cores and {} of memory reserved{}{}",
                host.host,
                used.cores,
                host.cores,
                crate::text::human(used.memory_kib),
                match readings.and_then(|readings| readings.get(&host.host)) {
                    Some(reading) => format!(
                        ", and can give {} without swapping, {} of it to a new job",
                        crate::text::human(reading.available_kib),
                        crate::text::human(free_kib(
                            ledger.reserved.iter().filter(|held| held.host == host.host),
                            reading
                        ))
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

/// The lines that say, for each of <hosts>, how many of its cores and how
/// much memory are reserved and by what, and which jobs wait for it: for
/// `builds host list` and health.
pub fn lines(places: &Places, hosts: &[Capacity]) -> Result<Vec<String>> {
    // The commands that print it (`health`, `host list`) hold no state use, so
    // they fail on a ledger that an install moved.
    crate::install_gate::require_this_format(places)?;
    let dir = dir_of(places);
    if !dir.is_dir() {
        return Ok(hosts
            .iter()
            .map(|host| {
                format!(
                    "{} has 0 of {} cores and 0M of memory reserved",
                    host.host, host.cores
                )
            })
            .collect());
    }
    let ledger = read(places)?;
    let mut lines = Vec::new();
    for host in hosts {
        let capacity = std::slice::from_ref(host);
        let mut line = describe(capacity, &ledger, None);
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
