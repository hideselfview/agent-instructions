//! Core and memory reservations, the way Kubernetes schedules by CPU and
//! memory requests. Each host has its cores as capacity. Every `builds cargo`
//! run and every step of an app build asks for up to a number of cores and
//! for the memory its kind of job takes (`Job`), and starts on a host with at
//! least `LEAST` unreserved cores and that memory free, reserving what the
//! host has free up to that number of cores, and the whole memory. It runs
//! capped to the cores it got: cargo's `-j`, the test threads, and
//! `BUILDS_CORES` for the commands of a step, which pass it to xcodebuild's
//! `-jobs` and Gradle's `--max-workers`. So no host keeps `LEAST` or more
//! cores unreserved while a job that can run there waits. A job that fits
//! nowhere waits in line, and starts when a reservation ends or the host's
//! memory frees. No load average decides anything.
//!
//! A host's free memory is the memory its kernel can give without swapping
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
//! The ledger is a store that `builds install` moves, as it moves the work
//! lists (migrate.rs). The file `format` in its folder names the format of its
//! records (`FORMAT`), and a ledger with no such file is in format 1. A
//! program reads and writes only the ledger of its own format, and fails when
//! the stamp differs, so processes of two formats never read each other's
//! records. A job holds a command use of the install gate (install_gate.rs)
//! from before it joins the line until its reservation ends, so an install
//! that changes the format waits for each job that waits or holds a record,
//! and a job that begins during the install waits at the gate. Then the
//! install waits for any record of a process that holds no use (a program
//! from before this gate), moves the stamp (`move_to_this_format`) and puts
//! its program on PATH.
//!
//! Waiting jobs go by priority (`Priority`: the person's builds, then those of
//! items placed first, then the rest), and within a priority in the order they
//! began to wait, for each host: a job takes no host that a job ahead of it
//! still waits for. Every job needs the same `LEAST` cores, so a job ahead
//! that waits for a host's cores waits only while that host has fewer than
//! `LEAST` cores free, and the jobs behind it could not start there either.
//! A job ahead that waits for a host's memory keeps the jobs behind it off
//! that host even when one of them needs less memory: none takes the memory
//! the job ahead waits for. A running job is never stopped to make room, and
//! keeps the cores and memory it got.
//! A waiting job sleeps in a kqueue that watches the folder and the processes
//! that hold reservations (lock_wake.rs `Change`), and reads the ledger again
//! when an entry is added or removed or a holder exits. A job that a host's
//! memory keeps waiting also reads again every `MEMORY_POLL_SECONDS`, since
//! memory that no job reserved frees with no change to the ledger.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_memory::Reading;
use crate::output::note;
use crate::places::Places;

/// Cores a `builds cargo` run asks for: a build, test or lint run.
pub const CARGO: u32 = 4;
/// Cores an app build's xcodebuild step asks for.
pub const XCODEBUILD: u32 = 4;
/// Cores an app build's Gradle step asks for.
pub const GRADLE: u32 = 4;
/// Cores a step asks for each simulator device it boots (3.4 at a scene's
/// launch on 2026-11-29, with xcodebuild's 0.65).
pub const DEVICE_CORES: u32 = 4;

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

/// The format of the ledger's records: a reservation's fields (host, cores,
/// memory, what) and a waiting job's (priority, job, what, hosts). A change of
/// either raises it, and `builds install` then moves the ledger
/// (`move_to_this_format`).
pub const FORMAT: u32 = 1;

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
    /// The cores the job asks for, before the host's own cores cap them.
    pub fn cores(self) -> u32 {
        match self {
            Job::Cargo => CARGO,
            Job::Xcodebuild => XCODEBUILD,
            Job::Gradle => GRADLE,
            Job::Simulator => DEVICE_CORES,
        }
    }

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
/// classes order pending pods. A running job is never stopped to make room:
/// the priority only decides which waiting job takes the cores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// The person's own builds: those with no owner, run from a main checkout.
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
    pub priority: Priority,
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
    /// This process's use of the install gate (`install_gate::this_process`),
    /// which the job holds from before it joins the line until its
    /// reservation ends. None for a process that takes no use.
    pub gate: Option<&'a crate::install_gate::PerConnection>,
}

impl Ask<'_> {
    /// The cores the job asks for with <devices> devices: a device's for
    /// each one a simulator job boots.
    fn cores(&self, devices: usize) -> u32 {
        match self.job {
            Job::Simulator => DEVICE_CORES * devices.max(1) as u32,
            job => job.cores(),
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
        let by_cores = (cores / DEVICE_CORES) as usize;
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
    /// The process's use of the install gate, held until the reservation
    /// ends (`PerConnection::hold_for_ledger`). None for a process that takes no use.
    _use: Option<std::sync::Arc<crate::install_gate::Use>>,
}

impl Reservation {
    /// The id that names the reservation to its job's processes
    /// (job_memory.rs): its record's name after `reserved.`.
    pub fn id(&self) -> String {
        id_of(&self.path)
    }

    /// The variables that give the job's commands its cores (`VARIABLE`) and
    /// mark its processes as the job's (job_memory.rs `VARIABLE`).
    pub fn variables(&self) -> [(&'static str, String); 2] {
        [
            (VARIABLE, self.cores.to_string()),
            (crate::job_memory::VARIABLE, self.id()),
        ]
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
            _use: None,
        }
    }
}

impl Drop for Reservation {
    /// A file that stays counts the cores until its process ends, which makes
    /// the jobs behind it wait, so a failure to remove it says so.
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            note(format!(
                "builds could not remove {}, which keeps {} cores and {} of memory of {} reserved until this process ends: {error}",
                self.path.display(),
                self.cores,
                crate::text::human(self.memory_kib),
                self.host
            ));
        }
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
    /// The cores and memory reserved on each host that has a reservation.
    pub fn reserved_on(&self) -> HashMap<String, Use> {
        let mut reserved: HashMap<String, Use> = HashMap::new();
        for held in &self.reserved {
            let used = reserved.entry(held.host.clone()).or_default();
            used.cores += held.cores;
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

/// One line of a record: its fields without tabs and newlines, which separate
/// them.
fn field(text: &str) -> String {
    text.replace(['\t', '\n'], " ")
}

/// The ledger, read under the folder's lock <_lock>, which the caller holds.
fn read_locked(dir: &Path, _lock: &std::fs::File) -> Result<Ledger> {
    let found = format_of(dir)?;
    if found != FORMAT {
        fail!(
            "the core ledger {} is in format {found}, and this builds writes format {FORMAT}: a builds install moved it; run the command again",
            dir.display()
        );
    }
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
            (Name::Reserved, [host, cores, memory_kib, what]) => {
                let (Ok(cores), Ok(memory_kib)) = (cores.parse(), memory_kib.parse()) else {
                    fail!("{} is not a reservation: {text:?}", path.display());
                };
                ledger.reserved.push(Held {
                    pid,
                    id: id_of(&path),
                    host: host.to_string(),
                    cores,
                    memory_kib,
                    what: what.to_string(),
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
    Ok(ledger)
}

/// The file that names the format of the records in the ledger's folder <dir>.
fn format_file(dir: &Path) -> PathBuf {
    dir.join("format")
}

/// The format of the records in <dir>: 1 for a folder with no stamp, which
/// builds made before it stamped the ledger.
fn format_of(dir: &Path) -> Result<u32> {
    let file = format_file(dir);
    match std::fs::read_to_string(&file) {
        Ok(text) => match text.trim().parse() {
            Ok(format) => Ok(format),
            Err(_) => fail!("{} holds {text:?}, not a format", file.display()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(1),
        Err(error) => fail!("reading {}: {error}", file.display()),
    }
}

/// Whether the ledger has this program's record format, so that `builds
/// install` moves nothing.
pub fn has_this_format(places: &Places) -> Result<bool> {
    Ok(format_of(&dir_of(places))? == FORMAT)
}

/// Makes the ledger this program's format, for `builds install` with the
/// install gate closed: waits, telling <say> each process, until no process
/// that runs has a record in the ledger, then stamps the folder. Every job of
/// this builds that waited or held a record has ended by then, since it held
/// a use that install waited for; a record that remains belongs to a process
/// that took no use, a program from before the gate, whose records only that
/// program reads.
pub fn move_to_this_format(places: &Places, say: &mut dyn FnMut(String)) -> Result<()> {
    let dir = dir_of(places);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    loop {
        let change = crate::lock_wake::Change::start(&dir)?;
        let lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
        let live = live_runs(&dir, |file| parse(file).map(|(pid, _)| (pid, pid)))?;
        if live.is_empty() {
            return crate::whole_file::write(&format_file(&dir), format!("{FORMAT}\n"));
        }
        drop(lock);
        let pids: Vec<i32> = live.iter().map(|(_, pid)| *pid).collect();
        for (path, pid) in &live {
            say(format!(
                "waiting for process {pid}, which has {} in the core ledger",
                crate::checkout::file_name(path)
            ));
        }
        change.wait(&pids, "the ledger's records to end", &|| false, None)?;
    }
}

/// The ledger's folder and lock for <places>.
fn open(places: &Places) -> Result<(PathBuf, std::fs::File)> {
    let dir = dir_of(places);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
    Ok((dir, lock))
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
        std::time::Duration::from_secs(MEMORY_POLL_SECONDS),
    )
}

/// `reserve`, reading the memory of a host that keeps the job waiting again
/// every <poll>.
fn reserve_polling(
    places: &Places,
    ask: &Ask,
    say: &dyn Fn(String),
    stopped: &dyn Fn() -> bool,
    poll: std::time::Duration,
) -> Result<Option<Reservation>> {
    if ask.hosts.is_empty() {
        fail!("no host can take {}", ask.what);
    }
    let held_use = ask
        .gate
        .map(|gate| gate.hold_for_ledger())
        .transpose()?
        .flatten();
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
            ask.priority.word(),
            ask.job.word(),
            field(ask.what),
            hosts.join(",")
        ),
    )?;
    // Deleted unless the job takes its reservation: a failure on the way
    // leaves no file of a job that waits for nothing.
    let pending = Waiting { path: waiting };
    let mut said: Option<i64> = None;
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
        {
            let lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
            let ledger = read_locked(&dir, &lock)?;
            let mine = (ask.priority, joined, pid as i32, number);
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
            if let Some((host, cores, devices)) = place(ask, &rooms) {
                let memory_kib = ask.memory_kib(devices);
                let path = dir.join(format!("reserved.{pid}.{number}"));
                crate::whole_file::write(
                    &path,
                    format!("{host}\t{cores}\t{memory_kib}\t{}\n", field(ask.what)),
                )?;
                drop(pending);
                return Ok(Some(Reservation {
                    path,
                    host,
                    cores,
                    memory_kib,
                    devices,
                    _use: held_use,
                }));
            }
            let now = crate::job_claim::now_nanos() as i64 / 1_000_000_000;
            if said.is_none_or(|at| now - at >= SAY_EVERY_SECONDS) {
                said = Some(now);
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
            exits = ledger.reserved.iter().map(|held| held.pid).collect();
            for_memory = rooms.iter().any(|room| room.cores && !room.memory);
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
                        "{}: {}, {}",
                        held.what,
                        crate::text::counted(held.cores as usize, "core", "cores"),
                        crate::text::human(held.memory_kib)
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
