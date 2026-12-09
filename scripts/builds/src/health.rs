//! The machine's health: what its worktrees and processes are doing now, which the dashboard draws and `builds fix` reads
//! to decide which claims to release. The dashboard's daemon judges it from
//! its readings and `builds fix` asks the daemon, or reads it itself when no
//! daemon answers. It reads; the one thing it keeps is its own record of
//! sccache's finished compiles.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cargo_place::RemoteRun;
use crate::checkout::{Root, parallel_map};
use crate::claim::Claim;
use crate::design_run::{DesignCommand, DesignRun};
use crate::fail;
use crate::fail::Result;
use crate::host::Host;
#[cfg(test)]
use crate::lists::store::stores;
use crate::lists::store::{Loaded, Store, load_stores};
use crate::procs::{
    BUILD_NAMES, BuildProcess, Place, Processes, build_processes, cores, live_args,
    live_place_of_process, load_average, place_of_process,
};
use crate::shells::Shells;
use crate::side_git::SideRead;
use crate::tool::Tool;

/// What git said of a side worktree, or what it said when the read failed.
pub type GitRead = std::result::Result<SideRead, String>;

#[derive(Clone, Serialize, Deserialize)]
pub struct Health {
    pub worktrees: Vec<WorktreeHealth>,
    /// The line that says who paused builds, when and why (pause.rs); None
    /// while builds runs.
    pub paused: Option<String>,
    /// The work with commits waiting to land and no claim, one entry for
    /// each: the dashboard's Leftover work list.
    pub leftover: Vec<Leftover>,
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
    pub building: Vec<BuildProcess>,
    /// Its `builds cargo` runs whose cargo runs on another host.
    pub remote_runs: Vec<RemoteRun>,
    /// The `builds app-build` requests that build for it
    /// (`AppBuildRun::builds_for`).
    pub app_builds: Vec<AppBuildRun>,
    /// The `builds land` processes that land in it, running or waiting for
    /// another landing.
    pub landings: Vec<LandingRun>,
    /// The board comparisons that run in it.
    pub design_runs: Vec<DesignRun>,
}

/// A `builds app-build` request that runs: the process that the person or
/// agent started. It runs one process for each app it builds, which builds
/// in the worktree it was run from or in a job worktree here or on another
/// host (app_site.rs), and waits until every app's process ends.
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

    /// Its landings, app build requests and board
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
    /// The Claude Code sessions that run (claude_sessions.rs).
    pub claude_sessions: Vec<crate::claude_sessions::Running>,
    pub shells: Shells,
    /// The line that says builds is paused (pause.rs); None while it runs.
    pub paused: Option<String>,
}

/// Reads the processes now: build processes placed in <places>, the
/// `builds cargo` runs there that use one of <hosts>, the `builds app-build`
/// requests and agent shells.
pub fn sample(
    places: &[Place],
    hosts: &[Host],
    machine: &crate::places::Places,
    now: i64,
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
    let mut shells = crate::shells::judge(
        &crate::shells::gather(&processes, machine.uid),
        now,
        &machine.home,
        places,
        &sessions,
    );
    shells.drop_idle();
    let paused = match crate::pause::read(machine) {
        Ok(pause) => pause.map(|pause| pause.line()),
        Err(error) => {
            unread.push(format!(
                "{}, so health cannot tell whether builds is paused",
                error.text()
            ));
            None
        }
    };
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
        shells,
        claude_sessions,
        paused,
    })
}

/// The label of the checkout the working directory of process <pid> is in.
fn started_from(places: &[Place], pid: i32) -> Option<String> {
    place_of_process(places, pid).map(|at| places[at].label.clone())
}

/// A claimed side worktree as health judges it.
pub struct Claimed {
    /// Its index among the places the machine was sampled with.
    pub place: usize,
    pub claim: Claim,
    pub branch: Option<String>,
    pub git: GitRead,
    pub noted_at: i64,
}

/// A side worktree with no claim that holds commits missing from origin/main:
/// work an agent left behind. Never a worktree an open item is kept in,
/// whose work waits there for the item (lists/kept_work.rs).
pub struct Unclaimed {
    pub place: usize,
    pub git: GitRead,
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

/// Judges the machine's worktrees and the work left behind.
pub fn assess(
    now: i64,
    machine: Machine,
    places: &[Place],
    claimed: Vec<Claimed>,
    left: LeftBehind,
) -> Health {
    let mut left = left;
    // While a landing runs, its worktree has other commits checked out.
    left.branches.retain(|branch| {
        !machine.landings.iter().any(|landing| {
            places[landing.place].repo == branch.repo
                && landing.branch.as_ref() == Some(&branch.branch)
        })
    });
    let mut leftover = Vec::new();
    for Unclaimed { place, git } in left.worktrees {
        match &git {
            Ok(read) => {
                if let Some(oldest) = read.ahead.last() {
                    leftover.push(Leftover::Waiting {
                        name: places[place].label.clone(),
                        commits: read.ahead.len(),
                        since: oldest.time,
                    });
                }
            }
            Err(error) => leftover.push(Leftover::Unread {
                name: places[place].label.clone(),
                error: error.clone(),
            }),
        }
    }
    for branch in &left.branches {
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
        noted_at,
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
            .expect("the claim has a start")
            // A write after this reading started is not later than the reading.
            .min(now);
        // A held claim is quiet on purpose: its note says why.
        let held = claim.is_held();
        let idle_for_release = !held
            && git.is_ok()
            && building.is_empty()
            && remote_runs.is_empty()
            && app_builds.is_empty()
            && landings.is_empty()
            && design_runs.is_empty();
        worktrees.push(WorktreeHealth {
            checkout: label,
            path: places[place].top.display().to_string(),
            claim,
            branch,
            git,
            moved_at,
            idle_for_release,
            building,
            remote_runs,
            app_builds,
            landings,
            design_runs,
        });
    }
    Health {
        worktrees,
        paused: machine.paused,
        leftover,
    }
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

/// The agent shells that run now, read from the process list, with the junk
/// among them that `builds fix --stop-junk` stops (`sample` leaves out idle
/// ones).
pub(crate) fn current_shells(tool: &Tool) -> Result<Shells> {
    let roots = tool.roots()?;
    let machine = sample(
        &places_of(&roots),
        &crate::host::all(&tool.places)?,
        &tool.places,
        tool.now,
    )?;
    Ok(machine.shells)
}

pub(crate) fn project_lists(
    projects: &Result<Vec<Store>>,
) -> std::result::Result<Vec<Loaded>, String> {
    projects
        .as_deref()
        .map(load_stores)
        .map_err(ToString::to_string)
}

/// The reading the fixes judge claims by: the daemon's, when it answers,
/// else one read here.
pub(crate) fn report_health(
    tool: &Tool,
    loaded: &std::result::Result<Vec<Loaded>, String>,
    timing: &mut crate::fix_timing::Timing,
) -> Result<Health> {
    let cached = loaded
        .as_ref()
        .is_ok_and(|stores| stores.iter().all(|store| store.lists.is_ok()))
        .then(|| crate::daemon::client::health(&tool.places))
        .flatten();
    timing.done("ask the daemon");
    match cached {
        Some(health) => Ok(health),
        None => read_health(tool, loaded, timing),
    }
}

fn read_health(
    tool: &Tool,
    loaded: &std::result::Result<Vec<Loaded>, String>,
    timing: &mut crate::fix_timing::Timing,
) -> Result<Health> {
    let now = tool.now;
    let roots = tool.roots()?;
    let live: Vec<&Root> = roots.iter().filter(|root| root.live.is_some()).collect();
    let places = places_of(&roots);
    timing.done("read: roots");
    let machine = sample(&places, &crate::host::all(&tool.places)?, &tool.places, now)?;
    timing.done("read: sample hosts");
    let mut claimed = Vec::new();
    let mut unclaimed = Vec::new();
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
            // A worktree left out would read as one with no claim, and each
            // judgment built on the claims would be wrong.
            Err(damaged) => fail!("health could not read the claims: {}", damaged.text()),
        }
    }
    let unclaimed_gits = parallel_map(&unclaimed, |(_, checkout)| {
        crate::side_git::read(&checkout.top)
    });
    let unclaimed: Vec<Unclaimed> = unclaimed
        .into_iter()
        .zip(unclaimed_gits)
        .map(|((place, _), git)| Unclaimed { place, git })
        .collect();
    let gits = parallel_map(&claimed, |(_, checkout, _, _)| {
        crate::side_git::read(&checkout.top)
    });
    let mut judged = Vec::new();
    for ((place, checkout, claim, noted_at), git) in claimed.into_iter().zip(gits) {
        let branch = checkout.branch()?;
        judged.push(Claimed {
            place,
            claim,
            branch,
            git,
            noted_at,
        });
    }
    timing.done("read: claims and git");
    let mut loose = Vec::new();
    for main in mains_of(&roots) {
        match crate::unlanded::loose_branches(&main, &mut crate::unlanded::Judged::default()) {
            Ok(found) => loose.extend(found),
            Err(error) => crate::output::note(format!(
                "health could not read the branches of {}: {}",
                main.display(),
                error.text()
            )),
        }
    }
    timing.done("read: loose branches");
    Ok(assess(
        now,
        machine,
        &places,
        judged,
        LeftBehind {
            worktrees: unclaimed,
            branches: crate::unlanded::unheld(loose, loaded),
        },
    ))
}

fn root_repo(root: &Root) -> String {
    root.path
        .parent()
        .map(crate::checkout::file_name)
        .unwrap_or_default()
}

/// What the daemon and `builds fix` read of the hosts as a whole.
pub struct Scanned {
    /// Each host's scan (host_scan.rs), this Mac's among them.
    pub scans: Vec<(Host, std::result::Result<crate::host_scan::Scan, String>)>,
    pub holders: crate::job_claim::Holders,
    /// The coordinator's clock when it asked the hosts.
    pub at: i64,
}

impl Scanned {
    /// Judges each host's <scans>, given this Mac's processes as <holders>
    /// read them before the scans, at <now>: each host's compile cache, whose
    /// reading joins the record under <places>' home.
    pub fn judge(
        places: &crate::places::Places,
        scans: Vec<(Host, std::result::Result<crate::host_scan::Scan, String>)>,
        holders: &crate::job_claim::Holders,
        now: i64,
    ) -> Scanned {
        if let Err(fault) = crate::sccache_history::record_scans(&places.home, &scans, now) {
            crate::output::note(format!(
                "could not record the hosts' compile cache readings: {}",
                fault.text()
            ));
        }
        Scanned {
            holders: holders.clone(),
            scans,
            at: now,
        }
    }
}

/// Gathers the machine's health now, reading everything itself.
#[cfg(test)]
pub fn health(tool: &Tool) -> Result<Health> {
    let projects = stores(&tool.places);
    let mut timing = crate::fix_timing::Timing::start("the health reading");
    read_health(tool, &project_lists(&projects), &mut timing)
}

/// The Claude Code sessions that run, read once for a health command, or why
/// they could not be read.
pub(crate) type ClaudeSessions = std::result::Result<Vec<crate::claude_sessions::Running>, String>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_git::SideRead;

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
            shells: Shells::default(),
            claude_sessions: Vec::new(),
            paused: None,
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
            noted_at: 0,
        };
        let health = assess(now, machine, &[place], vec![claimed], LeftBehind::default());
        assert!(!health.worktrees[0].idle_for_release);
    }

    /// A claimed worktree with no change for hours is building while a
    /// `builds app-build` of its branch runs, wherever it was run from and
    /// wherever its apps build; an app build of another branch run from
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
                shells: Shells::default(),
                claude_sessions: Vec::new(),
                paused: None,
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
                noted_at: 0,
            };
            assess(now, machine, &[place], vec![claimed], LeftBehind::default())
        };
        let building = judge(vec![run("work")]);
        assert!(!building.worktrees[0].idle_for_release);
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
                shells: Shells::default(),
                claude_sessions: Vec::new(),
                paused: None,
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
                noted_at: 0,
            };
            assess(now, machine, &[place], vec![claimed], LeftBehind::default())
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
        assert!(!waiting.worktrees[0].idle_for_release);
        assert!(!waiting.worktrees[0].idle_for_release);
        let running = judge(vec![LandingRun {
            pid: 5151,
            place: 0,
            branch: None,
            waits: LandingWait::Nothing,
        }]);
        assert!(!running.worktrees[0].idle_for_release);
        let none = judge(Vec::new());
        assert!(none.worktrees[0].idle_for_release);
    }
}
