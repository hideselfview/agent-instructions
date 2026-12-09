//! Each host's record of who holds its things: each of its simulator
//! devices by name, its Gradle daemons and its windows. Every `builds cargo`
//! run, every step of an app build and every `builds run` job asks the
//! record once for the things it needs (`Ask`, `Things`), gets all of them at
//! once on one host or waits holding none of them, and holds a reservation
//! while it runs. No job books cores or memory: each takes core tokens from
//! its host's token pool (token_pool.rs) while its processes run, and the
//! pool hands out none while the host's memory pressure is not normal. A
//! job's commands get the host's cores in `VARIABLE`, which they pass to
//! cargo's `-j`, xcodebuild's `-jobs` and Gradle's `--max-workers`, and the
//! reservation's id in `ID_VARIABLE`, by which the host finds the job's
//! processes.
//!
//! A host admits a job when each thing the job uses is free there and no job
//! ahead of it in line waits there for one of those things
//! (`HostNow::kept_by`): each thing has its own line. A job that uses no
//! thing, such as a cargo run, starts at once unless builds is paused. A job
//! in the simulator takes the first free one of the host's first
//! `Rule::devices_max` devices, a booted one that builds last saw
//! (simulator_log.rs) before the others. It takes one that is shut down,
//! which boots it, only when the host has none booted or the device line
//! has waited long enough for another to boot (device_line.rs), and waits
//! otherwise.
//!
//! A thing is a lock file on the build volume (host_lock.rs): a device's
//! lease (simulator_lock.rs), the Gradle lock that steps hold shared and the
//! stop of unused daemons exclusive, and the window lock (window_lock.rs).
//! The job takes each one under the ledger's lock and passes the device's and
//! the windows' lock to its commands, so a lease lasts as long as the
//! processes that hold it. A reservation names the things it holds, so the
//! record says who holds each, and a job lets its things go before it removes
//! its record, so the change to the ledger that wakes a waiting job comes
//! once they are free.
//!
//! This Mac places every job, so the ledger is a folder here, `reservations`
//! beside the file `hosts`: one file per reservation, `reserved.<pid>.<n>`,
//! named by the process that holds it, and one file per job that waits,
//! `waiting.<time>.<pid>.<n>`. A reservation counts while its process runs,
//! and a read of the folder deletes the file of one that ended
//! (`live_runs`). A placement takes the folder's lock before it reads the
//! ledger and keeps it until it has written its reservation, so no two jobs
//! take one thing however many ask at once.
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
//! began to wait. A running job keeps what it got: no job pauses or takes the
//! things of another. A person's job (`--person`, and the builds of a main
//! checkout) goes first in line (`Priority::Person`) and runs while builds is
//! paused. A waiting job sleeps in a kqueue that watches the folder and the
//! processes that hold reservations (lock_wake.rs `Change`), and reads the
//! ledger again when an entry is added or removed or a holder exits. A thing
//! whose lock a process holds that no reservation names, such as a test run
//! whose builds process was killed, frees with no change to the ledger, so
//! the job also waits for the lock itself (`Change::watch_lock`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_lock::Access;
use crate::output::note;
use crate::places::Places;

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

/// The variable that tells the commands of a job, and the `builds cargo` runs
/// among them, how many cores its host has. A command that starts a build
/// tool passes it on: xcodebuild's `-jobs`, Gradle's `--max-workers`, the
/// number of test threads. The host's token pool, not this number, limits
/// how many of the job's processes run at once (token_pool.rs).
pub const VARIABLE: &str = "BUILDS_CORES";

/// The variable that names a job's reservation to the job's commands, which
/// pass it on to each process they start: the processes whose environment
/// carries a reservation's id are that job's.
pub const ID_VARIABLE: &str = "BUILDS_RESERVATION";

/// How often a waiting job says that it still waits. A step's time limit
/// counts from its last output, so a job in line is not a stuck one.
const SAY_EVERY_SECONDS: i64 = 60;

/// What a job is, for the lines that name the jobs that wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Cargo,
    /// Any other command an agent runs through `builds run` (adhoc_run.rs).
    Run,
    Xcodebuild,
    Gradle,
    Simulator,
}

impl Job {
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
        }
    }

    fn parse(word: &str) -> Option<Job> {
        [
            Job::Cargo,
            Job::Run,
            Job::Xcodebuild,
            Job::Gradle,
            Job::Simulator,
        ]
        .into_iter()
        .find(|job| job.word() == word)
    }
}

/// Which jobs take things that free up first, the way Kubernetes priority
/// classes order pending pods.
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
/// which runs while builds is paused.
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

/// A host and the cores it has, which a job's commands get in `VARIABLE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capacity {
    pub host: String,
    pub cores: u32,
}

/// How builds places work and keeps its things: builds' own rule
/// (`Rule::live`), or another that the rule's words name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    /// Whether every app build runs on this Mac alone: no app checkout is
    /// added on a host, a host's checkouts take no build, and the prune
    /// removes them (lock.rs `Where::Here`, lane_size.rs, prune.rs).
    pub apps_on_this_mac: bool,
    /// Whether a cargo run goes to a host other than this Mac whenever one
    /// can take it, whichever host is warm, and to this Mac only when no
    /// other can (cargo_place.rs `choose`, `place`).
    pub cargo_off_this_mac: bool,
    /// The most simulator devices (`builds-1` on) builds keeps booted on a
    /// host, which its jobs in the simulator use (`HostNow::devices_to_try`).
    /// It keeps one booted always (simulator_lock.rs `boot_first`) and boots
    /// another only while the device line's waits total `device_wait`
    /// (device_line.rs).
    pub devices_max: usize,
    /// The total wait of the jobs in a host's device line at which another
    /// device boots, when fewer than `devices_max` are booted.
    pub device_wait: std::time::Duration,
    /// How long no run uses a device before the builds daemon shuts it down,
    /// unless it is the last one booted.
    pub device_idle: std::time::Duration,
    /// The most app checkouts each lane has on this Mac (`LaneCaps`).
    pub lane_checkouts: LaneCaps,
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

    /// The rule that every word of a rule's name changes: app builds run on
    /// any host, a cargo run goes where it is warm, a host keeps one device
    /// booted, and each lane has 4 app checkouts: the rule builds ran under
    /// before 2026-12-08.
    pub const BASE: Rule = Rule {
        apps_on_this_mac: false,
        cargo_off_this_mac: false,
        devices_max: 1,
        // A boot of a second device on this Mac took 20.5 s to ready and
        // burned 593 CPU-seconds in its first 2 minutes on 14 cores: 20.5 +
        // 593 / 14 = 63 s of the host. Waiting jobs pay that in total before
        // another device boots, and a device then idles 10 times as long
        // before it shuts down.
        device_wait: std::time::Duration::from_secs(63),
        device_idle: std::time::Duration::from_secs(630),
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
    /// a cargo run on m1 whenever it can take it, at most 2 devices booted, a
    /// second booting once the device line has waited 63 seconds in total and
    /// shutting down after 630 idle seconds, and 2 app checkouts for each
    /// lane.
    pub const DEFAULT_NAME: &'static str = "apps-local+cargo-m1+devices-2+device-wait-63s+device-idle-630s+checkouts-mac-2+checkouts-ios-2+checkouts-android-2";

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
    /// order: `apps-local` and `apps-anywhere`, `cargo-m1` and
    /// `cargo-anywhere`: where app builds run and where a cargo run prefers
    /// (`Rule`); `devices-N`: builds keeps at most N devices booted, one
    /// always; `device-wait-Ns`: a device boots past the first once the
    /// device line's waits total N seconds; `device-idle-Ns`: a device past
    /// the first shuts down after no run has used it for N seconds;
    /// `checkouts-<platform>-N`: a lane of the platform (mac, ios, android or
    /// web) has at most N app checkouts; `before-2026-12-08`: the settings
    /// that the rule of 2026-12-08 changed, as `BASE` has them.
    pub fn changed_by(mut self, changes: &str) -> Result<Rule> {
        for word in changes.split('+') {
            self.change(word)?;
        }
        Ok(self)
    }

    fn change(&mut self, word: &str) -> Result<()> {
        match word {
            "apps-local" => self.apps_on_this_mac = true,
            "apps-anywhere" => self.apps_on_this_mac = false,
            "cargo-m1" => self.cargo_off_this_mac = true,
            "cargo-anywhere" => self.cargo_off_this_mac = false,
            "before-2026-12-08" => *self = Rule::BASE,
            _ => {
                let number = |digits: &str| digits.parse::<usize>().ok();
                if let Some(count) = word
                    .strip_prefix("devices-")
                    .and_then(number)
                    .filter(|count| *count >= 1)
                {
                    self.devices_max = count;
                } else if let Some(seconds) = word
                    .strip_prefix("device-wait-")
                    .and_then(|rest| rest.strip_suffix('s'))
                    .and_then(number)
                {
                    self.device_wait = std::time::Duration::from_secs(seconds as u64);
                } else if let Some(seconds) = word
                    .strip_prefix("device-idle-")
                    .and_then(|rest| rest.strip_suffix('s'))
                    .and_then(number)
                {
                    self.device_idle = std::time::Duration::from_secs(seconds as u64);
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
                        "a rule's name is words joined with +: apps-local, apps-anywhere, cargo-m1, cargo-anywhere, devices-<N>, device-wait-<N>s, device-idle-<N>s, checkouts-<mac|ios|android|web>-<N>, before-2026-12-08; not {word:?}"
                    )
                }
            }
        }
        Ok(())
    }
}

/// The words that named settings of the booking that builds no longer has,
/// which the install's move of the state takes out of the live rule's file
/// (`drop_booking_words`).
fn booking_word(word: &str) -> bool {
    let numbered = |prefix: &str| {
        word.strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty())
    };
    matches!(
        word,
        "line"
            | "no-line"
            | "short"
            | "whole"
            | "share"
            | "memfit"
            | "memfit-builds"
            | "tracks-cpu"
            | "never-shut"
            | "shut-for-memory"
            | "idle-measured"
            | "job-max-none"
    ) || numbered("mem-")
        || numbered("job-max-")
        || numbered("idle-")
        || word
            .strip_prefix('p')
            .and_then(|digits| digits.parse::<usize>().ok())
            .is_some_and(|percentile| (50..=90).contains(&percentile))
}

/// Takes out of the live rule's file (`Places::live_rule_file`) the words of
/// the booking that builds no longer has (`booking_word`), as the install's
/// move of the state to format 15 does (install_gate.rs `FORMAT`): the rule
/// the file names then keeps every other setting. A file that does not exist
/// stays so.
pub fn drop_booking_words(places: &Places) -> Result<()> {
    let file = places.live_rule_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if crate::fail::gone(&error) => return Ok(()),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let mut lines = text.lines();
    let name = lines.next().unwrap_or("").trim();
    let kept: Vec<&str> = name.split('+').filter(|word| !booking_word(word)).collect();
    let moved = std::iter::once(kept.join("+"))
        .chain(lines.map(str::to_string))
        .collect::<Vec<_>>()
        .join("\n");
    crate::whole_file::write(&file, format!("{moved}\n"))
}

/// The things of a host a job uses, which its reservation holds by name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Things {
    /// Whether it runs in one of the host's simulator devices.
    pub simulator: bool,
    /// Whether it uses the host's Gradle daemons.
    pub gradle: bool,
    /// The access it takes the host's window lock with (window_lock.rs),
    /// when it opens windows.
    pub window: Option<Access>,
}

impl Things {
    /// Whether a job that uses these and a job that uses <other> want one
    /// thing that only one of them can hold: a simulator device, which a job
    /// takes alone, or the windows, when either takes them alone. The Gradle
    /// daemons are shared.
    fn contends_with(self, other: Things) -> bool {
        let windows = match (self.window, other.window) {
            (Some(mine), Some(theirs)) => mine == Access::Exclusive || theirs == Access::Exclusive,
            _ => false,
        };
        (self.simulator && other.simulator) || windows
    }
}

/// What a job asks the records of its hosts for, which the line's rule
/// (`decide`) weighs.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub job: Job,
    /// Where the job stands in line, and whether it is the person's
    /// (`--person`): such a job runs while builds is paused.
    pub standing: Standing,
    /// The things of its host the job uses.
    pub things: Things,
    /// The hosts that can take the job, in the order that breaks a tie: a
    /// remote job lists the hosts other than this Mac first.
    pub hosts: &'a [Capacity],
    /// The host the job prefers when it can take the job: the host of an
    /// agent's own checkout.
    pub preferred: Option<&'a str>,
}

/// What a live job asks for: its request and what names it.
#[cfg_attr(test, derive(Clone, Copy))]
pub struct Ask<'a> {
    pub request: Request<'a>,
    /// What the job is, for a line that names who holds or waits for things:
    /// "bae's mac-1, step test".
    pub what: &'a str,
    /// The worktree the job is for, which the dashboard names beside the job.
    pub worktree: Option<&'a str>,
    /// The live rule the job read when its ask started, which it keeps while
    /// it waits.
    pub rule: Rule,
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

/// The things a job holds on a host until the value drops, which lets the
/// things go and deletes the ledger's record of them.
#[derive(Debug)]
pub struct Reservation {
    path: PathBuf,
    pub host: String,
    /// When its job asked for it and got it, and the cores of its host,
    /// which its tools run with.
    pub grant: Grant,
    /// What its job waited for between its ask and its grant (`WaitClock`).
    waits: Vec<Waited>,
    /// The locks of its things.
    holds: Holds,
    /// Whether the job runs `NICE` below its starter (`lower_priority`): every job but the
    /// person's.
    lowered: bool,
}

/// When a job asked for its reservation and got it, in milliseconds since
/// 1970, and the cores its tools ran with: its host's cores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Grant {
    pub asked_ms: i64,
    pub granted_ms: i64,
    pub tools: u32,
}

impl Grant {
    /// The grant in the columns of <row> from <at> on, in the order of the
    /// fields.
    #[cfg(test)]
    fn from_row(row: &rusqlite::Row, at: usize) -> rusqlite::Result<Grant> {
        Ok(Grant {
            asked_ms: row.get(at)?,
            granted_ms: row.get(at + 1)?,
            tools: row.get(at + 2)?,
        })
    }
}

/// What a live reservation gave its job: its grant and what it waited for
/// before it (`WaitClock`), which the store records
/// (cargo_run_reservation.rs, app_build_step_reservation.rs).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Given {
    pub grant: Grant,
    pub waits: Vec<Waited>,
}

impl Given {
    /// What <reservation> gave its job: its grant, and its waits before it.
    pub fn of(reservation: &Reservation) -> Given {
        Given {
            grant: reservation.grant,
            waits: reservation.waits.clone(),
        }
    }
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
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrantRow {
    pub grant: Grant,
    pub waits_kept: bool,
}

#[cfg(test)]
impl GrantRow {
    /// The grant in the columns of <row> from <at> on: its ask, its grant,
    /// its tools and whether builds kept its waits.
    pub fn from_row(row: &rusqlite::Row, at: usize) -> rusqlite::Result<GrantRow> {
        Ok(GrantRow {
            grant: Grant::from_row(row, at)?,
            waits_kept: row.get(at + 3)?,
        })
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
    #[cfg(test)]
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
/// reasons the first one found.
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

/// Reserves on this Mac a job of kind <job> that uses none of its things: it
/// starts at once, unless builds is paused for it.
pub fn reserve_here_as(
    (places, rule): (&Places, Rule),
    job: Job,
    standing: Standing,
    (what, worktree): (&str, Option<&str>),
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
                things: Things::default(),
                standing,
                hosts: &hosts,
                preferred: None,
            },
            what,
            worktree,
            rule,
        },
        say,
        &crate::lock::takeover_stopped,
    )? {
        Some(held) => Ok(held),
        None => fail!("stopped while waiting for builds to resume"),
    }
}

impl Reservation {
    /// The id that marks the job's processes in their environment
    /// (`ID_VARIABLE`).
    pub fn id(&self) -> String {
        id_of(&self.path)
    }

    /// The cores of its host, which its job's tools run with.
    pub fn cores(&self) -> u32 {
        self.grant.tools
    }

    /// The variables that give the job's commands the cores of its host
    /// (`VARIABLE`) and mark its processes as the job's (`ID_VARIABLE`).
    pub fn variables(&self) -> [(&'static str, String); 2] {
        [
            (VARIABLE, self.grant.tools.to_string()),
            (ID_VARIABLE, self.id()),
        ]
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

    /// A reservation on <host> in the ledger of <places>, as a run of this
    /// process holds it, which ends with the value; its tools run with
    /// <cores>.
    #[cfg(test)]
    pub fn in_ledger_for_test(places: &Places, host: &str, cores: u32) -> Reservation {
        let dir = dir_of(places);
        std::fs::create_dir_all(&dir).unwrap();
        let number = MADE.fetch_add(1, Ordering::SeqCst);
        let path = dir.join(format!("reserved.{}.{number}", std::process::id()));
        std::fs::write(&path, format!("{host}\trun\t\t\t\ta test\t\tnormal\t\t0\n")).unwrap();
        Reservation::for_test(path, host, cores)
    }

    /// A job in the ledger of <places> that waits for <host>'s windows alone,
    /// of the normal priority, until the test ends.
    #[cfg(test)]
    pub fn window_wait_for_test(places: &Places, host: &str) {
        let dir = dir_of(places);
        std::fs::create_dir_all(&dir).unwrap();
        let number = MADE.fetch_add(1, Ordering::SeqCst);
        let path = dir.join(format!("waiting.{:040}.{}.{number}", 1, std::process::id()));
        std::fs::write(
            path,
            format!("normal\txcodebuild\t0\t0\texclusive\ta window step\t\t{host}\t\n"),
        )
        .unwrap();
    }

    /// A reservation on <host> whose tools run with <cores>, whose record is
    /// <path>, which a test wrote.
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
        }
    }
}

impl Drop for Reservation {
    /// A file that stays counts its things as held until its process ends,
    /// which makes the jobs behind it wait, so a failure to remove it says
    /// so. The removal takes the ledger's lock, so that no job reads the
    /// ledger between its look at the record and its removal.
    fn drop(&mut self) {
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
                "builds could not remove {}, which keeps a job on {} in the record until this process ends: {}",
                self.path.display(),
                self.host,
                error.text()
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
    /// `Change`), and each would look again for nothing.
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
    /// A job runs with them.
    Run,
    /// The builds daemon looks at unused devices and daemons to stop them
    /// (simulator_lock.rs `stop_unused`), or setup moves a device.
    Upkeep,
}

impl Use {
    fn word(self) -> &'static str {
        match self {
            Use::Run => "run",
            Use::Upkeep => "upkeep",
        }
    }

    fn parse(word: &str) -> Option<Use> {
        [Use::Run, Use::Upkeep]
            .into_iter()
            .find(|uses| uses.word() == word)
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
    /// What it holds its things for.
    pub uses: Use,
    /// The things it holds.
    pub named: Named,
    pub what: String,
    /// The worktree its job is for, when it is for one.
    pub worktree: Option<String>,
    /// Where its job stood in line, and whether it runs the person's way.
    pub standing: Standing,
    /// When it started, in nanoseconds since 1970.
    pub started: u128,
}

impl Held {
    /// The text of its record in the ledger.
    pub(crate) fn record(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            self.host,
            self.uses.word(),
            self.named.devices.join(","),
            if self.named.gradle { "1" } else { "" },
            access_word(self.named.window),
            field(&self.what),
            field(self.worktree.as_deref().unwrap_or("")),
            self.standing.priority.word(),
            if self.standing.person { "1" } else { "" },
            self.started,
        )
    }
}

/// What a waiting job's latest look found on one of its hosts: why it waits
/// there (`HostNow::why_waits`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Look {
    pub host: String,
    pub reason: WaitReason,
}

/// The text of <looks> in a waiting job's record: each `host:reason`,
/// comma-separated.
fn looks_text(looks: &[Look]) -> String {
    looks
        .iter()
        .map(|look| format!("{}:{}", look.host, look.reason.word()))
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
    fn order(&self) -> Order {
        (self.priority, self.joined, self.pid, self.number)
    }
}

/// The reservations and the waiting jobs, the waiting ones in line order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    pub reserved: Vec<Held>,
    pub waiting: Vec<Waiter>,
}

impl Ledger {
    /// How many jobs run on each host that has a reservation of `Use::Run`.
    pub fn jobs_on(&self) -> HashMap<String, usize> {
        let mut jobs: HashMap<String, usize> = HashMap::new();
        for held in self.reserved.iter().filter(|held| held.uses == Use::Run) {
            *jobs.entry(held.host.clone()).or_default() += 1;
        }
        jobs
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
/// processes (`ID_VARIABLE`): the record's name after `reserved.`.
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
                .find(|held| held.pid == ancestor.pid && held.uses == Use::Run)
        })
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
                    uses,
                    devices,
                    gradle,
                    window,
                    what,
                    worktree,
                    priority,
                    person,
                    started,
                ],
            ) => {
                let person = match *person {
                    "1" => true,
                    "" => false,
                    _ => fail!("{} is not a reservation: {text:?}", path.display()),
                };
                let (Some(uses), Some(window), Some(priority), Ok(started)) = (
                    Use::parse(uses),
                    parse_access(window),
                    Priority::parse(priority),
                    started.parse(),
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
                    uses,
                    named: Named {
                        devices: names_in(devices),
                        gradle: *gradle == "1",
                        window,
                    },
                    what: what.to_string(),
                    worktree: (!worktree.is_empty()).then(|| worktree.to_string()),
                    standing: Standing { priority, person },
                    started,
                });
            }
            (
                Name::Waiting { joined, number },
                [
                    priority,
                    job,
                    simulator,
                    gradle,
                    window,
                    what,
                    worktree,
                    hosts,
                    looks,
                ],
            ) => {
                let (Some(job), Some(priority), Some(window), Some(looks)) = (
                    Job::parse(job),
                    Priority::parse(priority),
                    parse_access(window),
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
                    what: what.to_string(),
                    worktree: (!worktree.is_empty()).then(|| worktree.to_string()),
                    things: Things {
                        simulator: *simulator == "1",
                        gradle: *gradle == "1",
                        window,
                    },
                    hosts: hosts.split(',').map(str::to_string).collect(),
                    looks,
                });
            }
            _ => fail!("{} is no record of the ledger: {text:?}", path.display()),
        }
    }
    ledger.waiting.sort_by_key(Waiter::order);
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

/// One of builds' simulator devices on a host, as a job reads it when it
/// looks for a free one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeviceNow {
    /// Its name: `builds-2`.
    pub(crate) name: String,
    /// Whether builds last saw it booted (simulator_log.rs `last_seen`).
    pub(crate) booted: bool,
}

/// What one host of an ask has now, given the reservations of the ledger
/// and the devices builds last saw there, and the rule the line keeps its
/// devices by.
pub(crate) struct HostNow<'a> {
    host: &'a Capacity,
    /// The reservations there.
    held: Vec<&'a Held>,
    /// The devices of builds there that builds has seen, in number order.
    devices: Vec<DeviceNow>,
    /// How many jobs wait for a simulator device there, and the total of how
    /// long each has waited (the device line, device_line.rs).
    device_line: (usize, std::time::Duration),
    rule: Rule,
}

impl<'a> HostNow<'a> {
    /// What <host> has now, given <ledger>, under <rule>, which the caller
    /// read once (`Rule::live`): the devices builds last saw there.
    fn of(
        places: &Places,
        host: &'a Capacity,
        ledger: &'a Ledger,
        rule: Rule,
    ) -> Result<HostNow<'a>> {
        let devices = crate::simulator_log::last_seen(places, &host.host)?
            .into_iter()
            .map(|device| DeviceNow {
                name: device.name,
                booted: device.booted,
            })
            .collect();
        Ok(HostNow::new(
            host,
            ledger,
            devices,
            rule,
            crate::job_claim::now_nanos(),
        ))
    }

    /// What <host> has given <ledger>, with the devices of builds there, under
    /// <rule>, at <at> (nanoseconds since 1970).
    pub(crate) fn new(
        host: &'a Capacity,
        ledger: &'a Ledger,
        devices: Vec<DeviceNow>,
        rule: Rule,
        at: u128,
    ) -> HostNow<'a> {
        let line: Vec<u128> = ledger
            .waiting
            .iter()
            .filter(|waiter| waiter.things.simulator && waiter.hosts.contains(&host.host))
            .map(|waiter| waiter.joined)
            .collect();
        HostNow {
            host,
            held: ledger
                .reserved
                .iter()
                .filter(|held| held.host == host.host)
                .collect(),
            devices,
            device_line: (line.len(), crate::device_line::total_wait(line, at)),
            rule,
        }
    }

    /// The name of the host.
    pub(crate) fn name(&self) -> &str {
        &self.host.host
    }

    /// The devices any reservation there holds.
    fn held_devices(&self) -> Vec<&str> {
        self.held
            .iter()
            .flat_map(|held| held.named.devices.iter().map(String::as_str))
            .collect()
    }

    /// How many devices are booted or held there, which a job that leases
    /// a shut down device adds one to.
    fn devices_in_use(&self) -> usize {
        let mut names: Vec<&str> = self
            .devices
            .iter()
            .filter(|device| device.booted)
            .map(|device| device.name.as_str())
            .collect();
        names.extend(self.held_devices());
        names.sort_unstable();
        names.dedup();
        names.len()
    }

    /// Whether a job may lease a device that is shut down there, which boots
    /// it (device_line.rs `another_boots`).
    fn may_boot_a_device(&self) -> bool {
        crate::device_line::another_boots(self.devices_in_use(), self.device_line.1, &self.rule)
    }

    /// How long until the device line there reaches the wait that boots
    /// another device (device_line.rs `threshold_in`).
    pub(crate) fn boot_wake(&self) -> Option<std::time::Duration> {
        // The job that asks is in the line, though its record is not in the
        // ledger at its first look.
        let (waiters, line_wait) = self.device_line;
        crate::device_line::threshold_in(
            self.devices_in_use(),
            (waiters.max(1), line_wait),
            &self.rule,
        )
    }

    /// The devices a job tries there, in order, of the first
    /// `Rule::devices_max` device numbers: the booted ones that no
    /// reservation holds; then, only where another device may boot
    /// (`may_boot_a_device`), the other ones builds knows that none holds,
    /// then each number that names none of them, from the lowest.
    pub(crate) fn devices_to_try(&self) -> impl Iterator<Item = String> + '_ {
        let held = self.held_devices();
        let cap = self.rule.devices_max;
        let within = move |name: &str| {
            crate::simulator::device_number(name).is_some_and(|number| number <= cap)
        };
        let free = move |booted: bool| {
            self.devices
                .iter()
                .filter(move |device| {
                    device.booted == booted
                        && within(&device.name)
                        && !self.held_devices().contains(&device.name.as_str())
                })
                .map(|device| device.name.clone())
        };
        let new = (1..=cap)
            .map(crate::simulator::device_name)
            .filter(move |name| {
                !held.contains(&name.as_str())
                    && !self.devices.iter().any(|device| device.name == *name)
            });
        let boots = if self.may_boot_a_device() {
            usize::MAX
        } else {
            0
        };
        free(true).chain(free(false).chain(new).take(boots))
    }

    /// The things of <things> that a reservation holds there in a way that
    /// keeps a job that asks for them out: the windows, held alone or wanted
    /// alone; the Gradle lock, held by a stop of unused daemons; every device
    /// a job may use there.
    pub(crate) fn waits_for(&self, things: Things) -> Things {
        let window = things.window.filter(|wanted| {
            self.held.iter().any(|held| {
                held.named
                    .window
                    .is_some_and(|holds| holds == Access::Exclusive || *wanted == Access::Exclusive)
            })
        });
        Things {
            simulator: things.simulator && self.devices_to_try().next().is_none(),
            gradle: things.gradle
                && self
                    .held
                    .iter()
                    .any(|held| held.uses == Use::Upkeep && held.named.gradle),
            window,
        }
    }

    /// Whether <waiter>, a job ahead in line of a job that uses <things>,
    /// keeps that job off the host: it waits for the host, the two want a
    /// thing only one can hold there (`Things::contends_with`), and the waiter
    /// waits there for no held thing the job does not use, so that what the
    /// job takes leaves the waiter's wait as it is. Each thing so has its own
    /// line: a job waits behind the jobs ahead that want what it wants, and
    /// passes the others.
    fn kept_by(&self, waiter: &Waiter, things: Things) -> bool {
        waiter.hosts.contains(&self.host.host)
            && waiter.things.contends_with(things)
            && !self.waits_for_a_thing_unused(waiter, things)
    }

    /// Whether <waiter> waits there for a thing that a reservation holds
    /// against it (`waits_for`) and that a job that uses <things> does not
    /// use, so that the job can take what it asks for without taking what
    /// the waiter waits for.
    fn waits_for_a_thing_unused(&self, waiter: &Waiter, things: Things) -> bool {
        let waits = self.waits_for(waiter.things);
        (waits.window.is_some() && things.window.is_none())
            || (waits.gradle && !things.gradle)
            || (waits.simulator && !things.simulator)
    }

    /// Why a job that uses <things> and did not start waits for the host:
    /// builds is <paused> for it; the first of its things that a reservation
    /// holds there; a job ahead that <kept> it off; else a lock that a
    /// process outside the ledger holds.
    fn why_waits(&self, things: Things, paused: bool, kept: bool) -> WaitReason {
        let held = self.waits_for(things);
        if paused {
            WaitReason::Paused
        } else if held.window.is_some() {
            WaitReason::Windows
        } else if held.gradle {
            WaitReason::Gradle
        } else if held.simulator {
            WaitReason::Device
        } else if kept {
            WaitReason::Line
        } else {
            WaitReason::Lock
        }
    }
}

/// The lock files that processes outside the ledger hold and that a job
/// waits for, each with the flock mode the job wanted: their release changes
/// nothing in the ledger's folder.
type Unrecorded = Vec<(PathBuf, libc::c_int)>;

/// What a job got of a host's things, or what it waits for.
enum Taken {
    All(Holds),
    Waits(Unrecorded),
}

/// Takes on <now>'s host, for the job <what>, the things of <request> from
/// the lock files of the build volume: the windows with its access, the
/// Gradle daemons shared, and the first device of `HostNow::devices_to_try`
/// that it can lease. Each lock passes to the job's processes, but the
/// Gradle lock, which frees when the job's own process ends. A lock that a
/// process outside the ledger holds is one the job waits for.
fn take(places: &Places, what: &str, request: &Request, now: &HostNow) -> Result<Taken> {
    let host = now.host.host.as_str();
    let mut holds = Holds::default();
    let mut unrecorded = Vec::new();
    if let Some(access) = request.things.window {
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
                    .any(|held| held.uses == Use::Upkeep && held.named.gradle)
                {
                    unrecorded.push((file, libc::LOCK_SH));
                }
                return Ok(Taken::Waits(unrecorded));
            }
        }
    }
    if request.things.simulator {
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
                Err(_) => {
                    unrecorded.push((places.app_simulator_lock_file(host, &device), libc::LOCK_EX))
                }
            }
        }
        if holds.devices.is_empty() {
            return Ok(Taken::Waits(unrecorded));
        }
    }
    Ok(Taken::All(holds))
}

/// Where a job stands in line: its priority, when it began to wait, and the
/// process and number of its record (`Waiter::order`).
pub(crate) type Order = (Priority, u128, i32, u64);

/// Why a job waits for a host at one look: the first of these that keeps it
/// off the host, in this order.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum WaitReason {
    /// builds is paused, and the job is not the person's.
    Paused,
    /// A reservation holds the windows in a way that keeps the job out.
    Windows,
    /// A stop of unused Gradle daemons holds the Gradle lock.
    Gradle,
    /// Reservations hold every device that a job may use there.
    Device,
    /// A job ahead of it in line waits there for a thing it wants too
    /// (`HostNow::kept_by`).
    Line,
    /// A process outside the ledger holds a lock of a thing the job uses.
    Lock,
}

impl WaitReason {
    /// The word for it in the store.
    pub fn word(self) -> &'static str {
        match self {
            WaitReason::Paused => "paused",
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
    pub const ALL: [WaitReason; 6] = [
        WaitReason::Paused,
        WaitReason::Windows,
        WaitReason::Gradle,
        WaitReason::Device,
        WaitReason::Line,
        WaitReason::Lock,
    ];
}

/// What the line decides for a job now.
enum Decision {
    /// The job starts on the host, holding its things.
    Starts(String, Holds),
    /// The job waits: for the lock files of <unrecorded>, which processes
    /// outside the ledger hold, and for its things, with what this look found
    /// on each of its hosts (<looks>, in the order of `Request::hosts`).
    Waits {
        unrecorded: Unrecorded,
        looks: Vec<Look>,
    },
}

/// What the line decides for the job <what> of <request>, which stands at
/// <mine> in <ledger>'s line, given what each of its hosts has now (<now>,
/// in the order of `Request::hosts`): while builds is <paused>, only a
/// person's job starts; a job takes no host that a job ahead of it keeps it
/// off (`HostNow::kept_by`), and starts on the first of the others whose
/// things it takes, the preferred host first, and for a cargo run under a
/// rule that sends it off this Mac (`Rule::cargo_off_this_mac`), this Mac
/// last.
fn decide(
    places: &Places,
    (request, what): (&Request, &str),
    mine: Order,
    ledger: &Ledger,
    now: &[HostNow],
    paused: bool,
) -> Result<Decision> {
    let things = request.things;
    let ahead: Vec<&Waiter> = ledger
        .waiting
        .iter()
        .filter(|waiter| waiter.order() < mine)
        .collect();
    let stopped = paused && !request.standing.person;
    let open = |host: &HostNow| !ahead.iter().any(|waiter| host.kept_by(waiter, things));
    let mut unrecorded = Vec::new();
    if !stopped {
        let mut order: Vec<&HostNow> = now.iter().filter(|host| open(host)).collect();
        // A stable sort keeps the order of the hosts on a tie.
        order.sort_by_key(|host| {
            (
                request.preferred != Some(host.name()),
                host.rule.cargo_off_this_mac
                    && request.job == Job::Cargo
                    && host.name() == crate::host::LOCAL,
            )
        });
        for host in order {
            match take(places, what, request, host)? {
                Taken::All(holds) => return Ok(Decision::Starts(host.name().to_string(), holds)),
                Taken::Waits(files) => unrecorded.extend(files),
            }
        }
    }
    Ok(Decision::Waits {
        unrecorded,
        looks: now
            .iter()
            .map(|host| Look {
                host: host.name().to_string(),
                reason: host.why_waits(things, stopped, !open(host)),
            })
            .collect(),
    })
}

/// Joins the line, waits until a host of <ask> has its things free, and
/// returns the reservation. <say> says that the job waits, at first and
/// again each minute. Returns None when <stopped> says a takeover stopped
/// this build while it waited. A stop signal fails the wait.
pub fn reserve(
    places: &Places,
    ask: &Ask,
    say: &dyn Fn(String),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Reservation>> {
    let request = &ask.request;
    if request.hosts.is_empty() {
        fail!("no host can take {}", ask.what);
    }
    let (dir, lock) = open(places)?;
    drop(lock);
    let pid = std::process::id();
    let number = MADE.fetch_add(1, Ordering::SeqCst);
    let joined = crate::job_claim::now_nanos();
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
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t",
            request.standing.priority.word(),
            request.job.word(),
            flag(request.things.simulator),
            flag(request.things.gradle),
            access_word(request.things.window),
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
    let mut clock = WaitClock::default();
    loop {
        let exits: Vec<i32>;
        let unrecorded: Unrecorded;
        // When a job in the device line waits for the line's total wait to
        // reach what boots another device, the wait ends then.
        let mut wake: Option<std::time::Duration> = None;
        {
            let lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
            let ledger = read_locked(&dir, &lock)?;
            let mine = (request.standing.priority, joined, pid as i32, number);
            let ahead = ledger
                .waiting
                .iter()
                .filter(|waiter| waiter.order() < mine)
                .count();
            let now = request
                .hosts
                .iter()
                .map(|host| HostNow::of(places, host, &ledger, ask.rule))
                .collect::<Result<Vec<_>>>()?;
            // Read under the ledger's lock, which `pause::set` takes too, so
            // a job that waits in line when builds is paused takes nothing.
            // A person's job runs through the pause.
            let paused = crate::pause::read(places)?;
            let decision = decide(
                places,
                (request, ask.what),
                mine,
                &ledger,
                &now,
                paused.is_some(),
            )?;
            let looked_ms = millis(crate::job_claim::now_nanos());
            match decision {
                Decision::Starts(host, holds) => {
                    clock.look(looked_ms, &[]);
                    let id = format!("{pid}.{number}");
                    let path = dir.join(format!("reserved.{id}"));
                    let held = Held {
                        pid: pid as i32,
                        id,
                        host,
                        uses: Use::Run,
                        named: holds.named(request.things.window),
                        what: ask.what.to_string(),
                        worktree: ask.worktree.map(str::to_string),
                        standing: request.standing,
                        started: crate::job_claim::now_nanos(),
                    };
                    crate::whole_file::write(&path, held.record())?;
                    let cores = request
                        .hosts
                        .iter()
                        .find(|capacity| capacity.host == held.host)
                        .expect("the job starts on one of its hosts")
                        .cores;
                    let reservation = Reservation::start(
                        path,
                        (&held, holds, cores),
                        (joined, std::mem::take(&mut clock).waits()),
                    );
                    drop(lock);
                    drop(pending);
                    return Ok(Some(reservation));
                }
                Decision::Waits {
                    unrecorded: files,
                    looks,
                } => {
                    clock.look(looked_ms, &looks);
                    pending.rewrite(looks)?;
                    let now_seconds = crate::job_claim::now_nanos() as i64 / 1_000_000_000;
                    if said.is_none_or(|at| now_seconds - at >= SAY_EVERY_SECONDS)
                        || paused.is_some() != said_paused
                    {
                        said = Some(now_seconds);
                        said_paused = paused.is_some();
                        if let Some(pause) = &paused {
                            say(format!("{}: {}", ask.what, pause.line()));
                        } else {
                            say(format!(
                                "{}: {} ahead in line, and no host has {} free ({})",
                                ask.what,
                                ahead,
                                things_words(request.things),
                                describe(
                                    &ledger,
                                    &now.iter().map(|now| now.host).collect::<Vec<_>>()
                                )
                            ));
                        }
                    }
                    if request.things.simulator {
                        wake = now.iter().filter_map(HostNow::boot_wake).min();
                    }
                    exits = ledger.reserved.iter().map(|held| held.pid).collect();
                    unrecorded = files;
                }
            }
        }
        for (file, mode) in &unrecorded {
            change.watch_lock(file, *mode)?;
        }
        let deadline = wake.map(|after| std::time::Instant::now() + after);
        if !change.wait(&exits, ask.what, stopped, deadline)? {
            return Ok(None);
        }
    }
}

impl Reservation {
    /// The reservation of <held>, whose record is <path> in the ledger's
    /// folder, with the locks of its things (<holds>), on a host of <cores>
    /// cores, which its job asked for at <asked> (nanoseconds since 1970)
    /// and got after it waited <waits>.
    fn start(
        path: PathBuf,
        (held, holds, cores): (&Held, Holds, u32),
        (asked, waits): (u128, Vec<Waited>),
    ) -> Reservation {
        // The person's own jobs keep the priority they have.
        let lowered = held.standing.priority != Priority::Person;
        if lowered {
            lower_priority();
        }
        Reservation {
            path,
            host: held.host.clone(),
            grant: Grant {
                asked_ms: millis(asked),
                granted_ms: millis(held.started),
                tools: cores,
            },
            waits,
            holds,
            lowered,
        }
    }
}

/// The words that name the things a job uses: "a simulator device, the
/// Gradle daemons and the windows".
fn things_words(things: Things) -> String {
    let named: Vec<String> = [
        things.simulator.then_some("a simulator device"),
        things.gradle.then_some("the Gradle daemons"),
        things.window.map(|access| match access {
            Access::Shared => "the windows, shared",
            Access::Exclusive => "the windows alone",
        }),
    ]
    .into_iter()
    .flatten()
    .map(str::to_string)
    .collect();
    crate::text::and_list(&named)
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
}

/// Holds the things of <host> that <what>, the builds daemon's stop of unused
/// devices and daemons or setup's move of a device, looks at, when no job
/// holds them: each of the <devices> that no reservation holds and no other
/// process leases, and the Gradle lock exclusively when <gradle> says so,
/// but not while a job uses the daemons or waits for them. The reservation,
/// of `Use::Upkeep`, names what it holds and lets each lock go as it drops,
/// keeping the time of its last use. A simulator job that waits meanwhile
/// waits for the devices it holds.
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
    })
}

/// The reservation of `Use::Upkeep` on <host> for <what> that holds
/// <holds>, written to the ledger's folder <dir> under its lock, which the
/// caller holds: its drop lets each lock go, then takes the folder's lock to
/// remove its record.
fn upkeep_hold(dir: &Path, host: &str, what: &str, holds: Holds) -> Result<Reservation> {
    let pid = std::process::id();
    let number = MADE.fetch_add(1, Ordering::SeqCst);
    let path = dir.join(format!("reserved.{pid}.{number}"));
    let held = Held {
        pid: pid as i32,
        id: format!("{pid}.{number}"),
        host: host.to_string(),
        uses: Use::Upkeep,
        named: holds.named(None),
        what: what.to_string(),
        worktree: None,
        standing: Standing::waits(Priority::Normal),
        started: crate::job_claim::now_nanos(),
    };
    crate::whole_file::write(&path, held.record())?;
    Ok(Reservation {
        path,
        host: host.to_string(),
        // An upkeep hold takes what is free at once, and runs no tools.
        grant: Grant {
            asked_ms: millis(held.started),
            granted_ms: millis(held.started),
            tools: 0,
        },
        waits: Vec::new(),
        holds,
        lowered: false,
    })
}

/// Whether a job that uses <things> would start on <host> now, by the ledger
/// and under <rule>: the things are free there and no job ahead waits there
/// for one of them, as `reserve` admits a job that joins the line now.
pub fn starts_on(places: &Places, host: &Capacity, things: Things, rule: Rule) -> Result<bool> {
    let ledger = read(places)?;
    let now = HostNow::of(places, host, &ledger, rule)?;
    Ok(now.waits_for(things) == Things::default()
        && !ledger
            .waiting
            .iter()
            .any(|waiter| now.kept_by(waiter, things)))
}

/// Each host of <hosts> with what holds its things, and the jobs that run
/// there: "m1 runs 2 jobs (bae's mac-1, step test: builds-1 and the windows;
/// builds cargo test in side-2)".
fn describe(ledger: &Ledger, hosts: &[&Capacity]) -> String {
    hosts
        .iter()
        .map(|host| {
            // The jobs in the order they started, then of their ids
            // (`<pid>.<n>`), whatever order the folder lists them in.
            let mut on_host: Vec<&Held> = ledger
                .reserved
                .iter()
                .filter(|held| held.host == host.host)
                .collect();
            on_host.sort_by_key(|held| {
                let id = held
                    .id
                    .split_once('.')
                    .and_then(|(pid, n)| Some((pid.parse::<u64>().ok()?, n.parse::<u64>().ok()?)));
                (held.started, id, held.id.clone())
            });
            let holders: Vec<String> = on_host
                .into_iter()
                .map(|held| {
                    let things: Vec<String> = held
                        .named
                        .devices
                        .iter()
                        .cloned()
                        .chain(held.named.gradle.then(|| "the Gradle daemons".to_string()))
                        .chain(held.named.window.map(|_| "the windows".to_string()))
                        .collect();
                    let upkeep = match held.uses {
                        Use::Run => "",
                        Use::Upkeep => ", an upkeep hold",
                    };
                    if things.is_empty() {
                        format!("{}{upkeep}", held.what)
                    } else {
                        format!("{}{upkeep}: {}", held.what, crate::text::and_list(&things))
                    }
                })
                .collect();
            let jobs = ledger.jobs_on().get(&host.host).copied().unwrap_or(0);
            format!(
                "{} runs {}{}",
                host.host,
                crate::text::counted(jobs, "job", "jobs"),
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

/// The lines that say, for each of <hosts>, what holds its things, how many
/// jobs run there, and which jobs wait for it: for `builds host list`.
pub fn lines(places: &Places, hosts: &[Capacity]) -> Result<Vec<String>> {
    // The command that prints it (`host list`) holds no state use, so it
    // fails on a ledger that an install moved.
    crate::install_gate::require_this_format(places)?;
    let ledger = if dir_of(places).is_dir() {
        read(places)?
    } else {
        Ledger::default()
    };
    Ok(hosts
        .iter()
        .map(|host| {
            let mut line = describe(&ledger, &[host]);
            let waiting: Vec<String> = ledger
                .waiting
                .iter()
                .filter(|waiter| waiter.hosts.contains(&host.host))
                .map(|waiter| format!("{} ({})", waiter.what, waiter.job.word()))
                .collect();
            if !waiting.is_empty() {
                line.push_str(&format!("; waiting: {}", waiting.join(", ")));
            }
            line
        })
        .collect())
}

#[cfg(test)]
#[path = "reservations_tests.rs"]
mod tests;
