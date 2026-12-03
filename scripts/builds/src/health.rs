//! `builds health`: what on this machine is stuck or needs acting on, for a
//! coordinator that checks every few minutes. It reads; the one thing it
//! keeps is its own record of sccache's finished compiles, to tell next time
//! whether the server finished any since. Before it reads, it fixes what a
//! command fixes (`health_fix`): it releases idle claims, sends the judge
//! again the findings that waited for a settle and reached it in no message,
//! and forgets a judge whose session ended.
//!
//! A text run marks each needs-action line that the same caller's last text run
//! did not print (`health_new`).
//!
//! Health exits 1 when work has stopped moving or another finding needs action.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::cargo_place::RemoteRun;
use crate::checkout::{Root, parallel_map};
use crate::claim::Claim;
use crate::design_run::{DesignCommand, DesignRun};
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::holder_run::{HolderRun, RunTimes};
use crate::host::Host;
use crate::lane::Lane;
use crate::lists::held::{DesignApproval, DesignWait};
use crate::lists::store::{Loaded, Store, load_stores, stores};
use crate::places::DiskSpace;
use crate::procs::{
    BUILD_NAMES, BuildProcess, Place, Process, Processes, args, build_processes, cores, live_args,
    live_place_of_process, load_average, locked_files, place_of_process, usage,
};
use crate::review::verdicts::Judging;
use crate::shells::Shells;
use crate::side_git::SideRead;
use crate::text::{human, local_minute, minutes_since};
use crate::tool::Tool;

/// An sccache client waiting this long is worth a look.
const CLIENT_MINUTES: i64 = 10;

/// What git said of a side worktree, or what it said when the read failed.
pub type GitRead = std::result::Result<SideRead, String>;

/// What a finding is about, so the dashboard shows the ones nothing else on
/// its page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingKind {
    Disk,
    Sccache,
    Shells,
    /// A worktree with commits waiting to land and no claim.
    Unclaimed,
    /// A local branch with commits waiting to land that no worktree checks
    /// out and no open item names.
    Branch,
    /// Work that has made no progress for the configured interval.
    Still,
    /// A project's findings wait for a settle and builds reaches no judge.
    Judge,
    Lists,
    /// A worktree whose claim file cannot be read.
    Claim,
    /// A process with a lot of CPU time that looks stuck.
    Busy,
    /// A build host that refuses work, lacks something builds sets up
    /// there, or shows a system alert in front of every app.
    Host,
    /// No dashboard runs.
    Dashboard,
    /// A process whose arguments builds could not read.
    Processes,
    /// A project's main checkout whose main lacks commits that origin/main
    /// has (main_checkout.rs).
    MainCheckout,
    /// A host whose cores sit idle while the queue holds open work, or whose
    /// load is over its band (host_load.rs).
    Load,
    /// A host near its limit of processes per user (proc_limit.rs).
    ProcessLimit,
    /// No cleanup finished lately (cleanup.rs).
    Prune,
    /// A process whose caller is gone (orphans.rs).
    Orphan,
    /// The build volume keeps a history of its file events (fsevents_log.rs).
    EventLog,
    /// A repo's cached shots runs that branches waiting to land need take
    /// more than the cache's cap (shots_cache.rs).
    ShotsCache,
    /// An implementing agent that runs another model than the implementation
    /// tier's (model_tier.rs).
    Model,
    /// The record of the lines the caller's last run printed cannot be read
    /// (health_new.rs).
    LastRun,
    /// A build that holds the lock of a checkout its lane no longer has.
    Lock,
    /// A lane whose app origin/main failed to build (main_broken.rs).
    MainBuild,
}

/// What a finding says, and the command it suggests running, if any. The
/// text names no command: a text that suggests one ends with the words that
/// lead into it ("stop it with"), and `line` puts the command after them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advice {
    pub text: String,
    pub command: Option<String>,
}

impl Advice {
    /// A finding that suggests no command.
    pub fn said(text: String) -> Advice {
        Advice {
            text,
            command: None,
        }
    }

    /// A finding that suggests <command>.
    pub fn run(text: String, command: String) -> Advice {
        Advice {
            text,
            command: Some(command),
        }
    }

    /// The text followed by its command, as `builds health` prints it.
    pub fn line(&self) -> String {
        match &self.command {
            Some(command) => format!("{} `{command}`", self.text),
            None => self.text.clone(),
        }
    }
}

/// One line of what needs acting on: what it is about, and what it says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub kind: FindingKind,
    #[serde(flatten)]
    pub advice: Advice,
}

impl Finding {
    pub fn new(kind: FindingKind, advice: Advice) -> Finding {
        Finding { kind, advice }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Health {
    pub generated_at: i64,
    pub load: [f64; 3],
    pub cores: usize,
    #[serde(flatten)]
    pub disk: DiskSpace,
    pub sccache: SccacheHealth,
    pub shells: Shells,
    pub worktrees: Vec<WorktreeHealth>,
    pub locks: Vec<LockHealth>,
    /// Each lane's one queue.
    pub queues: Vec<LaneQueue>,
    /// Each host's reserved and total cores, and the jobs that wait for them
    /// (reservations.rs), one line each.
    pub reserved_cores: Vec<String>,
    /// What needs acting on, one line each; empty when nothing does.
    pub findings: Vec<Finding>,
    /// The work with commits waiting to land and no claim, one entry for
    /// each: the dashboard's Leftover work list. The `Unclaimed` and
    /// `Branch` findings say the same in words.
    pub leftover: Vec<Leftover>,
    /// Whether the coordinator's schedule has open work or worktree state
    /// to watch.
    pub schedule_needed: bool,
}

impl Health {
    /// What this reading holds of the claimed worktree at <path>.
    pub fn worktree(&self, path: &str) -> Option<&WorktreeHealth> {
        self.worktrees.iter().find(|tree| tree.path == path)
    }
}

/// One piece of work with commits waiting to land and no claim, or an
/// unclaimed worktree whose commits git could not be read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reading", rename_all = "kebab-case")]
pub enum Leftover {
    Waiting {
        /// The worktree's label, or the repo and branch of a loose branch.
        name: String,
        commits: usize,
        /// When the oldest of its commits was made, seconds since 1970.
        since: i64,
    },
    Unread {
        name: String,
        /// What git said.
        error: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SccacheHealth {
    pub server: SccacheServer,
    /// Clients waiting CLIENT_MINUTES or more.
    pub waiting: Vec<Client>,
}

/// What health read of the sccache server on this Mac.
#[derive(Clone, Serialize, Deserialize)]
pub enum SccacheServer {
    /// No process listens on sccache's port.
    Silent,
    /// A server listens, and reading its stats failed with this error.
    Unread(String),
    /// The server's count of executed compiles now ("Compile requests
    /// executed"), and the reading compared against: the newest one at least
    /// `sccache_readings::READING_MINUTES` old.
    Read {
        executed: u64,
        compared: Option<crate::sccache_readings::Reading>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Client {
    pub pid: i32,
    pub minutes: i64,
    pub cpu_seconds: f64,
    pub checkout: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct WorktreeHealth {
    pub checkout: String,
    pub path: String,
    pub claim: Claim,
    pub branch: Option<String>,
    pub git: GitRead,
    /// When the worktree last moved.
    pub moved_at: i64,
    /// Whether automatic release may consider this claim after its idle limit.
    pub idle_for_release: bool,
    pub design_approval: Option<DesignApproval>,
    pub landing: Option<Advice>,
    pub building: Vec<BuildProcess>,
    /// Its `builds cargo` runs whose cargo runs on another host.
    pub remote_runs: Vec<RemoteRun>,
    /// The `builds app-build` requests that build for it
    /// (`AppBuildRun::builds_for`).
    pub app_builds: Vec<AppBuildRun>,
    /// The `builds land` processes that land in it, running or waiting for
    /// another landing.
    pub landings: Vec<LandingRun>,
    /// The design records and board comparisons that run in it.
    pub design_runs: Vec<DesignRun>,
    /// The holder of an app lock building for this worktree in the app
    /// checkout (`Holder::builds_for`).
    pub app_build: Option<i32>,
    /// Its app builds that wait in a lane's queue (`Queued::builds_for`).
    pub in_line: Vec<InLine>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LockHealth {
    pub repo: String,
    /// The app lane the lock is for.
    pub lane: Lane,
    /// The app checkout (side-N) the lock is for.
    pub checkout: String,
    pub path: String,
    /// False for a lock file of a checkout that left the lane's set: a build
    /// that holds it keeps no checkout.
    pub in_set: bool,
    pub holder: Option<Holder>,
}

/// The one queue of a repo's lane: those waiting for whichever of the lane's
/// locks frees first, next first.
#[derive(Clone, Serialize, Deserialize)]
pub struct LaneQueue {
    pub repo: String,
    pub lane: Lane,
    pub queue: Vec<Queued>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Queued {
    pub pid: i32,
    pub allowed: crate::lock::Where,
    pub minutes: i64,
    pub command: String,
    /// The checkout its working directory is in.
    pub started_from: Option<String>,
    /// The commit it builds, when it is a lane's process of a `builds
    /// app-build` request (`app_build::lane_requested`).
    pub commit: Option<String>,
}

/// An app build for a worktree that waits in a lane's queue: the queue's
/// repo and lane, the waiting process, and its place in line.
#[derive(Clone, Serialize, Deserialize)]
pub struct InLine {
    pub repo: String,
    pub lane: Lane,
    pub pid: i32,
    /// 1 for the next to take a lock.
    pub place: usize,
    /// How many wait in the queue.
    pub of: usize,
}

impl Queued {
    /// Does it build for the worktree <label> at <git>? When it was run from
    /// there, or it builds a commit of that worktree's own (`SideRead::owns`).
    fn builds_for(&self, label: &str, git: &GitRead) -> bool {
        self.started_from.as_deref() == Some(label)
            || self
                .commit
                .as_deref()
                .is_some_and(|commit| git.as_ref().is_ok_and(|git| git.owns(commit)))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Holder {
    pub pid: i32,
    pub minutes: i64,
    pub command: String,
    /// What it runs: its children's commands.
    pub running: Vec<String>,
    /// The checkout its working directory is in: for `builds lock`, the
    /// worktree it was run from.
    pub started_from: Option<String>,
    /// The app checkout's HEAD while it holds the lock: the commit it builds.
    pub app_head: Option<String>,
    /// Does the `builds lock`, `build-app` or `app-build` process that took
    /// the lock still run? False when only processes it started still have
    /// the lock file open: the build is over and what is left keeps the lock.
    pub driver_running: bool,
    /// How long the build waited for the lock, how long it has built, and
    /// the step it runs, from the record it keeps beside the lock
    /// (holder_run.rs); None when the process that took the lock has kept no
    /// record or no longer runs.
    pub run: Option<RunTimes>,
}

/// A `builds app-build` request that runs: the process that the person or
/// agent started. Each lane's process waits in that lane's queue and then
/// builds in an app checkout here or on another host, and the request waits
/// until every lane's process ends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppBuildRun {
    pub pid: i32,
    pub repo: String,
    /// The ref the request builds: the branch (or commit) that whoever ran
    /// `builds app-build` gave it.
    pub reference: String,
    /// The checkout its working directory is in.
    pub started_from: Option<String>,
}

/// A `builds land` process that lands in a worktree: running, or waiting for
/// the turn of another landing (land_turns.rs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LandingRun {
    pub pid: i32,
    /// Index into the places it was placed among.
    #[serde(skip)]
    pub place: usize,
    pub waits: LandingWait,
    /// The branch that the landing holding the worktree's turn started on
    /// (`land_turns::WorktreeTurn::branch`).
    pub branch: Option<String>,
}

/// Whether a landing waits for another, from the turn files (land_turns.rs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum LandingWait {
    /// No other landing holds a turn it takes.
    Nothing,
    /// The landing that holds the turn it takes.
    For(crate::land_turns::TurnWait),
    /// Builds could not read the turn files, and `Machine::unread` says why.
    Unread,
}

/// The branch a worktree works on: the one its landing lands, which stays
/// the worktree's while the landing checks out other commits there, else the
/// one <checked_out> there.
fn branch_at_work<'a>(landings: &'a [LandingRun], checked_out: Option<&'a str>) -> Option<&'a str> {
    landings
        .iter()
        .find_map(|landing| landing.branch.as_deref())
        .or(checked_out)
}

/// A command that a worktree's agent runs, or waits on, to take its branch
/// to main.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchRun {
    Landing,
    AppBuild,
    Design(DesignCommand),
}

impl WorktreeHealth {
    /// The branch the worktree works on (`branch_at_work`).
    pub fn branch_at_work(&self) -> Option<&str> {
        branch_at_work(&self.landings, self.branch.as_deref())
    }

    /// Its landings, app build requests, design records and board
    /// comparisons, each with its process id.
    pub fn branch_runs(&self) -> impl Iterator<Item = (BranchRun, i32)> + '_ {
        self.landings
            .iter()
            .map(|run| (BranchRun::Landing, run.pid))
            .chain(
                self.app_builds
                    .iter()
                    .map(|run| (BranchRun::AppBuild, run.pid)),
            )
            .chain(
                self.design_runs
                    .iter()
                    .map(|run| (BranchRun::Design(run.command), run.pid)),
            )
    }
}

impl AppBuildRun {
    /// Does it build for the worktree <label> of <repo>, which works on
    /// <branch> (`branch_at_work`)? When it builds that branch, or it was run
    /// from there.
    fn builds_for(&self, label: &str, repo: &str, branch: Option<&str>) -> bool {
        self.started_from.as_deref() == Some(label)
            || (self.repo == repo && Some(self.reference.as_str()) == branch)
    }
}

impl Holder {
    /// Does it build for the worktree <label> at <git>? When it was run from
    /// there, or the app checkout is at a commit of that worktree's own (one
    /// origin/main has no copy of), as when it was run from elsewhere or its
    /// `builds lock` was killed and a process of its build holds the lock.
    fn builds_for(&self, label: &str, git: &GitRead) -> bool {
        self.started_from.as_deref() == Some(label)
            || self
                .app_head
                .as_deref()
                .is_some_and(|head| git.as_ref().is_ok_and(|git| git.owns(head)))
    }
}

/// A repo's app lock for one of a lane's app checkouts, and that checkout.
pub struct AppLock {
    pub repo: String,
    pub lane: Lane,
    /// The app checkout (side-N) the lock is for.
    pub checkout: String,
    /// Whether the lane's set has the checkout.
    pub in_set: bool,
    pub path: PathBuf,
    /// The record its holder keeps of its run (holder_run.rs).
    pub run_file: PathBuf,
    /// The app checkout's top, when it is a live checkout.
    pub app_top: Option<PathBuf>,
}

fn command_line(pid: i32) -> String {
    let line = args(pid).unwrap_or_default().join(" ");
    if line.chars().count() > 200 {
        format!("{}…", line.chars().take(200).collect::<String>())
    } else {
        line
    }
}

/// What the processes and sccache say now: the part of health a daemon
/// samples while a page is open, and a command reads once.
#[derive(Clone, Serialize, Deserialize)]
pub struct Machine {
    pub at: i64,
    pub load: [f64; 3],
    pub cores: usize,
    /// Build processes, each placed in one of the places it was sampled
    /// with.
    pub builds: Vec<BuildProcess>,
    /// `builds cargo` runs that use another host, each placed in the place
    /// of its `builds cargo` process.
    pub remote_runs: Vec<RemoteRun>,
    /// The `builds app-build` requests that run.
    pub app_builds: Vec<AppBuildRun>,
    /// The `builds land` processes that run, including those that wait for
    /// another landing.
    pub landings: Vec<LandingRun>,
    /// The design commands that run in a place (design_run.rs).
    pub design_runs: Vec<DesignRun>,
    /// What builds could not read of the processes it needed, one line each.
    pub unread: Vec<String>,
    /// The `git commit`s that run, which keep their worktree from being free.
    pub commits: crate::procs::GitCommits,
    pub sccache: SccacheHealth,
    pub shells: Shells,
    /// The agent processes that work in a place (model_tier.rs).
    pub agents: Vec<crate::model_tier::Agent>,
    /// The Claude Code sessions that run (claude_sessions.rs).
    pub claude_sessions: Vec<crate::claude_sessions::Running>,
    pub locks: Vec<LockHealth>,
    pub queues: Vec<LaneQueue>,
    /// Each host's reserved and total cores, and the jobs that wait for them
    /// (reservations.rs), one line each.
    pub reserved_cores: Vec<String>,
}

/// What the sccache server on this Mac says now: its count of executed
/// compiles and the newest reading of that server at least
/// `sccache_readings::READING_MINUTES` old; this reading joins the record
/// when the newest of this Mac in it is a minute old or more
/// (sccache_readings.rs).
pub fn sccache_reading(
    system: &crate::system::System,
    home: &Path,
    now: i64,
) -> Result<SccacheServer> {
    use crate::sccache_readings::{Reading, compared, read, record, write};
    let Some(server) = crate::sccache::listener(system)? else {
        return Ok(SccacheServer::Silent);
    };
    let stats = match crate::sccache::running_stats() {
        Ok(stats) => stats,
        Err(error) => return Ok(SccacheServer::Unread(error.text())),
    };
    let server = server as i32;
    let mut readings = read(home)?;
    let before = compared(&readings, crate::host::LOCAL, server, now).cloned();
    if record(
        &mut readings,
        Reading::of(crate::host::LOCAL, server, now, &stats),
    ) {
        write(home, &readings)?;
    }
    Ok(SccacheServer::Read {
        executed: stats.executed,
        compared: before,
    })
}

/// Reads the processes now: build processes placed in <places>, the
/// `builds cargo` runs there that use one of <hosts>, the `builds app-build`
/// requests, sccache's waiting clients, agent shells, and the holders of
/// <locks> (each repo's app.lock).
/// <sccache> is a `sccache_reading`.
pub fn sample(
    places: &[Place],
    hosts: &[Host],
    locks: &[AppLock],
    machine: &crate::places::Places,
    now: i64,
    sccache: SccacheServer,
) -> Result<Machine> {
    let processes = Processes::read()?;
    let builds = build_processes(&processes, places, &BUILD_NAMES);
    let (remote_runs, mut unread) = crate::cargo_place::remote_runs(&processes, places, hosts);
    let mut app_builds = Vec::new();
    let mut landings = Vec::new();
    let mut design_runs = Vec::new();
    for process in processes.list.iter().filter(|p| p.name == "builds") {
        let argv = match live_args(process.pid) {
            Ok(Some(argv)) => argv,
            Ok(None) => continue,
            Err(error) => {
                unread.push(format!(
                    "{error}, so health cannot tell whether it is a `builds app-build` request, a landing or a design command"
                ));
                continue;
            }
        };
        if let Some(requested) = crate::app_build::requested(&argv) {
            match requested {
                Ok((repo, reference)) => app_builds.push(AppBuildRun {
                    pid: process.pid,
                    repo,
                    reference,
                    started_from: started_from(places, process.pid),
                }),
                Err(fail) => unread.push(format!(
                    "process {} runs `builds app-build` with words this builds does not read ({}), so health cannot tell what it builds",
                    process.pid,
                    fail.text().lines().next().unwrap_or("")
                )),
            }
        } else if let Some(command) = DesignCommand::of(&argv) {
            let started_by_builds = processes
                .list
                .iter()
                .any(|parent| parent.pid == process.ppid && parent.name == "builds");
            if started_by_builds {
                continue;
            }
            match live_place_of_process(places, process.pid) {
                Ok(Some(place)) => design_runs.push(DesignRun {
                    pid: process.pid,
                    place,
                    command,
                }),
                Ok(None) => {}
                Err(error) => unread.push(format!(
                    "{error}, so health cannot tell which worktree its {} runs in",
                    command.word()
                )),
            }
        } else if let Some(worktree) = crate::land_turns::landing_worktree(process.pid, &argv) {
            let worktree = match worktree {
                Ok(worktree) => worktree,
                Err(text) => {
                    unread.push(text);
                    continue;
                }
            };
            if let Some(place) = crate::procs::place_of(places, &worktree) {
                let (waits, branch) = match crate::land_turns::read_turn(&worktree, process.pid) {
                    Ok(turn) => (
                        turn.waits.map_or(LandingWait::Nothing, LandingWait::For),
                        turn.branch,
                    ),
                    Err(error) => {
                        unread.push(format!(
                            "{}, so health cannot tell which branch the landing of process {} lands, or whether it waits for another",
                            error.text(),
                            process.pid
                        ));
                        (LandingWait::Unread, None)
                    }
                };
                landings.push(LandingRun {
                    pid: process.pid,
                    place,
                    waits,
                    branch,
                });
            }
        }
    }
    let mut waiting = Vec::new();
    for process in &processes.list {
        if process.name != "sccache" || minutes_since(now, process.started) < CLIENT_MINUTES {
            continue;
        }
        // The server runs with no arguments; a client names its compiler.
        if args(process.pid).is_none_or(|argv| argv.len() < 2) {
            continue;
        }
        let checkout = builds
            .iter()
            .find(|b| b.pid == process.pid)
            .map(|b| places[b.place].label.clone());
        waiting.push(Client {
            pid: process.pid,
            minutes: minutes_since(now, process.started),
            cpu_seconds: usage(process.pid).map(|(cpu, _)| cpu).unwrap_or(0.0),
            checkout,
        });
    }
    waiting.sort_by_key(|c| std::cmp::Reverse(c.minutes));
    let mut held = Vec::new();
    for AppLock {
        repo,
        lane,
        checkout,
        in_set,
        path,
        run_file,
        app_top,
    } in locks
    {
        if !path.is_file() {
            continue;
        }
        let shown = path.display().to_string();
        let real = std::fs::canonicalize(path).unwrap_or(path.clone());
        // A process holds the lock when it holds a `flock` on the lock's
        // file. A process that only has the file open, as a build does while
        // it waits for the lock or a command does to read whether it is
        // held, holds nothing.
        let holds = |pid: i32| {
            locked_files(pid)
                .iter()
                .any(|locked| *locked == real || locked == path)
        };
        // `builds lock <repo> ...`, `builds build-app <repo> ...` and
        // `builds app-build <repo> ...`: the one that holds the lock's file
        // holds it; the others wait in its queue.
        let mut holding = processes
            .list
            .iter()
            .filter(|p| p.name == "builds")
            .find(|process| {
                let locking = |argv: Vec<String>| {
                    use crate::command::Command;
                    let words = crate::ack::agent::without_flag(&argv);
                    words.get(1..).and_then(Command::of).is_some_and(|parsed| {
                        matches!(
                            parsed.command,
                            Command::Lock
                                | Command::BuildApp
                                | Command::AppBuild(crate::command::app_build::Build)
                        ) && parsed.rest.first() == Some(&repo.as_str())
                    })
                };
                args(process.pid).is_some_and(locking) && holds(process.pid)
            });
        // The foreground guard, an external `builds lock` command or an
        // app-checkout reset can still hold the lock. Only scan other
        // processes when a lock is taken.
        let driver_running = holding.is_some();
        if holding.is_none() {
            match crate::flock::is_held(path) {
                Ok(true) => holding = topmost(&processes, machine.uid, holds),
                Ok(false) => {}
                Err(error) => unread.push(error.text()),
            }
        }
        let run = match holding.filter(|_| driver_running) {
            None => None,
            Some(process) => match HolderRun::read(run_file) {
                Ok(record) => record.filter(|record| record.pid == process.pid),
                Err(error) => {
                    unread.push(error.text());
                    None
                }
            },
        };
        let holder = holding.map(|process| Holder {
            pid: process.pid,
            minutes: minutes_since(now, process.started),
            command: command_line(process.pid),
            running: processes
                .children(process.pid)
                .map(|child| command_line(child.pid))
                .collect(),
            started_from: started_from(places, process.pid),
            app_head: app_top.as_deref().and_then(head_of),
            driver_running,
            run: run.as_ref().map(|record| record.times(now)),
        });
        held.push(LockHealth {
            repo: repo.clone(),
            lane: *lane,
            checkout: checkout.clone(),
            path: shown,
            in_set: *in_set,
            holder,
        });
    }
    let mut queues: Vec<LaneQueue> = Vec::new();
    for AppLock {
        repo, lane, path, ..
    } in locks
    {
        if queues.iter().any(|q| q.repo == *repo && q.lane == *lane) {
            continue;
        }
        // `Queue::waiting` is the tickets whose builds hold no lock.
        let in_line = match path.parent().and_then(|locks_dir| locks_dir.parent()) {
            Some(repo_dir) => {
                match crate::queue::Queue::in_repo_dir(repo_dir, machine.claude_sessions(), *lane)
                    .waiting()
                {
                    Ok(in_line) => in_line,
                    Err(error) => {
                        unread.push(format!(
                            "{}, so health cannot tell who waits in {repo}'s {} lane",
                            error.text(),
                            lane.word()
                        ));
                        Vec::new()
                    }
                }
            }
            None => {
                unread.push(format!(
                    "{} has no repo folder, so health cannot tell who waits in {repo}'s {} lane",
                    path.display(),
                    lane.word()
                ));
                Vec::new()
            }
        };
        let mut queue = Vec::new();
        for (pid, allowed) in in_line {
            let Some(process) = processes
                .list
                .iter()
                .find(|p| p.pid == pid && p.name == "builds")
            else {
                continue;
            };
            let commit = match live_args(process.pid) {
                Ok(argv) => match argv.and_then(|argv| crate::app_build::lane_requested(&argv)) {
                    Some(Ok(commit)) => Some(commit),
                    Some(Err(fail)) => {
                        unread.push(format!(
                            "process {} waits in {repo}'s {} lane with words this builds does not read ({}), so health cannot tell which commit it waits to build",
                            process.pid,
                            lane.word(),
                            fail.text().lines().next().unwrap_or("")
                        ));
                        None
                    }
                    None => None,
                },
                Err(error) => {
                    unread.push(format!(
                        "{error}, so health cannot tell which commit it waits to build in {repo}'s {} lane",
                        lane.word()
                    ));
                    None
                }
            };
            queue.push(Queued {
                pid: process.pid,
                allowed,
                minutes: minutes_since(now, process.started),
                command: command_line(process.pid),
                started_from: started_from(places, process.pid),
                commit,
            });
        }
        queues.push(LaneQueue {
            repo: repo.clone(),
            lane: *lane,
            queue,
        });
    }
    let queued: std::collections::HashSet<i32> = queues
        .iter()
        .flat_map(|q| q.queue.iter().map(|w| w.pid))
        .collect();
    let claude_sessions = match crate::claude_sessions::running(
        &machine.claude_sessions(),
        &processes,
    ) {
        Ok(sessions) => sessions,
        Err(error) => crate::fail!(
            "reading the running Claude Code sessions failed, so health cannot tell which shells a session waits on: {error}"
        ),
    };
    let sessions: std::collections::HashSet<i32> = claude_sessions.iter().map(|s| s.pid).collect();
    let shells = crate::shells::judge(
        &crate::shells::gather(&processes, machine.uid),
        now,
        &machine.home,
        places,
        &queued,
        &sessions,
    );
    let (agents, unread_agents) = crate::model_tier::read(&processes, &sessions, places);
    unread.extend(unread_agents);
    let reserved_cores = reserved_cores(machine, &mut unread);
    Ok(Machine {
        at: now,
        load: load_average(),
        cores: cores(),
        builds,
        remote_runs,
        app_builds,
        landings,
        design_runs,
        unread,
        commits: crate::procs::git_commits(&processes),
        sccache: SccacheHealth {
            server: sccache,
            waiting,
        },
        shells,
        agents,
        claude_sessions,
        locks: held,
        queues,
        reserved_cores,
    })
}

/// The lines that say each host's reserved and total cores, and what waits
/// for them (`reservations::lines`); what cannot be read goes to <unread>.
fn reserved_cores(machine: &crate::places::Places, unread: &mut Vec<String>) -> Vec<String> {
    let lines = crate::host::all(machine)
        .map(|hosts| {
            hosts
                .into_iter()
                .map(|host| crate::reservations::Capacity {
                    host: host.name,
                    cores: host.cores,
                })
                .collect::<Vec<_>>()
        })
        .and_then(|hosts| crate::reservations::lines(machine, &hosts));
    match lines {
        Ok(lines) => lines,
        Err(error) => {
            unread.push(format!(
                "{}, so health cannot tell which cores are reserved",
                error.text()
            ));
            Vec::new()
        }
    }
}

/// The label of the checkout the working directory of process <pid> is in.
fn started_from(places: &[Place], pid: i32) -> Option<String> {
    place_of_process(places, pid).map(|at| places[at].label.clone())
}

/// Of <uid>'s processes for which <holds> is true, the oldest one whose
/// parent doesn't hold it too: the top of the build holding a lock.
fn topmost(processes: &Processes, uid: u32, holds: impl Fn(i32) -> bool) -> Option<&Process> {
    let holding: Vec<&Process> = processes
        .list
        .iter()
        .filter(|p| p.uid == uid && holds(p.pid))
        .collect();
    holding
        .iter()
        .filter(|p| !holding.iter().any(|q| q.pid == p.ppid))
        .min_by_key(|p| p.started)
        .copied()
}

/// The full sha of <top>'s HEAD.
fn head_of(top: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["--no-optional-locks", "rev-parse", "HEAD"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !sha.is_empty()).then_some(sha)
}

/// A claimed side worktree as health judges it.
pub struct Claimed {
    /// Its index among the places the machine was sampled with.
    pub place: usize,
    pub claim: Claim,
    pub branch: Option<String>,
    pub git: GitRead,
    /// Design coverage is unknown, or the worktree awaits approval after
    /// its rules review clears (decision #362).
    pub design_wait: Option<DesignWait>,
    pub noted_at: i64,
    /// What blocks its branch from landing, from the review records; None
    /// when health did not read them (nothing waits to land there).
    pub landing: Option<Advice>,
}

/// A side worktree with no claim that holds commits missing from origin/main:
/// work an agent left behind. Never the app checkout, which no one claims:
/// what it has checked out is the branch an app build is building, and never
/// a worktree an open item is kept in, whose work waits there for the item
/// (lists/kept_work.rs).
pub struct Unclaimed {
    pub place: usize,
    pub git: GitRead,
    /// Why builds cannot tell whether an item is kept there: a store that
    /// does not load. None when builds read every store.
    pub kept_unknown: Option<String>,
}

/// Work an agent left where no claim shows it: side worktrees with no claim
/// that hold commits origin/main lacks, and local branches with such commits
/// that no worktree checks out and no open item names
/// (`unlanded::loose_branches`).
#[derive(Default)]
pub struct LeftBehind {
    pub worktrees: Vec<Unclaimed>,
    pub branches: Vec<crate::unlanded::LooseBranch>,
}

/// Judges what needs acting on.
pub fn assess(
    now: i64,
    disk: DiskSpace,
    machine: Machine,
    places: &[Place],
    claimed: Vec<Claimed>,
    left: LeftBehind,
    lists: Vec<Advice>,
) -> Health {
    let mut findings = Vec::new();
    let mut left = left;
    // While a landing runs, its worktree has other commits checked out.
    left.branches.retain(|branch| {
        !machine.landings.iter().any(|landing| {
            places[landing.place].repo == branch.repo
                && landing.branch.as_ref() == Some(&branch.branch)
        })
    });
    if disk.free_kib < disk.floor_kib {
        findings.push(Finding::new(
            FindingKind::Disk,
            Advice::said(format!(
                "disk: {} free, under the {} floor",
                human(disk.free_kib),
                human(disk.floor_kib)
            )),
        ));
    }
    let s = &machine.sccache;
    if let Some(oldest) = s.waiting.first().map(|c| c.minutes) {
        match &s.server {
            SccacheServer::Silent => findings.push(Finding::new(
                FindingKind::Sccache,
                Advice::said(format!(
                    "sccache: no server is listening and {} clients have waited {CLIENT_MINUTES}+ min (oldest {oldest}m)",
                    s.waiting.len()
                )),
            )),
            SccacheServer::Unread(error) => findings.push(Finding::new(
                FindingKind::Sccache,
                Advice::said(format!(
                    "sccache: {} clients have waited {CLIENT_MINUTES}+ min (oldest {oldest}m), and health cannot tell whether the server finishes compiles, because reading its stats failed: {error}",
                    s.waiting.len()
                )),
            )),
            SccacheServer::Read {
                executed,
                compared: Some(before),
            } if *executed == before.executed => findings.push(Finding::new(
                FindingKind::Sccache,
                Advice::said(format!(
                    "sccache: {} clients have waited {CLIENT_MINUTES}+ min (oldest {oldest}m) and the server finished no compile since {} ({}m ago)",
                    s.waiting.len(),
                    local_minute(before.at),
                    minutes_since(now, before.at)
                )),
            )),
            _ => {}
        }
    }
    findings.extend(machine.unread.iter().map(|line| {
        Finding::new(
            FindingKind::Processes,
            Advice::said(format!("processes: {line}")),
        )
    }));
    findings.extend(
        crate::host_display::held_findings(&machine.locks)
            .into_iter()
            .map(|advice| Finding::new(FindingKind::Host, advice)),
    );
    findings.extend(machine.locks.iter().filter(|lock| !lock.in_set).filter_map(|lock| {
        let holder = lock.holder.as_ref()?;
        Some(Finding::new(
            FindingKind::Lock,
            Advice::run(
                format!(
                    "app lock: process {} ({}) holds the lock of {}, which the {} lane of {} no longer has as an app checkout; stop it with",
                    holder.pid,
                    holder.command,
                    lock.checkout,
                    lock.lane.word(),
                    lock.repo
                ),
                format!("kill {}", holder.pid),
            ),
        ))
    }));
    let mut schedule_needed = !left.branches.is_empty();
    let mut leftover = Vec::new();
    for Unclaimed {
        place,
        git,
        kept_unknown,
    } in left.worktrees
    {
        // A worktree git could not read, or one whose kept items builds
        // could not read, may hold commits health did not see.
        schedule_needed |= git.is_err() || kept_unknown.is_some();
        let ahead = git.as_ref().map_or(0, |git| git.ahead.len());
        match &git {
            Ok(read) => {
                if let Some(oldest) = read.ahead.last() {
                    leftover.push(Leftover::Waiting {
                        name: places[place].label.clone(),
                        commits: ahead,
                        since: oldest.time,
                    });
                }
            }
            Err(error) => leftover.push(Leftover::Unread {
                name: places[place].label.clone(),
                error: error.clone(),
            }),
        }
        if ahead > 0 {
            schedule_needed = true;
            let unknown = match kept_unknown {
                Some(fault) => {
                    format!("; builds cannot tell whether an item is kept there, since {fault}")
                }
                None => String::new(),
            };
            findings.push(Finding::new(
                FindingKind::Unclaimed,
                Advice::said(format!(
                    "worktree: {} has no claim and {} waiting to land, so it is not retired{unknown}",
                    places[place].label,
                    crate::text::counted(ahead, "commit", "commits")
                )),
            ));
        }
    }
    for branch in &left.branches {
        findings.push(Finding::new(FindingKind::Branch, loose_advice(branch)));
        if let Some(oldest) = branch.commits.last() {
            leftover.push(Leftover::Waiting {
                name: format!("{} {}", branch.repo, branch.branch),
                commits: branch.commits.len(),
                since: oldest.time,
            });
        }
    }
    let mut worktrees = Vec::new();
    for Claimed {
        place,
        claim,
        branch,
        git,
        design_wait,
        noted_at,
        landing,
    } in claimed
    {
        let building: Vec<BuildProcess> = machine
            .builds
            .iter()
            .filter(|b| b.place == place)
            .cloned()
            .collect();
        let remote_runs: Vec<RemoteRun> = machine
            .remote_runs
            .iter()
            .filter(|run| run.place == place)
            .cloned()
            .collect();
        let label = places[place].label.clone();
        let landings: Vec<LandingRun> = machine
            .landings
            .iter()
            .filter(|run| run.place == place)
            .cloned()
            .collect();
        let at_work = branch_at_work(&landings, branch.as_deref());
        let app_builds: Vec<AppBuildRun> = machine
            .app_builds
            .iter()
            .filter(|run| run.builds_for(&label, &places[place].repo, at_work))
            .cloned()
            .collect();
        let design_runs: Vec<DesignRun> = machine
            .design_runs
            .iter()
            .filter(|run| run.place == place)
            .cloned()
            .collect();
        let activity = git.as_ref().ok().and_then(SideRead::activity);
        let moved_at = activity
            .into_iter()
            .chain([claim.since, noted_at])
            .max()
            .expect("the claim has a start");
        let app_build = machine
            .locks
            .iter()
            .filter_map(|lock| lock.holder.as_ref())
            .find(|h| h.builds_for(&label, &git))
            .map(|h| h.pid);
        let in_line: Vec<InLine> = machine
            .queues
            .iter()
            .flat_map(|queue| {
                queue
                    .queue
                    .iter()
                    .enumerate()
                    .filter(|(_, waiting)| waiting.builds_for(&label, &git))
                    .map(|(at, waiting)| InLine {
                        repo: queue.repo.clone(),
                        lane: queue.lane,
                        pid: waiting.pid,
                        place: at + 1,
                        of: queue.queue.len(),
                    })
            })
            .collect();
        // A held claim is quiet on purpose: its note says why. A worktree
        // whose design coverage is unknown or awaits approval is also out of scope.
        let held = claim.is_held();
        schedule_needed |= !held || git.is_err();
        let idle_for_release = !held
            && git.is_ok()
            && design_wait.is_none()
            && building.is_empty()
            && remote_runs.is_empty()
            && app_builds.is_empty()
            && landings.is_empty()
            && design_runs.is_empty()
            && app_build.is_none()
            && in_line.is_empty();
        worktrees.push(WorktreeHealth {
            checkout: label,
            path: places[place].top.display().to_string(),
            claim,
            branch,
            git,
            moved_at,
            idle_for_release,
            design_approval: match design_wait {
                Some(DesignWait::Approval(approval)) => Some(approval),
                _ => None,
            },
            landing,
            building,
            remote_runs,
            app_builds,
            landings,
            design_runs,
            app_build,
            in_line,
        });
    }
    findings.extend(
        lists
            .into_iter()
            .map(|advice| Finding::new(FindingKind::Lists, advice)),
    );
    Health {
        generated_at: now,
        load: machine.load,
        cores: machine.cores,
        disk,
        sccache: machine.sccache,
        shells: machine.shells,
        worktrees,
        locks: machine.locks,
        queues: machine.queues,
        reserved_cores: machine.reserved_cores,
        findings,
        leftover,
        schedule_needed,
    }
}

/// What health says of each repo whose cached shots runs that branches
/// waiting to land name take more than the cap, or of the failure to read
/// them.
fn shots_cache_findings(tool: &Tool) -> Vec<Finding> {
    let advice = match crate::shots_cache::over_cap_in_use(tool) {
        Ok(over) => over
            .into_iter()
            .map(|over| {
                Advice::said(format!(
                    "shots cache: the runs that {} still need take {} of {}'s folder in shots, over its {} cap; prune keeps them until those branches land",
                    over.branches.join(", "),
                    human(over.kib),
                    over.repo,
                    human(crate::shots_cache::CAP_KIB)
                ))
            })
            .collect(),
        Err(error) => vec![Advice::said(format!(
            "shots cache: builds cannot tell which runs branches need: {}",
            error.text()
        ))],
    };
    advice
        .into_iter()
        .map(|advice| Finding::new(FindingKind::ShotsCache, advice))
        .collect()
}

/// What health says of <branch>: the commits that no worktree or item holds.
fn loose_advice(branch: &crate::unlanded::LooseBranch) -> Advice {
    Advice::said(format!(
        "branch: {} {} holds {} origin/main lacks ({}), and no worktree checks it out or open item names it; check it out to land it (`builds new <repo> --resume {}`) or throw it away (`builds discard <repo> --branch {} --why WHY`)",
        branch.repo,
        branch.branch,
        crate::text::counted(branch.commits.len(), "commit", "commits"),
        crate::unlanded::commit_words(&branch.commits),
        branch.branch,
        branch.branch
    ))
}

/// The finding when health could not read the branches of the repo whose
/// main checkout is <main>.
pub fn branches_unread(main: &Path, error: &str) -> Finding {
    Finding::new(
        FindingKind::Branch,
        Advice::said(format!(
            "branch: health could not read the branches of {}: {error}",
            main.display()
        )),
    )
}

/// The main checkout of each repo among <roots> that has a live one.
pub fn mains_of(roots: &[Root]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter_map(|root| root.live.as_ref())
        .filter(|checkout| checkout.is_main())
        .map(|checkout| checkout.top.clone())
        .collect()
}

/// The places processes are placed in: every live checkout.
pub fn places_of(roots: &[Root]) -> Vec<Place> {
    roots
        .iter()
        .filter(|root| root.live.is_some())
        .map(|root| Place {
            label: format!("{}/{}", root_repo(root), root.name()),
            repo: root_repo(root),
            top: root.top.clone(),
            root: root.path.clone(),
        })
        .collect()
}

/// Each repo's app lock that exists, a lane's each, with the lane's app
/// checkout.
pub fn locks_of(places: &crate::places::Places, roots: &[Root]) -> Result<Vec<AppLock>> {
    let mut repos: Vec<String> = roots.iter().map(root_repo).collect();
    repos.dedup();
    let mut locks = Vec::new();
    for repo in repos {
        for lane in crate::repo_lanes::with_files(places, &repo)? {
            let set = places.app_checkouts_of(&repo, lane)?;
            // A lock file of a checkout that left the set stays on the volume
            // when a build made it again after the removal, and a build that
            // holds it is a build of a checkout the lane no longer has.
            let mut apps: Vec<(String, bool)> = set.iter().map(|app| (app.clone(), true)).collect();
            apps.extend(
                lock_files_outside(places, &repo, lane, &set)?
                    .into_iter()
                    .map(|app| (app, false)),
            );
            for (app, in_set) in apps {
                let path = places.app_lock_file(&repo, lane, &app);
                let app_top = roots
                    .iter()
                    .find(|root| {
                        root_repo(root) == repo && root.name() == app && root.live.is_some()
                    })
                    .map(|root| root.top.clone());
                locks.push(AppLock {
                    repo: repo.clone(),
                    lane,
                    run_file: places.app_lock_run_file(&repo, lane, &app),
                    checkout: app,
                    in_set,
                    path,
                    app_top,
                });
            }
        }
    }
    Ok(locks)
}

/// The names of the lock files in <repo>'s <lane> locks folder that no
/// checkout of <set> has: not a checkout's record of its run or of when its
/// last build ended.
fn lock_files_outside(
    places: &crate::places::Places,
    repo: &str,
    lane: Lane,
    set: &[String],
) -> Result<Vec<String>> {
    let dir = places.app_locks_dir(repo, lane);
    let read = match std::fs::read_dir(&dir) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("reading {}: {error}", dir.display()),
    };
    let mut names = Vec::new();
    for entry in read {
        let entry = entry.context(|| format!("reading {}", dir.display()))?;
        let Ok(name) = entry.file_name().into_string() else {
            fail!(
                "{} has a file whose name is not text: {}",
                dir.display(),
                entry.path().display()
            );
        };
        if !crate::places::is_app_lock_file_name(&name) || set.contains(&name) {
            continue;
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// How long <holder> has held its lock, in words: its wait, its building
/// time and its step from the record it keeps, else how long ago its process
/// started.
fn held_for(holder: &Holder) -> String {
    let Some(run) = &holder.run else {
        return format!("started {}m ago", holder.minutes);
    };
    let step = match &run.step {
        Some(step) => format!(", step {} for {}m", step.name, step.minutes),
        None => String::new(),
    };
    format!(
        "waited {}m, building {}m{step}",
        run.waited_minutes, run.building_minutes
    )
}

/// What the lists say, one line each: each fault <integrity> holds, which
/// SQLite's integrity checks found in a store's database, the running-item
/// and held-work findings about the claimed worktrees (lists/running.rs,
/// lists/held.rs),
/// each kept item whose worktree is gone (lists/kept_work.rs), and each repo with a design folder and no design globs
/// (lists/project.rs). Also
/// marks the worktrees whose design change waits on the person's review,
/// which a change that waits on their approval does once the rules review
/// takes the worktree's commits, so <claimed> is judged with that known. Both read the worktrees' design
/// commits through <reads>.
pub fn lists_findings(
    places_in: &crate::places::Places,
    integrity: Vec<String>,
    loaded: &std::result::Result<Vec<crate::lists::store::Loaded>, String>,
    places: &[Place],
    claimed: &mut [Claimed],
    worktrees: &[crate::lists::held::Worktree],
    reads: WorktreeReads,
) -> Result<Vec<Advice>> {
    let WorktreeReads { designs, reviews } = reads;
    let held = crate::lists::held::inspect(loaded, worktrees, designs);
    for one in claimed.iter_mut() {
        let landing = worktrees
            .iter()
            .find(|worktree| worktree.label == places[one.place].label)
            .and_then(|worktree| worktree.landing(places_in, loaded, reviews));
        let review_clear = matches!(
            landing,
            Some(Ok(crate::review::idle::Landing::ReviewClear(_)))
        );
        one.design_wait = match held.design_waits.get(&places[one.place].label) {
            approval @ Some(DesignWait::Approval(_)) if review_clear => approval.cloned(),
            unavailable @ Some(DesignWait::Checking | DesignWait::Unread) => unavailable.cloned(),
            _ => None,
        };
        one.landing = landing.map(|landing| match landing {
            Ok(landing) => landing.advice(),
            Err(fault) => Advice::said(format!(
                "builds cannot tell what blocks its branch from landing: {fault}"
            )),
        });
    }
    let mut lists = crate::lists::running::findings(integrity, loaded, |project| {
        crate::lists::store::Store::named(places_in, project)?.load()
    })?;
    lists.extend(crate::lists::kept_work::findings(loaded)?);
    lists.extend(held.findings);
    lists.extend(crate::lists::rust_check::findings(places_in));
    lists.extend(crate::lists::project::missing_globs_findings(
        &places_in.home,
        loaded,
    ));
    Ok(lists)
}

/// What the reading of the worktrees' commits keeps between readings: their
/// design commits and the verdict on each one's landing.
#[derive(Clone, Copy)]
pub struct WorktreeReads<'a> {
    pub designs: crate::lists::design_reads::Coverage<'a>,
    pub reviews: crate::review::verdicts::Judging<'a>,
}

/// Gathers the machine's health now, reading everything itself.
pub fn health(tool: &Tool) -> Result<Health> {
    let projects = stores(&tool.places);
    let mut timing = crate::health_timing::Timing::start("the health reading");
    let reads = crate::review::verdicts::Reads::with_root(crate::review::rules::installed_root(
        &tool.places.home,
    ));
    let health = read_health(
        tool,
        &project_lists(&projects),
        &projects,
        Judging::Now(&reads),
        &mut timing,
    );
    if let Some(line) = timing.slow_line() {
        crate::output::note(line);
    }
    health
}

fn project_lists(projects: &Result<Vec<Store>>) -> std::result::Result<Vec<Loaded>, String> {
    projects
        .as_deref()
        .map(load_stores)
        .map_err(ToString::to_string)
}

/// The reading that `builds health` reports: the daemon's, when it answers,
/// else one read here that leaves out the review records of each branch
/// (`Judging::Skipped`), so that the report comes within the minute whether or
/// not the daemon has finished reading.
fn report_health(
    tool: &Tool,
    loaded: &std::result::Result<Vec<Loaded>, String>,
    projects: &Result<Vec<Store>>,
    timing: &mut crate::health_timing::Timing,
) -> Result<Health> {
    let cached = loaded
        .as_ref()
        .is_ok_and(|stores| stores.iter().all(|store| store.lists.is_ok()))
        .then(|| crate::daemon::client::health(&tool.places))
        .flatten();
    timing.done("ask the daemon");
    match cached {
        Some(health) => Ok(health),
        None => read_health(tool, loaded, projects, Judging::Skipped, timing),
    }
}

fn read_health(
    tool: &Tool,
    loaded: &std::result::Result<Vec<Loaded>, String>,
    projects: &Result<Vec<Store>>,
    reviews: Judging,
    timing: &mut crate::health_timing::Timing,
) -> Result<Health> {
    let now = tool.now;
    let roots = tool.roots()?;
    let live: Vec<&Root> = roots.iter().filter(|root| root.live.is_some()).collect();
    let places = places_of(&roots);
    timing.done("read: roots");
    let sccache = sccache_reading(&tool.system, &tool.places.home, now)?;
    timing.done("read: sccache");
    let machine = sample(
        &places,
        &crate::host::all(&tool.places)?,
        &locks_of(&tool.places, &roots)?,
        &tool.places,
        now,
        sccache,
    )?;
    timing.done("read: sample hosts");
    let mut claimed = Vec::new();
    let mut unclaimed = Vec::new();
    let mut unreadable = Vec::new();
    // While a store does not load, health names each unclaimed worktree
    // with commits and says it cannot tell whether an item is kept there.
    let kept = crate::lists::kept_work::kept_worktrees(loaded);
    for (at, root) in live.iter().enumerate() {
        let checkout = root.live.as_ref().expect("live");
        if !checkout.is_side() {
            continue;
        }
        match Claim::read_with_time(&checkout.claim_file()) {
            Ok(Some((claim, noted_at))) => claimed.push((at, checkout, claim, noted_at)),
            Ok(None)
                if kept
                    .as_ref()
                    .is_ok_and(|kept| kept.contains(&checkout.top.display().to_string())) => {}
            Ok(None) => unclaimed.push((at, checkout)),
            Err(damaged) => unreadable.push(Finding::new(
                FindingKind::Claim,
                Advice::said(format!("worktree: {}", damaged.text())),
            )),
        }
    }
    let unclaimed_gits = parallel_map(&unclaimed, |(_, checkout)| {
        crate::side_git::read(&checkout.top)
    });
    let unclaimed: Vec<Unclaimed> = unclaimed
        .into_iter()
        .zip(unclaimed_gits)
        .map(|((place, _), git)| Unclaimed {
            place,
            git,
            kept_unknown: kept.as_ref().err().cloned(),
        })
        .collect();
    let gits = parallel_map(&claimed, |(_, checkout, _, _)| {
        crate::side_git::read(&checkout.top)
    });
    let mut judged = Vec::new();
    let mut held_worktrees = Vec::new();
    for ((place, checkout, claim, noted_at), git) in claimed.into_iter().zip(gits) {
        let branch = checkout.branch()?;
        held_worktrees.push(crate::lists::held::Worktree::read(
            places[place].label.clone(),
            checkout,
            &claim,
            branch.clone(),
            &git,
            &machine.commits,
        )?);
        judged.push(Claimed {
            place,
            claim,
            branch,
            git,
            design_wait: None,
            noted_at,
            landing: None,
        });
    }
    timing.done("read: claims and git");
    let lists = lists_findings(
        &tool.places,
        projects
            .iter()
            .flatten()
            .flat_map(Store::integrity)
            .collect(),
        loaded,
        &places,
        &mut judged,
        &held_worktrees,
        WorktreeReads {
            designs: crate::lists::design_reads::Coverage::Read(
                &crate::lists::design_reads::DesignReads::with_program(
                    &tool.places,
                    tool.program.clone(),
                ),
            ),
            reviews,
        },
    )?;
    timing.done("read: lists findings");
    let mut loose = Vec::new();
    for main in mains_of(&roots) {
        match crate::unlanded::loose_branches(&main, &mut crate::unlanded::Judged::default()) {
            Ok(found) => loose.extend(found),
            Err(error) => unreadable.push(branches_unread(&main, &error.text())),
        }
    }
    timing.done("read: loose branches");
    let models = model_findings(&machine.agents, &places, loaded);
    let mut health = assess(
        now,
        tool.disk_space()?,
        machine,
        &places,
        judged,
        LeftBehind {
            worktrees: unclaimed,
            branches: crate::unlanded::unheld(loose, loaded),
        },
        lists,
    );
    // A claim or a repo's branches that builds could not read may hide a
    // running agent or commits waiting to land.
    health.schedule_needed |= !unreadable.is_empty();
    health.findings.extend(unreadable);
    health.findings.extend(models);
    health
        .findings
        .extend(crate::main_checkout::findings(&tool.places.home, loaded));
    Ok(health)
}

/// The findings of agents that run another model than their role takes, from
/// the open items of <loaded> that run where each works. A store that does
/// not load names no item: `lists_findings` says so.
pub fn model_findings(
    agents: &[crate::model_tier::Agent],
    places: &[Place],
    loaded: &std::result::Result<Vec<Loaded>, String>,
) -> Vec<Finding> {
    let lists: Vec<&crate::lists::Lists> = loaded
        .iter()
        .flatten()
        .filter_map(|project| project.lists.as_ref().ok())
        .collect();
    crate::model_tier::findings(agents, places, &lists)
        .into_iter()
        .map(|advice| Finding::new(FindingKind::Model, advice))
        .collect()
}

fn root_repo(root: &Root) -> String {
    root.path
        .parent()
        .map(crate::checkout::file_name)
        .unwrap_or_default()
}

/// What the build processes of a worktree are: `cargo, rustc x4`.
fn process_summary(building: &[BuildProcess]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for process in building {
        match counts.iter_mut().find(|(name, _)| *name == process.name) {
            Some(entry) => entry.1 += 1,
            None => counts.push((process.name.clone(), 1)),
        }
    }
    counts
        .into_iter()
        .map(|(name, n)| if n == 1 { name } else { format!("{name} x{n}") })
        .collect::<Vec<_>>()
        .join(", ")
}

/// <n> as an ordinal: 1st, 2nd, 3rd, 4th, 11th, 21st.
fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// What builds for worktree <w>: its build processes here, its `builds
/// cargo` and `builds lake` runs on other hosts, the `builds app-build` requests for it, the
/// app lock's holder building for it, and its app builds waiting in a lane's
/// queue with their places in line.
fn builds_line(w: &WorktreeHealth) -> String {
    let mut parts = Vec::new();
    if !w.building.is_empty() {
        parts.push(format!("building: {}", process_summary(&w.building)));
    }
    for run in &w.remote_runs {
        parts.push(format!(
            "running {command} on host {} (builds {command}, pid {})",
            run.host,
            run.pid,
            command = run.command
        ));
    }
    for run in &w.app_builds {
        parts.push(format!(
            "builds app-build of {} (pid {})",
            run.reference, run.pid
        ));
    }
    for landing in &w.landings {
        parts.push(match &landing.waits {
            LandingWait::For(whose) => format!(
                "builds land waits for another landing (pid {}; {whose})",
                landing.pid
            ),
            LandingWait::Nothing => format!("builds land runs (pid {})", landing.pid),
            LandingWait::Unread => format!(
                "builds land runs (pid {}), and builds could not tell whether it waits",
                landing.pid
            ),
        });
    }
    for run in &w.design_runs {
        parts.push(format!("{} runs (pid {})", run.command.word(), run.pid));
    }
    if let Some(pid) = w.app_build {
        parts.push(format!("building in the app checkout (pid {pid})"));
    }
    for waiting in &w.in_line {
        parts.push(format!(
            "app build waiting in {}'s {} lane, {} of {} in line (pid {})",
            waiting.repo,
            waiting.lane.word(),
            ordinal(waiting.place),
            waiting.of,
            waiting.pid
        ));
    }
    if parts.is_empty() {
        "no build running".to_string()
    } else {
        parts.join("; ")
    }
}

/// The lines `builds health` prints.
pub fn lines(health: &Health) -> Vec<String> {
    let mut out = Vec::new();
    let [one, five, fifteen] = health.load;
    out.push(format!(
        "load: {one:.1} {five:.1} {fifteen:.1} on {} cores",
        health.cores
    ));
    out.push(format!(
        "disk: {} free; warns under {}, stops under {}",
        human(health.disk.free_kib),
        human(health.disk.floor_kib),
        human(health.disk.hard_floor_kib)
    ));
    let s = &health.sccache;
    let mut line = match &s.server {
        SccacheServer::Silent => "sccache: no server listening".to_string(),
        SccacheServer::Unread(error) => {
            format!("sccache: reading the server's stats failed: {error}")
        }
        SccacheServer::Read { executed, compared } => match compared {
            Some(before) => format!(
                "sccache: {executed} compiles executed, {} since {} ({}m ago)",
                executed.saturating_sub(before.executed),
                local_minute(before.at),
                minutes_since(health.generated_at, before.at)
            ),
            None => format!(
                "sccache: {executed} compiles executed; no reading {}+ min old to compare with yet",
                crate::sccache_readings::READING_MINUTES
            ),
        },
    };
    if s.waiting.is_empty() {
        line += &format!("; no client waiting {CLIENT_MINUTES}+ min");
    } else {
        line += &format!(
            "; {} clients waiting {CLIENT_MINUTES}+ min",
            s.waiting.len()
        );
    }
    out.push(line);
    for client in &s.waiting {
        out.push(format!(
            "    pid {} waiting {}m, {:.1}s CPU{}",
            client.pid,
            client.minutes,
            client.cpu_seconds,
            client
                .checkout
                .as_ref()
                .map(|c| format!(", {c}"))
                .unwrap_or_default()
        ));
    }
    out.extend(crate::shells::lines(&health.shells));
    out.push(format!("claimed worktrees: {}", health.worktrees.len()));
    for w in &health.worktrees {
        let git = match &w.git {
            Ok(git) => format!(
                "{} uncommitted, {} waiting to land",
                git.uncommitted,
                git.ahead.len()
            ),
            Err(error) => format!("git: {error}"),
        };
        out.push(format!(
            "    {}  [{}]  {} since {}{}",
            w.checkout,
            w.branch_at_work().unwrap_or("detached"),
            w.claim.who,
            local_minute(w.claim.since),
            match (w.claim.state(), w.claim.note_text()) {
                (Some(state), note) =>
                    format!(" ({}): {}", state.replace('-', " "), note.unwrap_or("")),
                (None, Some(note)) => format!(": {note}"),
                (None, None) => String::new(),
            }
        ));
        out.push(format!(
            "        {git}; last change {}m ago; {}",
            minutes_since(health.generated_at, w.moved_at),
            builds_line(w)
        ));
    }
    for lock in &health.locks {
        match &lock.holder {
            Some(holder) => out.push(format!(
                "app lock {} ({} {}{}): held by pid {} ({}), {}{}",
                lock.repo,
                lock.lane.word(),
                lock.checkout,
                if lock.in_set { "" } else { ", not in the lane" },
                holder.pid,
                holder.command,
                held_for(holder),
                if holder.running.is_empty() {
                    String::new()
                } else {
                    format!("; running {}", holder.running.join("; "))
                }
            )),
            None => out.push(format!(
                "app lock {} ({} {}): free",
                lock.repo,
                lock.lane.word(),
                lock.checkout
            )),
        }
    }
    for q in &health.queues {
        out.push(format!(
            "app queue {} ({}): {} waiting",
            q.repo,
            q.lane.word(),
            q.queue.len()
        ));
    }
    for line in &health.reserved_cores {
        out.push(format!("cores: {line}"));
    }
    if health.findings.is_empty() {
        out.push("needs action: nothing".to_string());
    } else {
        out.push("needs action:".to_string());
        for finding in &health.findings {
            out.push(format!("    {}", finding.advice.line()));
        }
    }
    out.push(if health.schedule_needed {
        "health schedule: needed".to_string()
    } else {
        "health schedule: can stop".to_string()
    });
    out
}

/// What health read of the hosts as a whole for `host_findings`.
pub struct Scanned {
    /// Each host's scan (host_scan.rs), this Mac's among them.
    pub scans: Vec<(Host, std::result::Result<crate::host_scan::Scan, String>)>,
    /// What a running install waits for (install_gate.rs).
    pub install: std::result::Result<crate::install_gate::InstallRead, String>,
    pub holders: crate::job_claim::Holders,
    /// The processes whose caller is gone (orphans.rs) that health has not
    /// stopped.
    pub orphans: Vec<crate::orphans::Orphan>,
    /// Each host's sccache server (sccache_queue.rs), or why health could
    /// not judge them.
    pub caches: std::result::Result<Vec<crate::sccache_queue::Cache>, String>,
    /// The coordinator's clock when it asked the hosts.
    pub at: i64,
}

impl Scanned {
    /// Judges each host's <scans>, given this Mac's processes as <holders>
    /// read them before the scans, at <now>: what a running install waits
    /// for, the processes whose caller is gone, and each host's compile
    /// cache, whose reading joins the record under <places>' home.
    pub fn judge(
        places: &crate::places::Places,
        scans: Vec<(Host, std::result::Result<crate::host_scan::Scan, String>)>,
        holders: &crate::job_claim::Holders,
        now: i64,
    ) -> Scanned {
        Scanned {
            install: crate::install_gate::waiting(places).map_err(|fault| fault.text()),
            holders: holders.clone(),
            orphans: crate::orphans::find(&scans, holders),
            caches: crate::sccache_queue::judge(&places.home, &scans, now)
                .map_err(|fault| fault.text()),
            scans,
            at: now,
        }
    }

    fn forget_stopped(&mut self, stopped: &[crate::orphans::Orphan]) {
        use crate::orphans::Kind;
        for orphan in stopped {
            let Some((_, Ok(scan))) = self
                .scans
                .iter_mut()
                .find(|(host, _)| host.name == orphan.host.name)
            else {
                continue;
            };
            let gone: std::collections::BTreeSet<_> = match &orphan.kind {
                Kind::Process { tree, .. } => tree.iter().copied().collect(),
                Kind::Job { job, .. } => crate::host_scan::tree(&scan.rows, job.leader)
                    .into_iter()
                    .map(|row| row.pid)
                    .chain([job.leader])
                    .collect(),
            };
            scan.rows.retain(|row| !gone.contains(&row.pid));
            scan.jobs.retain(|job| !gone.contains(&job.leader));
        }
    }
}

/// The findings that come from the hosts: from <scanned>, each process whose caller
/// is gone that health left running (orphans.rs), and each host with more
/// compile work than its sccache server runs (sccache_queue.rs); and each
/// process that looks stuck on
/// one (stuck.rs), each host that refuses jobs or whose Xcode cannot start,
/// what `host_installed::installed_findings` reports: each host whose installed
/// `builds` differs from this Mac's or that builds could not ask, and each
/// Mac whose sccache server launchd does not run (host_installed.rs), and
/// each Mac that lacks a setting that UI tests need or whose UI tests timed out
/// (ui_test_settings.rs), and each reason a Mac's display reading gives that
/// no held step of <locks> names (host_display.rs). `assess` judges
/// only what this Mac's process reading finds, which runs no ssh, so `builds
/// health` and the dashboard each add these findings to the ones `assess`
/// returns.
pub fn host_findings(
    home: &Path,
    scanned: &Scanned,
    busy: &[crate::stuck::HostBusy],
    refusals: &[crate::host::Refusal],
    installed: &[crate::host_installed::HostInstalled],
    locks: &[LockHealth],
) -> Vec<Finding> {
    let caches = match &scanned.caches {
        Ok(caches) => crate::sccache_queue::findings(caches),
        Err(error) => vec![Advice::said(format!(
            "sccache: health could not judge the hosts' compile caches: {error}"
        ))],
    };
    scanned
        .orphans
        .iter()
        .map(|orphan| Finding::new(FindingKind::Orphan, orphan.finding()))
        .chain(
            caches
                .into_iter()
                .map(|advice| Finding::new(FindingKind::Sccache, advice)),
        )
        .chain(
            crate::stuck::findings(busy)
                .into_iter()
                .map(|advice| Finding::new(FindingKind::Busy, advice)),
        )
        .chain(
            refusals
                .iter()
                // ui_test_settings::findings writes these with the host's
                // settings.
                .filter(|refusal| {
                    refusal.refused
                        != crate::host::Refused::AppBuilds(crate::host::AppFault::UiAutomation)
                })
                .map(crate::host::refusal_finding)
                .chain(crate::host_installed::installed_findings(home, installed))
                .chain(crate::ui_test_settings::findings(refusals, installed))
                .chain(crate::host_display::findings(&scanned.scans, locks))
                .map(|advice| Finding::new(FindingKind::Host, advice)),
        )
        .collect()
}

/// The finding when no dashboard runs (<dashboard> is its pid): the person
/// reads the worktrees and the lists there.
fn dashboard_finding(dashboard: Option<i32>) -> Option<Finding> {
    dashboard.is_none().then(|| {
        Finding::new(
            FindingKind::Dashboard,
            Advice::run(
                "dashboard: not running, so its page does not load; start it with".to_string(),
                "builds dashboard".to_string(),
            ),
        )
    })
}

/// The process listing and its separate working-folder lookup on one host.
pub struct HostProcesses {
    pub scan: std::result::Result<crate::host_scan::Scan, String>,
    pub busy: crate::stuck::HostBusy,
}

impl HostProcesses {
    pub fn read(
        ssh: &crate::host::Ssh,
        host: &Host,
        places: &crate::places::Places,
        dashboard: Option<i32>,
    ) -> Self {
        let scan = crate::host_scan::read(ssh, host, places);
        let busy = crate::stuck::read(ssh, host, &scan, dashboard);
        Self { scan, busy }
    }

    fn limit_finding(&self, host: &Host, used: crate::proc_limit::ProcessUse) -> Option<Finding> {
        let rows = self
            .scan
            .as_ref()
            .map(|scan| scan.rows.as_slice())
            .map_err(String::as_str);
        crate::proc_limit::finding(host, used, rows)
            .map(|advice| Finding::new(FindingKind::ProcessLimit, advice))
    }
}

/// The Claude Code sessions that run, read once for a health command, or why
/// they could not be read.
pub(crate) type ClaudeSessions = std::result::Result<Vec<crate::claude_sessions::Running>, String>;

/// What health says of each project whose findings wait for a judge that
/// builds reaches none of, and has not started.
fn judge_findings(tool: &Tool, stores: &[Store], running: &ClaudeSessions) -> Vec<Finding> {
    let sessions = tool.sessions();
    let running = match running {
        Ok(running) => running,
        Err(error) => {
            return vec![Finding::new(
                FindingKind::Judge,
                Advice::said(format!(
                    "Builds could not check whether any project needs a judge, because it could not tell which Claude Code sessions run. {error}"
                )),
            )];
        }
    };
    let mut findings = Vec::new();
    for store in stores {
        let project = &store.project;
        let oldest =
            crate::review::judge_told::oldest_waiting_without_judge(store, &sessions, running);
        let waits = match oldest {
            Ok(oldest) => [
                (oldest.settle, "finding", "a settle"),
                (oldest.answer, "dispute", "an answer"),
            ]
            .into_iter()
            .filter_map(|(at, what, matter)| at.map(|at| (at, what, matter)))
            .collect::<Vec<_>>(),
            Err(error) => {
                findings.push(Finding::new(
                    FindingKind::Judge,
                    Advice::said(format!(
                        "Builds could not check whether project {project} needs a judge. {}",
                        error.text()
                    )),
                ));
                continue;
            }
        };
        for (at, what, matter) in waits {
            let age = crate::health_stillness::elapsed(tool.now, at);
            findings.push(Finding::new(
                FindingKind::Judge,
                Advice::said(format!(
                    "No judge answers for project {project}. The oldest {what} has waited {age} for {matter}. builds health starts a judge session for the project (`builds agent run --role judge`), which settles it: when this line stays, read the judge's log with `builds agent list --project {project}`"
                )),
            ));
        }
    }
    findings
}

fn judge_discovery_failure(error: &Fail) -> Finding {
    Finding::new(
        FindingKind::Judge,
        Advice::said(format!(
            "Builds could not check which projects need a judge. {error}"
        )),
    )
}

/// What `finish_health` reads from the lists alone, so that `report` reads
/// it while it scans the hosts.
pub struct Prepared {
    progress: std::result::Result<crate::health_stillness::Progress, String>,
    judges: Vec<Finding>,
}

impl Prepared {
    /// Reads the recorded progress of <loaded>'s projects and checks which of
    /// <projects> need a judge.
    pub(crate) fn read(
        tool: &Tool,
        loaded: &std::result::Result<Vec<Loaded>, String>,
        projects: &Result<Vec<Store>>,
        running: &ClaudeSessions,
    ) -> Prepared {
        let (progress, judges) = std::thread::scope(|scope| {
            let progress =
                scope.spawn(|| crate::health_stillness::Progress::read(&tool.places, loaded));
            let judges = match projects {
                Ok(stores) => judge_findings(tool, stores, running),
                Err(error) => vec![judge_discovery_failure(error)],
            };
            (
                progress
                    .join()
                    .expect("reading the progress does not panic"),
                judges,
            )
        });
        Prepared { progress, judges }
    }
}

/// Decides which idle claims to release from the progress in <prepared>, then
/// adds the findings of the projects that need a judge.
pub(crate) fn finish_health(
    tool: &Tool,
    ssh: &crate::host::Ssh,
    mut health: Health,
    loaded: &mut std::result::Result<Vec<Loaded>, String>,
    scanned: &Scanned,
    projects: &Result<Vec<Store>>,
    prepared: Prepared,
) -> Result<(Health, Vec<String>)> {
    let Prepared { progress, judges } = prepared;
    let assess =
        |health: &mut Health,
         loaded: &_,
         progress: &std::result::Result<crate::health_stillness::Progress, String>| {
            crate::health_stillness::append(
                health,
                loaded,
                progress,
                Some(scanned),
                &tool.places,
                tool.now,
                tool.rules.still_minutes,
            );
        };
    let mut timing = crate::health_timing::Timing::start("health's finish");
    assess(&mut health, loaded, &progress);
    timing.done("stillness");
    let lines = match crate::health_fix::release_stalled_claims(tool, ssh, &health) {
        Ok(lines) => {
            timing.done("release stalled claims");
            if !lines.is_empty() {
                *loaded = project_lists(projects);
                health = report_health(tool, loaded, projects, &mut timing)?;
                timing.done("read health again");
                let progress = crate::health_stillness::Progress::read(&tool.places, loaded);
                timing.done("read progress again");
                assess(&mut health, loaded, &progress);
                timing.done("stillness again");
            }
            lines
        }
        Err(error) => vec![format!(
            "could not check which idle claims hold nothing: {}",
            error.text()
        )],
    };
    if let Some(line) = timing.slow_line() {
        crate::output::note(line);
    }
    health.schedule_needed |= !judges.is_empty();
    health.findings.extend(judges);
    Ok((health, lines))
}

/// `builds health [--json]`: exits 1 when something needs acting on.
pub fn cmd_health(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let (json, stop_junk) = (args.switch("json"), args.switch("stop-junk"));
    if json && stop_junk {
        crate::fail!("{}", crate::command::Command::Health.usage_text());
    }
    tool.places.require_volume()?;
    let mut timing = crate::health_timing::Timing::start("health");
    let mut release_failures = Vec::new();
    if !stop_junk {
        // Before health reads the claims, so the reading shows what is left.
        match crate::health_fix::release_idle_claims(tool) {
            Ok((released, failed)) => {
                for line in &released {
                    crate::output::note(line);
                }
                release_failures = failed;
            }
            Err(error) => release_failures.push(Advice::run(
                format!(
                    "Builds could not check which claims it can release. {} Check again with",
                    error.text()
                ),
                "builds health".to_string(),
            )),
        }
    }
    timing.done("release idle claims");
    let result = report(tool, json, stop_junk, release_failures.clone(), &mut timing);
    if let Some(line) = timing.slow_line() {
        crate::output::note(line);
    }
    // A later error replaces the report, which would hold the failures, so
    // the failures go to the person here. An exit code 1 follows a printed
    // report.
    failures_to_print(&result, &release_failures)
        .iter()
        .for_each(|advice| crate::output::note(advice.line()));
    result
}

/// The release failures that go to the person directly: all of them when
/// <result> is an error that is no exit code, and none otherwise.
fn failures_to_print<'a>(result: &Result<()>, failures: &'a [Advice]) -> &'a [Advice] {
    match result {
        Err(error) if !matches!(error, Fail::Exit(_)) => failures,
        _ => &[],
    }
}

/// What `builds health --json` prints: <health> and each host's busy
/// processes.
fn health_json(health: &Health, busy: &[crate::stuck::HostBusy]) -> serde_json::Value {
    let mut value = serde_json::to_value(health).expect("health serializes");
    value["busy"] = serde_json::json!(
        busy.iter()
            .map(|host| {
                let (busy, error) = host.report();
                serde_json::json!({
                    "host": host.host,
                    "busy": busy,
                    "error": error,
                })
            })
            .collect::<Vec<_>>()
    );
    value
}

/// The findings for the claims health could not check or release, which the
/// text report and `--json` both print.
fn claim_findings(failures: Vec<Advice>) -> Vec<Finding> {
    failures
        .into_iter()
        .map(|advice| Finding::new(FindingKind::Claim, advice))
        .collect()
}

/// What `builds health` prints once the claims it may release are released:
/// <release_failures> are the claims it could not check, which the report
/// lists as findings.
fn report(
    tool: &Tool,
    json: bool,
    stop_junk: bool,
    release_failures: Vec<Advice>,
    timing: &mut crate::health_timing::Timing,
) -> Result<()> {
    if !stop_junk {
        // Before health reads the main checkouts, so the reading lists only
        // the ones builds could not move.
        match crate::health_fix::forward_main_checkouts(tool) {
            Ok(lines) => {
                for line in &lines {
                    crate::output::note(line);
                }
            }
            Err(error) => crate::output::note(format!(
                "could not bring the main checkouts forward: {}",
                error.text()
            )),
        }
        // Before health reads the reviews, so the reading lists only the
        // ones that still hold work.
        match crate::health_fix::close_dead_reviews(tool) {
            Ok(lines) => {
                for line in &lines {
                    crate::output::note(line);
                }
            }
            Err(error) => crate::output::note(format!(
                "could not check which reviews have nothing left to land: {}",
                error.text()
            )),
        }
    }
    timing.done("forward mains, close reviews");
    if stop_junk {
        // Judge the shells now, never from the daemon's last reading.
        let (mut lines, mut failed) = crate::shells::stop(&health(tool)?.shells, &tool.places)?;
        if lines.is_empty() {
            crate::output::say("no junk shells");
        }
        let (zombie_lines, zombie_failed) = crate::proc_limit::stop(&tool.ssh(), tool.places.uid)?;
        lines.extend(zombie_lines);
        failed += zombie_failed;
        for line in lines {
            crate::output::say(line);
        }
        return if failed == 0 {
            Ok(())
        } else {
            Err(Fail::Exit(1))
        };
    }
    let projects = stores(&tool.places);
    let running = crate::claude_sessions::running_now(&tool.places.claude_sessions());
    match &projects {
        Ok(stores) => {
            for line in &crate::health_fix::tell_judges(tool, stores, &running) {
                crate::output::note(line);
            }
        }
        Err(error) => crate::output::note(judge_discovery_failure(error).advice.line()),
    }
    timing.done("tell judges");
    let mut loaded = project_lists(&projects);
    let health = report_health(tool, &loaded, &projects, timing)?;
    // builds health reads the busy processes itself: the daemon's health
    // holds none, and builds health prints every busy process, not only the
    // ones stuck.rs judges stuck.
    let ssh = tool.ssh();
    let mut hosts = crate::host::all(&tool.places)?;
    let lock = tool.places.daemon_lock();
    let dashboard = crate::daemon::live::DashboardLock::new(&lock)
        .pid()
        .context(|| format!("reading the dashboard's pid from {}", lock.display()))?;
    // Each host's probe for its load, read with its scan and busy processes:
    // each waits on an ssh round trip.
    // Read before the scans, so a job that a process here started after
    // this reading counts as running (job_claim.rs).
    let holders = crate::job_claim::Holders::read()?;
    // The reads that need only the lists go on while the hosts answer.
    let (prepared, (processes, mut probes)): (Prepared, (Vec<_>, Vec<_>)) =
        std::thread::scope(|scope| {
            let prepared = scope.spawn(|| Prepared::read(tool, &loaded, &projects, &running));
            let scans = parallel_map(&hosts, |host| {
                let processes = HostProcesses::read(
                    &ssh,
                    host,
                    &tool.places,
                    host.target.is_none().then_some(dashboard).flatten(),
                );
                (processes, crate::host::probe(&tool.places, &ssh, host))
            })
            .into_iter()
            .unzip();
            (
                prepared
                    .join()
                    .expect("reading the lists' facts does not panic"),
                scans,
            )
        });
    timing.done("scan and probe hosts");
    let fixed = crate::health_fix::fix_hosts(
        &mut hosts,
        &mut probes,
        tool.rules.floor_kib,
        &crate::health_fix::Fixes {
            prune: &|| match crate::cleanup::ask(tool, crate::cleanup::Request::default()) {
                Ok(crate::cleanup::Asked::Started) => Ok(()),
                Ok(crate::cleanup::Asked::AlreadyRunning) => Err(crate::cleanup::BUSY.to_string()),
                Err(fault) => Err(fault.text()),
            },
            probe: &|host| crate::host::probe(&tool.places, &ssh, host),
            measure: &|host| {
                let target = host.target.as_deref().expect("a host to measure is remote");
                let os = crate::host::read_probe(&ssh, Some(target))?.platform.os;
                // Health runs with no person at a terminal, so a sudo step
                // that setup still lacks fails and says what to run.
                crate::host_setup::setup_host(&tool.places, &ssh, host, os, false, &tool.program)
                    .map(|set_up| set_up.speed)
                    .map_err(|fault| fault.text())
            },
            stop_idle: &|host, pressure| {
                crate::idle_daemons::stop_on(&tool.places, &ssh, host, pressure, tool.now)
            },
        },
    );
    for line in &fixed {
        crate::output::note(line);
    }
    timing.done("fix hosts");
    let mut scans = Vec::new();
    let mut busy = Vec::new();
    let mut measured = Vec::new();
    let mut process_limits = Vec::new();
    for ((host, probe), processes) in hosts.iter().zip(probes).zip(processes) {
        if let Ok(probe) = &probe {
            process_limits.extend(processes.limit_finding(host, probe.processes));
            let place = crate::host::place(&host.name);
            match crate::run_tmp::sweep(&tool.places, &ssh, host, &holders) {
                Ok(swept) => {
                    for folder in swept.deleted {
                        crate::output::note(format!(
                            "deleted the temporary folder {folder} on {place}: the run that made it ended"
                        ));
                    }
                    for error in swept.undeleted {
                        crate::output::note(error);
                    }
                    for entry in swept.unexpected {
                        crate::output::note(format!(
                            "{place} has an entry in its run folders that no run of builds made: {entry}"
                        ));
                    }
                }
                Err(fault) => crate::output::note(fault.text()),
            }
        }
        measured.push(crate::host_load::Measured {
            host: host.clone(),
            probe,
            idle: processes
                .scan
                .as_ref()
                .map_err(String::clone)
                .and_then(|scan| scan.cpu_idle.clone()),
        });
        scans.push((host.clone(), processes.scan));
        busy.push(processes.busy);
    }
    timing.done("sweep run folders");
    let mut scanned = Scanned::judge(&tool.places, scans, &holders, tool.now);
    let stops =
        crate::health_fix::stop_orphans(std::mem::take(&mut scanned.orphans), &|host, script| {
            crate::host::output_at(
                &ssh,
                host,
                script,
                &format!("the stop script on {}", crate::host::place(&host.name)),
            )
        });
    for line in &stops.lines {
        crate::output::note(line);
    }
    scanned.orphans = stops.remaining;
    scanned.forget_stopped(&stops.stopped);
    timing.done("judge scans, stop orphans");
    let (mut health, releases) = finish_health(
        tool,
        &ssh,
        health,
        &mut loaded,
        &scanned,
        &projects,
        prepared,
    )?;
    for line in &releases {
        crate::output::note(line);
    }
    timing.done("finish health");
    health.findings.extend(claim_findings(release_failures));
    health.findings.extend(dashboard_finding(dashboard));
    let (prune_line, prune_late) = crate::cleanup::health(&tool.places, tool.now);
    health.findings.extend(
        prune_late
            .into_iter()
            .map(|advice| Finding::new(FindingKind::Prune, advice)),
    );
    health.findings.extend(shots_cache_findings(tool));
    timing.done("shots cache findings");
    match crate::main_broken::findings(&tool.places, tool.now) {
        Ok(broken) => health.findings.extend(
            broken
                .into_iter()
                .map(|advice| Finding::new(FindingKind::MainBuild, advice)),
        ),
        Err(error) => health.findings.push(Finding::new(
            FindingKind::MainBuild,
            Advice::said(format!(
                "main: builds cannot tell whether origin/main builds in each app lane: {}",
                error.text()
            )),
        )),
    }
    timing.done("main broken findings");
    let shots_hits = crate::shots_hits::read(&tool.places, tool.now).map_err(Fail::text);
    match &shots_hits {
        Ok(rows) => health.findings.extend(
            crate::shots_hits::findings(rows, tool.now)
                .into_iter()
                .map(|advice| Finding::new(FindingKind::ShotsCache, advice)),
        ),
        Err(error) => health.findings.push(Finding::new(
            FindingKind::ShotsCache,
            Advice::said(format!(
                "shots cache: builds cannot read how often builds found saved runs and pictures: {error}"
            )),
        )),
    }
    timing.done("shots hits findings");
    health
        .findings
        .extend(crate::fsevents_log::finding(&tool.places));
    timing.done("fsevents findings");
    let queue = crate::host_load::queue(&loaded);
    health.findings.extend(
        crate::host_load::findings(&measured, queue, tool.rules.floor_kib)
            .into_iter()
            .map(|advice| Finding::new(FindingKind::Load, advice)),
    );
    let waiting: Vec<crate::host_load::LaneWait> = health
        .queues
        .iter()
        .filter(|lane| !lane.queue.is_empty())
        .map(|lane| {
            Ok(crate::host_load::LaneWait {
                repo: lane.repo.clone(),
                lane: lane.lane,
                waiting: lane.queue.len(),
                on_this_mac: tool
                    .places
                    .app_checkouts_of(&lane.repo, lane.lane)?
                    .iter()
                    .filter(|entry| crate::app_remote::split(entry).is_none())
                    .count(),
            })
        })
        .collect::<Result<_>>()?;
    health.findings.extend(
        crate::host_load::app_imbalance(&measured, &waiting, tool.rules.floor_kib)
            .into_iter()
            .map(|advice| Finding::new(FindingKind::Load, advice)),
    );
    for lane in health.queues.iter().filter(|lane| !lane.queue.is_empty()) {
        let at = crate::lane_size::RepoLane {
            places: &tool.places,
            ssh: &ssh,
            repo: &lane.repo,
            lane: lane.lane,
        };
        if let Some(said) = crate::lane_size::idle_beside_waiting(at)? {
            health.findings.push(Finding::new(
                FindingKind::Load,
                Advice::said(format!("app builds: {said}")),
            ));
        }
    }
    timing.done("lane sizes");
    health.findings.extend(process_limits);
    // Read now: a probe in another command, or this one, may have just
    // written or removed one.
    let refusals = crate::host::refusals(&tool.places)?;
    let installed = crate::host_installed::read_all_installed(&tool.places, &ssh, &hosts);
    health.findings.extend(host_findings(
        &tool.places.home,
        &scanned,
        &busy,
        &refusals,
        &installed,
        &health.locks,
    ));
    timing.done("read installed builds");
    let caller = crate::health_new::caller_name(&tool.session)?;
    // Read before this run writes its own. A record that cannot be read is a
    // finding, and every line counts as new, since none can be compared.
    let earlier = crate::health_new::read(&tool.places.home, &caller).unwrap_or_else(|error| {
        health.findings.push(Finding::new(
            FindingKind::LastRun,
            Advice::said(format!(
                "health: builds cannot read what your last run printed, so it marks every line new: {}",
                error.text()
            )),
        ));
        Vec::new()
    });
    if json {
        crate::output::answer_line(health_json(&health, &busy));
    } else {
        // The dashboard, prune and the busy processes come before "needs
        // action", which is last.
        let mut out = lines(&health);
        crate::health_new::mark(&mut out, &health.findings, &earlier);
        let at = out
            .iter()
            .position(|line| line.starts_with("needs action"))
            .unwrap_or(out.len());
        let mut before = vec![
            match dashboard {
                Some(pid) => format!("dashboard: up (pid {pid})"),
                None => "dashboard: not running".to_string(),
            },
            prune_line,
        ];
        before.extend(crate::stuck::lines(&busy));
        if let Ok(caches) = &scanned.caches {
            before.extend(crate::sccache_queue::lines(caches));
        }
        if let Ok(rows) = &shots_hits {
            before.extend(crate::shots_hits::lines(rows, tool.now));
        }
        out.splice(at..at, before);
        for line in out {
            crate::output::answer_line(line);
        }
        crate::health_new::write(&tool.places.home, &caller, &health.findings)?;
    }
    if health.findings.is_empty() {
        Ok(())
    } else {
        Err(Fail::Exit(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_git::Commit;
    use crate::side_git::SideRead;

    #[test]
    fn a_lock_file_of_a_checkout_the_lane_lacks_is_listed() {
        let scratch = crate::testing::Scratch::new("health-lock-outside");
        let places = scratch.places();
        let dir = places.app_locks_dir("demo", Lane::ANDROID);
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "m1:kept",
            "m1:kept.run",
            "m1:gone",
            "m1:gone.run",
            "m1:gone.ended",
        ] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        assert_eq!(
            lock_files_outside(&places, "demo", Lane::ANDROID, &["m1:kept".to_string()]).unwrap(),
            ["m1:gone"]
        );
    }

    /// A lock's holder is the process that holds a `flock` on its file, not
    /// one that has the file open: a process that only has the lock file
    /// open, older than the holder, is not named, and the lock file of a
    /// checkout the lane lost on another host has no holder here, though its
    /// run record names the pid of a process here that holds another lock.
    #[test]
    fn a_process_that_holds_one_lock_is_not_the_holder_of_another_lock() {
        use std::io::BufRead;
        let scratch = crate::testing::Scratch::new("health-holder-by-lock");
        let places = scratch.places();
        let dir = places.app_locks_dir("demo", Lane::ANDROID);
        std::fs::create_dir_all(&dir).unwrap();
        let me = std::process::id() as i32;
        let _held = crate::flock::try_lock_creating(&dir.join("m1:mine"), libc::LOCK_EX)
            .unwrap()
            .expect("the lock is free");
        std::fs::write(dir.join("m1:theirs"), "").unwrap();
        let mut child = std::process::Command::new("perl")
            .args([
                "-e",
                r#"use Fcntl ":flock"; $| = 1; open(F, "<", $ARGV[0]) or die; flock(F, LOCK_EX) or die; print "held\n"; sleep 60"#,
            ])
            .arg(dir.join("m1:theirs"))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut said)
            .unwrap();
        assert_eq!(said, "held\n");
        // This process, older than the child, has the lock file open and
        // holds nothing on it.
        let _open = std::fs::File::open(dir.join("m1:theirs")).unwrap();
        std::fs::write(dir.join("m1:gone"), "").unwrap();
        std::fs::write(
            dir.join("m1:gone.run"),
            format!(r#"{{"pid":{me},"joined_at":1,"waited_ms":0,"step":null}}"#),
        )
        .unwrap();
        let lock = |checkout: &str, in_set: bool| AppLock {
            repo: "demo".to_string(),
            lane: Lane::ANDROID,
            checkout: checkout.to_string(),
            in_set,
            path: places.app_lock_file("demo", Lane::ANDROID, checkout),
            run_file: places.app_lock_run_file("demo", Lane::ANDROID, checkout),
            app_top: None,
        };
        let machine = sample(
            &[],
            &[],
            &[
                lock("m1:mine", true),
                lock("m1:theirs", true),
                lock("m1:gone", false),
            ],
            &places,
            1_800_000_000,
            SccacheServer::Silent,
        )
        .unwrap();
        let holder = |checkout: &str| {
            machine
                .locks
                .iter()
                .find(|lock| lock.checkout == checkout)
                .unwrap()
                .holder
                .as_ref()
                .map(|holder| holder.pid)
        };
        let theirs = child.id() as i32;
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(holder("m1:mine"), Some(me));
        assert_eq!(holder("m1:theirs"), Some(theirs));
        assert_eq!(holder("m1:gone"), None);
    }

    #[test]
    fn health_json_reports_when_judge_store_discovery_fails() {
        let scratch = crate::testing::Scratch::new("health-judge-store-discovery");
        let tool = scratch.tool(0);
        let health = health(&tool).unwrap();
        let scanned = Scanned::judge(
            &tool.places,
            Vec::new(),
            &crate::job_claim::Holders::read().unwrap(),
            tool.now,
        );
        let projects = Err(Fail::Message("The lists folder is unreadable.".into()));
        let (health, _) = finish_health(
            &tool,
            &crate::testing::no_ssh(),
            health,
            &mut project_lists(&projects),
            &scanned,
            &projects,
            Prepared::read(&tool, &project_lists(&projects), &projects, &Ok(Vec::new())),
        )
        .unwrap();
        let json = health_json(&health, &[]);
        assert!(
            json["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|finding| finding["kind"] == "judge"
                    && finding["text"]
                        == "Builds could not check which projects need a judge. The lists folder is unreadable."),
            "{json}"
        );
    }

    /// A later error replaces the report, so the release failures print
    /// beside it; a printed report and an exit code 1 already hold them.
    #[test]
    fn release_failures_print_only_when_a_later_error_replaces_the_report() {
        let failures = [Advice::said("could not release".to_string())];
        let error: Result<()> = Err(Fail::Message("later read failed".into()));
        assert_eq!(failures_to_print(&error, &failures).len(), 1);
        assert!(failures_to_print(&Err(Fail::Exit(1)), &failures).is_empty());
        assert!(failures_to_print(&Ok(()), &failures).is_empty());
    }

    /// A claim that health cannot read is not released, and `builds health
    /// --json` lists the failure as a claim finding with the command that
    /// checks it again.
    #[test]
    fn a_claim_health_cannot_release_is_a_claim_finding_in_the_json_report() {
        let scratch = crate::testing::Scratch::new("health-unreadable-claim");
        let tool = scratch.tool(0);
        let main = scratch.dir.join("demo");
        crate::testing::repo(&main, "target 1G\n");
        let origin = scratch.dir.join("origin.git");
        let origin_path = origin.display().to_string();
        crate::testing::git(&scratch.dir, &["init", "-q", "--bare", &origin_path]);
        crate::testing::git(&main, &["remote", "add", "origin", &origin_path]);
        crate::testing::git(&main, &["push", "-q", "origin", "main"]);
        crate::worktree::cmd_new(
            &tool,
            &crate::testing::no_ssh(),
            &crate::args::Args::of(
                crate::command::Command::New,
                &[
                    main.display().to_string(),
                    "--for".to_string(),
                    "agent".to_string(),
                ],
            )
            .unwrap(),
        )
        .unwrap();
        let top = scratch.dir.join("demo-worktrees/side-1");
        let checkout = crate::checkout::Checkout::find(&top.display().to_string()).unwrap();
        std::fs::write(checkout.claim_file(), "agent\tnot-a-date\n").unwrap();

        let (released, failed) = crate::health_fix::release_idle_claims(&tool).unwrap();
        assert!(released.is_empty(), "{released:?}");
        let now = 1_800_000_000;
        let mut health = assess(
            now,
            DiskSpace {
                free_kib: 100 << 20,
                floor_kib: 30 << 20,
                hard_floor_kib: 10 << 20,
            },
            Machine {
                at: now,
                load: [1.0; 3],
                cores: 8,
                builds: Vec::new(),
                remote_runs: Vec::new(),
                app_builds: Vec::new(),
                landings: Vec::new(),
                design_runs: Vec::new(),
                unread: Vec::new(),
                commits: Default::default(),
                sccache: SccacheHealth {
                    server: SccacheServer::Read {
                        executed: 1,
                        compared: None,
                    },
                    waiting: Vec::new(),
                },
                shells: Shells::default(),
                agents: Vec::new(),
                claude_sessions: Vec::new(),
                reserved_cores: Vec::new(),
                locks: Vec::new(),
                queues: Vec::new(),
            },
            &[],
            Vec::new(),
            LeftBehind::default(),
            Vec::new(),
        );
        health.findings.extend(claim_findings(failed));

        let json = health_json(&health, &[]);
        let claims: Vec<&serde_json::Value> = json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|finding| finding["kind"] == "claim")
            .collect();
        assert_eq!(claims.len(), 1, "{json}");
        assert_eq!(
            claims[0]["command"],
            format!("builds release {}", top.display())
        );
    }

    /// The dashboard's health, which `assess` alone judges, names each step
    /// that a host holds, from the record beside the build's lock.
    #[test]
    fn assess_names_each_step_a_host_holds() {
        let now = 1_800_000_000;
        let held = LockHealth {
            repo: "bae".to_string(),
            lane: crate::lane::Lane::MAC,
            checkout: "m1:mac-1".to_string(),
            path: String::new(),
            in_set: true,
            holder: Some(Holder {
                pid: 4,
                minutes: 12,
                command: "builds app-build".to_string(),
                running: Vec::new(),
                started_from: None,
                app_head: None,
                driver_running: true,
                run: Some(crate::holder_run::RunTimes {
                    moved_at: 0,
                    waited_minutes: 0,
                    building_minutes: 12,
                    step: Some(crate::holder_run::StepTime {
                        name: "shots".to_string(),
                        minutes: 5,
                        waits: Some(crate::host_display::Wait {
                            host: "m1".to_string(),
                            reasons: vec![crate::host_display::WaitReason::LidClosed],
                        }),
                    }),
                }),
            }),
        };
        let health = assess(
            now,
            DiskSpace {
                free_kib: 100 << 20,
                floor_kib: 30 << 20,
                hard_floor_kib: 10 << 20,
            },
            Machine {
                at: now,
                load: [1.0; 3],
                cores: 8,
                builds: Vec::new(),
                remote_runs: Vec::new(),
                app_builds: Vec::new(),
                landings: Vec::new(),
                design_runs: Vec::new(),
                unread: Vec::new(),
                commits: Default::default(),
                sccache: SccacheHealth {
                    server: SccacheServer::Read {
                        executed: 1,
                        compared: None,
                    },
                    waiting: Vec::new(),
                },
                shells: Shells::default(),
                agents: Vec::new(),
                claude_sessions: Vec::new(),
                reserved_cores: Vec::new(),
                locks: vec![held],
                queues: Vec::new(),
            },
            &[],
            Vec::new(),
            LeftBehind::default(),
            Vec::new(),
        );
        let hosts: Vec<String> = health
            .findings
            .iter()
            .filter(|finding| finding.kind == FindingKind::Host)
            .map(|finding| finding.advice.line())
            .collect();
        assert_eq!(
            hosts,
            [
                "host m1 cannot run steps that open windows: its lid is closed and it lists no other display; the mac app build of bae has waited 5 minutes on checkout m1:mac-1 to run step shots. builds holds each step that needs windows on host m1 until it ends. Open the lid of host m1, or attach a display to it."
            ]
        );
    }

    /// A build volume whose events macOS keeps a history of is a line under
    /// "needs action", and one it keeps none of adds none.
    #[test]
    fn a_volume_with_an_event_history_is_listed_under_needs_action() {
        let now = 1_800_000_000;
        let places = crate::testing::Scratch::new("health-event-log").places();
        let printed = |recorded: crate::fail::Result<bool>| {
            let mut health = assess(
                now,
                DiskSpace {
                    free_kib: 100 << 20,
                    floor_kib: 30 << 20,
                    hard_floor_kib: 10 << 20,
                },
                Machine {
                    at: now,
                    load: [1.0; 3],
                    cores: 8,
                    builds: Vec::new(),
                    remote_runs: Vec::new(),
                    app_builds: Vec::new(),
                    landings: Vec::new(),
                    design_runs: Vec::new(),
                    unread: Vec::new(),
                    commits: Default::default(),
                    sccache: SccacheHealth {
                        server: SccacheServer::Read {
                            executed: 1,
                            compared: None,
                        },
                        waiting: Vec::new(),
                    },
                    shells: Shells::default(),
                    agents: Vec::new(),
                    claude_sessions: Vec::new(),
                    reserved_cores: Vec::new(),
                    locks: Vec::new(),
                    queues: Vec::new(),
                },
                &[],
                Vec::new(),
                LeftBehind::default(),
                Vec::new(),
            );
            health
                .findings
                .extend(crate::fsevents_log::finding_of(&places, recorded));
            lines(&health)
        };
        let listed = printed(Ok(true));
        let at = listed
            .iter()
            .position(|line| line == "needs action:")
            .expect("health lists what needs action");
        assert!(
            listed[at + 1].contains("fsevents: macOS keeps a history of file events")
                && listed[at + 1].contains("sudo touch"),
            "{listed:?}"
        );
        assert!(
            printed(Ok(false))
                .iter()
                .any(|line| line == "needs action: nothing")
        );
    }

    /// The coordinator's schedule can stop when every worktree with waiting
    /// commits is held and no agent runs; it is needed while an agent runs or
    /// commits wait to land with no hold.
    #[test]
    fn the_schedule_can_stop_only_when_every_claim_is_held() {
        let now = 1_800_000_000;
        let commit = |n: u8| Commit {
            full: format!("{n:040}"),
            sha: format!("{n:07}"),
            time: now - 3600,
            authored: now - 3600,
            subject: "work".to_string(),
        };
        let run = |states: &[Option<&str>],
                   ahead: usize,
                   unclaimed_ahead: usize,
                   claimed_unread: bool,
                   unclaimed_unread: bool| {
            let machine = Machine {
                at: now,
                load: [1.0; 3],
                cores: 8,
                builds: Vec::new(),
                remote_runs: Vec::new(),
                app_builds: Vec::new(),
                landings: Vec::new(),
                design_runs: Vec::new(),
                unread: Vec::new(),
                commits: Default::default(),
                sccache: SccacheHealth {
                    server: SccacheServer::Read {
                        executed: 1,
                        compared: None,
                    },
                    waiting: Vec::new(),
                },
                shells: Shells::default(),
                agents: Vec::new(),
                claude_sessions: Vec::new(),
                reserved_cores: Vec::new(),
                locks: Vec::new(),
                queues: Vec::new(),
            };
            let places: Vec<Place> = (1..=states.len() + 1)
                .map(|n| Place {
                    label: format!("demo/side-{n}"),
                    repo: "demo".to_string(),
                    top: PathBuf::from(format!("/demo-worktrees/side-{n}")),
                    root: PathBuf::from(format!("/volume/demo/side-{n}")),
                })
                .collect();
            let git = |ahead: usize, unread: bool| match unread {
                true => Err("git could not read it".to_string()),
                false => Ok(SideRead {
                    head: None,
                    ahead: (0..ahead).map(|n| commit(n as u8)).collect(),
                    main: "0".repeat(40),
                    uncommitted: 0,
                    last_write: Some(now - 60),
                }),
            };
            let claimed = states
                .iter()
                .enumerate()
                .map(|(at, state)| Claimed {
                    place: at,
                    claim: Claim {
                        who: format!("agent {at}"),
                        since: now - 60,
                        note: state.map(|state| {
                            crate::claim::Note::with_state(Some(state), "noted".to_string())
                                .unwrap()
                        }),
                    },
                    branch: Some("work".to_string()),
                    git: git(ahead, claimed_unread),
                    design_wait: None,
                    noted_at: 0,
                    landing: None,
                })
                .collect();
            let left = LeftBehind {
                worktrees: vec![Unclaimed {
                    place: states.len(),
                    git: git(unclaimed_ahead, unclaimed_unread),
                    kept_unknown: None,
                }],
                branches: Vec::new(),
            };
            let health = assess(
                now,
                DiskSpace {
                    free_kib: 100 << 20,
                    floor_kib: 30 << 20,
                    hard_floor_kib: 10 << 20,
                },
                machine,
                &places,
                claimed,
                left,
                Vec::new(),
            );
            let printed = lines(&health);
            let last = printed.last().expect("health prints lines").clone();
            assert_eq!(health.schedule_needed, last == "health schedule: needed");
            health.schedule_needed
        };
        let needed = |states: &[Option<&str>], ahead, unclaimed_ahead| {
            run(states, ahead, unclaimed_ahead, false, false)
        };
        let needed_with_error =
            |states: &[Option<&str>], claimed, unclaimed| run(states, 0, 0, claimed, unclaimed);
        let held = Some("held");
        assert!(!needed(&[], 0, 0), "nothing runs");
        assert!(
            !needed(&[held, held], 2, 0),
            "held commits wait on a record"
        );
        assert!(needed(&[held, None], 2, 0), "an agent runs in one worktree");
        assert!(needed(&[None], 0, 0), "an agent runs with no commits yet");
        assert!(needed(&[held], 1, 1), "an unclaimed worktree has commits");
        assert!(
            needed_with_error(&[held], true, false),
            "git could not read a held worktree"
        );
        assert!(
            needed_with_error(&[], false, true),
            "git could not read an unclaimed worktree"
        );
    }

    /// A claimed worktree with no change for hours whose `builds cargo` runs
    /// cargo on another host is building there: it is not idle, and its line
    /// names the host.
    #[test]
    fn a_quiet_worktree_whose_cargo_runs_on_another_host_is_not_idle() {
        let now = 1_800_000_000;
        let machine = Machine {
            at: now,
            load: [1.0; 3],
            cores: 8,
            builds: Vec::new(),
            remote_runs: vec![RemoteRun {
                pid: 4242,
                place: 0,
                host: "m1".to_string(),
                command: "cargo".to_string(),
            }],
            app_builds: Vec::new(),
            landings: Vec::new(),
            design_runs: Vec::new(),
            unread: Vec::new(),
            commits: Default::default(),
            sccache: SccacheHealth {
                server: SccacheServer::Read {
                    executed: 1,
                    compared: None,
                },
                waiting: Vec::new(),
            },
            shells: Shells::default(),
            agents: Vec::new(),
            claude_sessions: Vec::new(),
            reserved_cores: Vec::new(),
            locks: Vec::new(),
            queues: Vec::new(),
        };
        let place = Place {
            label: "demo/side-1".to_string(),
            repo: "demo".to_string(),
            top: PathBuf::from("/demo-worktrees/side-1"),
            root: PathBuf::from("/volume/demo/side-1"),
        };
        let claimed = Claimed {
            place: 0,
            claim: Claim {
                who: "agent 1".to_string(),
                since: now - 5 * 3600,
                note: None,
            },
            branch: Some("work".to_string()),
            git: Ok(SideRead {
                head: None,
                ahead: Vec::new(),
                main: "0".repeat(40),
                uncommitted: 3,
                last_write: Some(now - 2 * 3600),
            }),
            design_wait: None,
            noted_at: 0,
            landing: None,
        };
        let health = assess(
            now,
            DiskSpace {
                free_kib: 100 << 20,
                floor_kib: 30 << 20,
                hard_floor_kib: 10 << 20,
            },
            machine,
            &[place],
            vec![claimed],
            LeftBehind::default(),
            Vec::new(),
        );
        assert!(health.findings.is_empty(), "{:?}", health.findings);
        let shown = lines(&health);
        assert!(
            shown
                .iter()
                .any(|line| line.ends_with("; running cargo on host m1 (builds cargo, pid 4242)")),
            "{shown:?}"
        );
    }

    /// A claimed worktree with no change for hours is building while a
    /// `builds app-build` of its branch runs, wherever it was run from and
    /// wherever its lanes build; an app build of another branch run from
    /// elsewhere leaves it idle.
    #[test]
    fn a_quiet_worktree_whose_branch_an_app_build_builds_is_not_idle() {
        let now = 1_800_000_000;
        let run = |reference: &str| AppBuildRun {
            pid: 5151,
            repo: "demo".to_string(),
            reference: reference.to_string(),
            started_from: Some("demo/main".to_string()),
        };
        let judge = |app_builds: Vec<AppBuildRun>| {
            let machine = Machine {
                at: now,
                load: [1.0; 3],
                cores: 8,
                builds: Vec::new(),
                remote_runs: Vec::new(),
                app_builds,
                landings: Vec::new(),
                design_runs: Vec::new(),
                unread: Vec::new(),
                commits: Default::default(),
                sccache: SccacheHealth {
                    server: SccacheServer::Read {
                        executed: 1,
                        compared: None,
                    },
                    waiting: Vec::new(),
                },
                shells: Shells::default(),
                agents: Vec::new(),
                claude_sessions: Vec::new(),
                reserved_cores: Vec::new(),
                locks: Vec::new(),
                queues: Vec::new(),
            };
            let place = Place {
                label: "demo/side-1".to_string(),
                repo: "demo".to_string(),
                top: PathBuf::from("/demo-worktrees/side-1"),
                root: PathBuf::from("/volume/demo/side-1"),
            };
            let claimed = Claimed {
                place: 0,
                claim: Claim {
                    who: "agent 1".to_string(),
                    since: now - 5 * 3600,
                    note: None,
                },
                branch: Some("work".to_string()),
                git: Ok(SideRead {
                    head: None,
                    ahead: Vec::new(),
                    main: "0".repeat(40),
                    uncommitted: 0,
                    last_write: Some(now - 2 * 3600),
                }),
                design_wait: None,
                noted_at: 0,
                landing: None,
            };
            assess(
                now,
                DiskSpace {
                    free_kib: 100 << 20,
                    floor_kib: 30 << 20,
                    hard_floor_kib: 10 << 20,
                },
                machine,
                &[place],
                vec![claimed],
                LeftBehind::default(),
                Vec::new(),
            )
        };
        let building = judge(vec![run("work")]);
        assert!(building.findings.is_empty(), "{:?}", building.findings);
        let shown = lines(&building);
        assert!(
            shown
                .iter()
                .any(|line| line.ends_with("; builds app-build of work (pid 5151)")),
            "{shown:?}"
        );
        assert!(judge(vec![run("other")]).worktrees[0].idle_for_release);
    }

    /// A claimed worktree with no change for hours has work running while a
    /// `builds land` runs there, including one that waits for the landing of
    /// another worktree: health prints no land command for it and says what
    /// the landing waits for.
    #[test]
    fn a_quiet_worktree_whose_landing_waits_for_another_landing_is_not_idle() {
        let now = 1_800_000_000;
        let judge = |landings: Vec<LandingRun>| {
            let machine = Machine {
                at: now,
                load: [1.0; 3],
                cores: 8,
                builds: Vec::new(),
                remote_runs: Vec::new(),
                app_builds: Vec::new(),
                landings,
                design_runs: Vec::new(),
                unread: Vec::new(),
                commits: Default::default(),
                sccache: SccacheHealth {
                    server: SccacheServer::Read {
                        executed: 1,
                        compared: None,
                    },
                    waiting: Vec::new(),
                },
                shells: Shells::default(),
                agents: Vec::new(),
                claude_sessions: Vec::new(),
                reserved_cores: Vec::new(),
                locks: Vec::new(),
                queues: Vec::new(),
            };
            let place = Place {
                label: "demo/side-1".to_string(),
                repo: "demo".to_string(),
                top: PathBuf::from("/demo-worktrees/side-1"),
                root: PathBuf::from("/volume/demo/side-1"),
            };
            let claimed = Claimed {
                place: 0,
                claim: Claim {
                    who: "agent 1".to_string(),
                    since: now - 5 * 3600,
                    note: None,
                },
                branch: Some("work".to_string()),
                git: Ok(SideRead {
                    head: None,
                    ahead: Vec::new(),
                    main: "0".repeat(40),
                    uncommitted: 0,
                    last_write: Some(now - 2 * 3600),
                }),
                design_wait: None,
                noted_at: 0,
                landing: Some(
                    crate::review::idle::Landing::ReviewClear(
                        "builds land /demo-worktrees/side-1 --done 7 abc".to_string(),
                    )
                    .advice(),
                ),
            };
            assess(
                now,
                DiskSpace {
                    free_kib: 100 << 20,
                    floor_kib: 30 << 20,
                    hard_floor_kib: 10 << 20,
                },
                machine,
                &[place],
                vec![claimed],
                LeftBehind::default(),
                Vec::new(),
            )
        };
        let waiting = judge(vec![LandingRun {
            pid: 5151,
            place: 0,
            branch: None,
            waits: LandingWait::For(crate::land_turns::TurnWait {
                turn: "the landing that changes the apps".into(),
                holder: "process 36208 landing --done 1276 abc".into(),
            }),
        }]);
        assert!(waiting.findings.is_empty(), "{:?}", waiting.findings);
        assert!(!waiting.worktrees[0].idle_for_release);
        let shown = lines(&waiting);
        assert!(
            shown.iter().any(|line| line.contains(
                "builds land waits for another landing (pid 5151; the landing that changes the apps, process 36208 landing --done 1276 abc)"
            )),
            "{shown:?}"
        );
        assert!(
            shown.iter().all(|line| !line.contains("run `builds land")),
            "{shown:?}"
        );
        let running = judge(vec![LandingRun {
            pid: 5151,
            place: 0,
            branch: None,
            waits: LandingWait::Nothing,
        }]);
        assert!(running.findings.is_empty(), "{:?}", running.findings);
        assert!(
            lines(&running)
                .iter()
                .any(|line| line.contains("builds land runs (pid 5151)"))
        );
        let none = judge(Vec::new());
        assert!(none.worktrees[0].idle_for_release);
    }

    /// A claimed worktree with no change for hours is building while an app
    /// build of one of its commits waits in a lane's queue, wherever the
    /// build was run from, and health shows its place in line; a queued build
    /// of another commit leaves it idle.
    #[test]
    fn a_quiet_worktree_whose_commit_waits_in_a_lane_queue_is_not_idle() {
        let now = 1_800_000_000;
        let commit = |full: &str| Commit {
            sha: full[..7].to_string(),
            full: full.to_string(),
            time: now - 2 * 3600,
            authored: now - 2 * 3600,
            subject: "Work".to_string(),
        };
        let mine = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let queued = |pid: i32, commit: &str| Queued {
            pid,
            allowed: crate::lock::Where::Anywhere,
            minutes: 3,
            command: format!("builds app-build demo --lane android {commit}"),
            started_from: Some("demo/main".to_string()),
            commit: Some(commit.to_string()),
        };
        let judge = |queue: Vec<Queued>| {
            let machine = Machine {
                at: now,
                load: [1.0; 3],
                cores: 8,
                builds: Vec::new(),
                remote_runs: Vec::new(),
                app_builds: Vec::new(),
                landings: Vec::new(),
                design_runs: Vec::new(),
                unread: Vec::new(),
                commits: Default::default(),
                sccache: SccacheHealth {
                    server: SccacheServer::Read {
                        executed: 1,
                        compared: None,
                    },
                    waiting: Vec::new(),
                },
                shells: Shells::default(),
                agents: Vec::new(),
                claude_sessions: Vec::new(),
                reserved_cores: Vec::new(),
                locks: Vec::new(),
                queues: vec![LaneQueue {
                    repo: "demo".to_string(),
                    lane: Lane::ANDROID,
                    queue,
                }],
            };
            let place = Place {
                label: "demo/side-1".to_string(),
                repo: "demo".to_string(),
                top: PathBuf::from("/demo-worktrees/side-1"),
                root: PathBuf::from("/volume/demo/side-1"),
            };
            let claimed = Claimed {
                place: 0,
                claim: Claim {
                    who: "agent 1".to_string(),
                    since: now - 5 * 3600,
                    note: None,
                },
                branch: Some("work".to_string()),
                git: Ok(SideRead {
                    head: Some(commit(mine)),
                    ahead: vec![commit(mine)],
                    main: "0".repeat(40),
                    uncommitted: 0,
                    last_write: None,
                }),
                design_wait: None,
                noted_at: 0,
                landing: None,
            };
            assess(
                now,
                DiskSpace {
                    free_kib: 100 << 20,
                    floor_kib: 30 << 20,
                    hard_floor_kib: 10 << 20,
                },
                machine,
                &[place],
                vec![claimed],
                LeftBehind::default(),
                Vec::new(),
            )
        };
        let other = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let waiting = judge(vec![queued(61, other), queued(62, mine)]);
        assert!(waiting.findings.is_empty(), "{:?}", waiting.findings);
        let shown = lines(&waiting);
        assert!(
            shown.iter().any(|line| line.ends_with(
                "; app build waiting in demo's android lane, 2nd of 2 in line (pid 62)"
            )),
            "{shown:?}"
        );
        assert!(judge(vec![queued(61, other)]).worktrees[0].idle_for_release);
    }

    /// A process whose arguments builds could not read is a finding that
    /// says what health cannot tell without them.
    #[test]
    fn a_process_builds_could_not_read_is_a_finding() {
        let now = 1_800_000_000;
        let line = "builds cannot read the arguments of process 77, which still runs, so health cannot tell whether it is a `builds app-build` request";
        let machine = Machine {
            at: now,
            load: [1.0; 3],
            cores: 8,
            builds: Vec::new(),
            remote_runs: Vec::new(),
            app_builds: Vec::new(),
            landings: Vec::new(),
            design_runs: Vec::new(),
            unread: vec![line.to_string()],
            commits: Default::default(),
            sccache: SccacheHealth {
                server: SccacheServer::Read {
                    executed: 1,
                    compared: None,
                },
                waiting: Vec::new(),
            },
            shells: Shells::default(),
            agents: Vec::new(),
            claude_sessions: Vec::new(),
            reserved_cores: Vec::new(),
            locks: Vec::new(),
            queues: Vec::new(),
        };
        let health = assess(
            now,
            DiskSpace {
                free_kib: 100 << 20,
                floor_kib: 30 << 20,
                hard_floor_kib: 10 << 20,
            },
            machine,
            &[],
            Vec::new(),
            LeftBehind::default(),
            Vec::new(),
        );
        assert_eq!(
            health.findings,
            [Finding::new(
                FindingKind::Processes,
                Advice::said(format!("processes: {line}"))
            )]
        );
    }

    /// A server whose stats did not read says why in its line, and, while
    /// clients wait on it, in a finding.
    #[test]
    fn a_server_whose_stats_did_not_read_says_why() {
        let now = 1_800_000_000;
        let error = "sccache --show-stats exited 2 and said: no server";
        let oldest = CLIENT_MINUTES + 3;
        let machine = Machine {
            at: now,
            load: [1.0; 3],
            cores: 8,
            builds: Vec::new(),
            remote_runs: Vec::new(),
            app_builds: Vec::new(),
            landings: Vec::new(),
            design_runs: Vec::new(),
            unread: Vec::new(),
            commits: Default::default(),
            sccache: SccacheHealth {
                server: SccacheServer::Unread(error.to_string()),
                waiting: vec![Client {
                    pid: 41,
                    minutes: oldest,
                    cpu_seconds: 0.1,
                    checkout: None,
                }],
            },
            shells: Shells::default(),
            agents: Vec::new(),
            claude_sessions: Vec::new(),
            reserved_cores: Vec::new(),
            locks: Vec::new(),
            queues: Vec::new(),
        };
        let health = assess(
            now,
            DiskSpace {
                free_kib: 100 << 20,
                floor_kib: 30 << 20,
                hard_floor_kib: 10 << 20,
            },
            machine,
            &[],
            Vec::new(),
            LeftBehind::default(),
            Vec::new(),
        );
        assert_eq!(
            health.findings,
            [Finding::new(
                FindingKind::Sccache,
                Advice::said(format!(
                    "sccache: 1 clients have waited {CLIENT_MINUTES}+ min (oldest {oldest}m), and health cannot tell whether the server finishes compiles, because reading its stats failed: {error}"
                ))
            )]
        );
        let lines = lines(&health);
        assert!(
            lines.contains(&format!(
                "sccache: reading the server's stats failed: {error}; 1 clients waiting {CLIENT_MINUTES}+ min"
            )),
            "{lines:?}"
        );
    }

    /// An unclaimed worktree holding commits missing from origin/main is
    /// work left behind; one holding none is not a finding.
    #[test]
    fn an_unclaimed_worktree_with_unlanded_commits_needs_action() {
        let now = 1_800_000_000;
        let machine = Machine {
            at: now,
            load: [1.0; 3],
            cores: 8,
            builds: Vec::new(),
            remote_runs: Vec::new(),
            app_builds: Vec::new(),
            landings: Vec::new(),
            design_runs: Vec::new(),
            unread: Vec::new(),
            commits: Default::default(),
            sccache: SccacheHealth {
                server: SccacheServer::Read {
                    executed: 1,
                    compared: None,
                },
                waiting: Vec::new(),
            },
            shells: Shells::default(),
            agents: Vec::new(),
            claude_sessions: Vec::new(),
            reserved_cores: Vec::new(),
            locks: Vec::new(),
            queues: Vec::new(),
        };
        let place = |n: usize| Place {
            label: format!("demo/side-{n}"),
            repo: "demo".to_string(),
            top: PathBuf::from(format!("/demo-worktrees/side-{n}")),
            root: PathBuf::from(format!("/volume/demo/side-{n}")),
        };
        let commit = Commit {
            sha: "abc".into(),
            full: "abc".into(),
            time: now,
            authored: now,
            subject: "Work".into(),
        };
        let git = |ahead: Vec<Commit>| {
            Ok(SideRead {
                head: None,
                ahead,
                main: "0".repeat(40),
                uncommitted: 0,
                last_write: None,
            })
        };
        let health = assess(
            now,
            DiskSpace {
                free_kib: 100 << 20,
                floor_kib: 30 << 20,
                hard_floor_kib: 10 << 20,
            },
            machine,
            &[place(1), place(2)],
            Vec::new(),
            LeftBehind {
                worktrees: vec![
                    Unclaimed {
                        place: 0,
                        git: git(vec![commit]),
                        kept_unknown: Some("project demo's lists: broken".to_string()),
                    },
                    Unclaimed {
                        place: 1,
                        git: git(Vec::new()),
                        kept_unknown: None,
                    },
                ],
                branches: Vec::new(),
            },
            Vec::new(),
        );
        assert_eq!(
            health.leftover,
            vec![Leftover::Waiting {
                name: "demo/side-1".to_string(),
                commits: 1,
                since: now
            }]
        );
        assert_eq!(health.findings.len(), 1, "{:?}", health.findings);
        assert!(
            health.findings[0]
                .advice
                .text
                .starts_with("worktree: demo/side-1 has no claim and 1 commit waiting to land"),
            "{:?}",
            health.findings
        );
        assert!(
            health.findings[0].advice.text.ends_with(
                "builds cannot tell whether an item is kept there, since project demo's lists: broken"
            ),
            "{:?}",
            health.findings
        );
    }

    /// A reading of the hosts that found nothing.
    fn nothing_scanned() -> Scanned {
        Scanned {
            scans: Vec::new(),
            install: Ok(crate::install_gate::InstallRead::Idle),
            holders: crate::job_claim::Holders::read().unwrap(),
            orphans: Vec::new(),
            caches: Ok(Vec::new()),
            at: 0,
        }
    }

    /// A host finding keeps its command apart from its text, for the
    /// dashboard to show; a host whose processes builds could not read over
    /// ssh adds a finding that says why.
    #[test]
    fn a_host_that_refuses_jobs_is_a_finding_that_names_its_command() {
        let refusal = crate::host::Refusal {
            host: "m1".to_string(),
            refused: crate::host::Refused::Jobs,
            at: 1_800_000_000,
            said: "git failed".to_string(),
        };
        let busy = vec![crate::stuck::HostBusy {
            host: "m1".to_string(),
            read: crate::stuck::HostRead::ScanFailed("ssh failed".to_string()),
        }];
        let found = host_findings(
            Path::new("/h"),
            &nothing_scanned(),
            &busy,
            &[refusal],
            &[],
            &[],
        );
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].kind, FindingKind::Busy);
        assert!(found[0].advice.line().contains("ssh failed"));
        let found = &found[1..];
        assert_eq!(found[0].kind, FindingKind::Host);
        assert_eq!(found[0].advice.command.as_deref(), Some("builds host list"));
        assert!(
            found[0]
                .advice
                .line()
                .ends_with("to probe every host now, run `builds host list`"),
            "{}",
            found[0].advice.line()
        );
    }

    #[test]
    fn a_process_placement_error_is_a_finding_after_a_successful_scan() {
        let host = Host {
            name: "m1".into(),
            target: Some("m1".into()),
            cores: 8,
            speed: None,
            band: None,
        };
        let mut scanned = nothing_scanned();
        scanned.scans.push((
            host,
            Ok(crate::host_scan::Scan {
                uid: 501,
                detached: Default::default(),
                active: Default::default(),
                at: 1_000,
                rows: Vec::new(),
                cpu_idle: Ok(10.0),
                jobs: Vec::new(),
                sccache: Ok(None),
                display: Ok(None),
            }),
        ));
        let busy = [crate::stuck::HostBusy {
            host: "m1".into(),
            read: crate::stuck::HostRead::PlacementFailed(
                "process lifetimes on m1: Permission denied".into(),
            ),
        }];

        let found = host_findings(Path::new("/h"), &scanned, &busy, &[], &[], &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, FindingKind::Busy);
        assert!(found[0].advice.line().contains("Permission denied"));
    }

    #[test]
    fn process_limit_health_keeps_zombie_parents_when_placement_fails() {
        let scratch = crate::testing::Scratch::new("health-lost-placement");
        let ssh = crate::testing::ssh_at(&scratch.script(
            "ssh",
            r#"case "${10}" in
  *"cpu_idle="*) printf '%s\n' uid=501 now=5000 cpu_idle=10 ps_follows=1 \
    '41 0 501 0.0 0:01 40:00 S /usr/bin/builds cargo test' \
    '43 41 501 0.0 11:01 40:00 S /tmp/target/debug/deps/demo-0123456789abcdef' \
    '46 43 501 0.0 0:01 39:00 Z (zombie)' ;;
  *"lsof -a -d cwd -Fpn -p 43,41'") exit 1 ;;
  *"ps -axww -o "*) echo "ps: Permission denied" >&2; exit 1 ;;
  *) exit 2 ;;
esac"#,
        ));
        let host = Host {
            name: "m1".into(),
            target: Some("m1".into()),
            cores: 8,
            speed: None,
            band: None,
        };
        let places = scratch.places();
        let home = places.home.clone();
        crate::process_readings::write(
            &home,
            &host.name,
            &[crate::process_readings::Reading {
                at: 4_940,
                procs: vec![crate::process_readings::Proc {
                    pid: 43,
                    start: 2_600,
                    cpu: 610.0,
                    active_at: Some(4_940),
                }],
            }],
        )
        .unwrap();
        let processes = HostProcesses::read(&ssh, &host, &places, None);
        assert!(
            processes
                .busy
                .report()
                .1
                .unwrap()
                .contains("ps: Permission denied")
        );
        let finding = processes
            .limit_finding(
                &host,
                crate::proc_limit::ProcessUse {
                    count: 7_300,
                    limit: 8_000,
                },
            )
            .unwrap();
        assert_eq!(finding.kind, FindingKind::ProcessLimit);
        assert!(finding.advice.text.contains("pid 43"));
    }

    /// A host whose Xcode cannot start is a finding that names the fix
    /// xcodebuild named and the command that lets mac and ios app builds use the host
    /// again.
    #[test]
    fn a_host_whose_xcode_cannot_start_names_the_fix_and_how_to_use_it_again() {
        let refusal = crate::host::Refusal {
            host: "m1".to_string(),
            refused: crate::host::Refused::AppBuilds(crate::host::AppFault::Xcode),
            at: 1_800_000_000,
            said: "A required plugin failed to load. Please ensure system content is up-to-date, try running 'xcodebuild -runFirstLaunch'.".to_string(),
        };
        let found = host_findings(
            Path::new("/h"),
            &nothing_scanned(),
            &[],
            &[refusal],
            &[],
            &[],
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].kind, FindingKind::Host);
        assert_eq!(
            found[0].advice.command.as_deref(),
            Some("builds host clear-xcode m1")
        );
        let line = found[0].advice.line();
        assert!(
            line.starts_with(
                "host m1 cannot run steps that open windows: its Xcode cannot start (since "
            ) && line.contains("Mac and iOS app builds skip its app checkouts")
                && line.contains("Run sudo xcodebuild -runFirstLaunch on m1"),
            "{line}"
        );
    }

    /// A host whose UI tests timed out gets one line, the one
    /// ui_test_settings writes, not a second one from its record.
    #[test]
    fn a_host_whose_ui_tests_timed_out_is_one_finding() {
        let refusal = crate::host::Refusal {
            host: "m1".to_string(),
            refused: crate::host::Refused::AppBuilds(crate::host::AppFault::UiAutomation),
            at: 1_800_000_000,
            said: "Timed out while enabling automation mode.".to_string(),
        };
        assert_eq!(
            crate::host::refusal_finding(&refusal).command.as_deref(),
            Some("builds host setup m1")
        );
        let found = host_findings(
            Path::new("/h"),
            &nothing_scanned(),
            &[],
            &[refusal],
            &[],
            &[],
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].advice.command.as_deref(),
            Some("builds host setup m1")
        );
    }

    /// A dashboard that runs is no finding; none running is one that says
    /// how to start it.
    #[test]
    fn health_asks_for_a_dashboard_only_when_none_runs() {
        assert_eq!(dashboard_finding(Some(70525)), None);
        let found = dashboard_finding(None).expect("a finding");
        assert_eq!(found.kind, FindingKind::Dashboard);
        assert_eq!(found.advice.command.as_deref(), Some("builds dashboard"));
    }
}
