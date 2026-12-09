//! When each claimed worktree last moved, which decides whether its claim has
//! stood still long enough to release (`fixes::release_stalled_claims`). A
//! worktree moved when its claim was written, when its git changed, when a
//! review of its branch changed, when a branch it lands ended, and when
//! a process that works for it did something: the processes whose working
//! folder is in the worktree, the builds, runs and app builds that name it,
//! and the processes they start.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;

use crate::command::{Command, review};
use crate::db::Sql;
use crate::design_run::DesignCommand;
use crate::fail::{Fail, Result};
use crate::health::{Health, Scanned, WorktreeHealth};
use crate::host_scan::{Row, arguments, program};
use crate::install_gate::Stores;
use crate::lists::store::Loaded;
use crate::places::Places;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Worktree(String),
    Process(String, i32),
}

impl Key {
    fn local(pid: i32) -> Self {
        Self::Process(crate::host::LOCAL.to_string(), pid)
    }
}

/// A worktree or a process, when it last moved, and the processes that do its
/// work: it moved when one of them did.
struct Work {
    moved_at: Option<i64>,
    doing: BTreeSet<Key>,
}

impl Work {
    fn new(moved_at: Option<i64>) -> Self {
        Self {
            moved_at,
            doing: BTreeSet::new(),
        }
    }
}

#[derive(Default)]
struct WorkGraph(BTreeMap<Key, Work>);

impl WorkGraph {
    fn get_mut(&mut self, key: &Key) -> Option<&mut Work> {
        self.0.get_mut(key)
    }

    fn moved_at(
        &self,
        key: &Key,
        known: &mut BTreeMap<Key, Option<i64>>,
        path: &mut BTreeSet<Key>,
    ) -> Option<i64> {
        if let Some(at) = known.get(key) {
            return *at;
        }
        let work = self.0.get(key)?;
        if !path.insert(key.clone()) {
            return work.moved_at;
        }
        let at = work
            .moved_at
            .into_iter()
            .chain(
                work.doing
                    .iter()
                    .filter_map(|child| self.moved_at(child, known, path)),
            )
            .max();
        path.remove(key);
        known.insert(key.clone(), at);
        at
    }

    fn times(&self) -> BTreeMap<Key, Option<i64>> {
        let mut times = BTreeMap::new();
        for key in self.0.keys() {
            self.moved_at(key, &mut times, &mut BTreeSet::new());
        }
        times
    }
}

fn worktree_pids(tree: &WorktreeHealth) -> impl Iterator<Item = i32> + '_ {
    tree.building
        .iter()
        .map(|run| run.pid)
        .chain(tree.remote_runs.iter().map(|run| run.pid))
        .chain(tree.branch_runs().map(|(_, pid)| pid))
        .chain(tree.app_build)
        .chain(tree.in_line.iter().map(|run| run.pid))
}

/// Adds a node for each worktree of <health>: its own time, the time of the
/// reviews of its branch, the time a branch it works on ended, and the
/// processes that work for it, among them <owned>, the processes whose
/// working folder is in it.
fn worktrees(
    graph: &mut WorkGraph,
    health: &Health,
    owned: &BTreeMap<String, Vec<Key>>,
    progress: Option<&Progress>,
) {
    for tree in &health.worktrees {
        let mut work = Work::new(Some(tree.moved_at));
        let (repo, _) = tree
            .checkout
            .split_once('/')
            .expect("worktree labels include the repo");
        if let Some(branch) = tree.branch_at_work() {
            for review in progress
                .into_iter()
                .flat_map(|progress| progress.0.values())
                .filter_map(|project| project.as_ref().ok())
                .flat_map(|project| &project.reviews)
            {
                if review.landing.repo == repo
                    && review.landing.key.strip_prefix("branch:") == Some(branch)
                {
                    work.moved_at = work.moved_at.max(Some(review.at));
                }
            }
        }
        if let Some(progress) = progress {
            work.moved_at = work.moved_at.max(progress.for_branch(repo, tree));
        }
        work.doing.extend(
            worktree_pids(tree)
                .map(Key::local)
                .filter(|key| graph.0.contains_key(key)),
        );
        work.doing
            .extend(owned.get(&tree.path).into_iter().flatten().cloned());
        graph.0.insert(Key::Worktree(tree.path.clone()), work);
    }
}

fn command_kind(row: &Row) -> Option<&'static str> {
    use Command::*;
    if program(row) != "builds" {
        return None;
    }
    let words = arguments(row);
    let parsed = Command::of(&words)?;
    let command = parsed.command;
    match command {
        AppBuild(_) | BuildApp | Lock => Some("app build"),
        Land => Some("landing"),
        Install => Some("install"),
        Review(review::Wait) => Some("review wait"),
        // The reviews that ask reviewers, which hold the stores for their
        // whole run.
        Review(_) if command.stores() == Stores::ForLife => Some("review"),
        Cargo | Lake | Remote(_) | Checks(_) => Some("process"),
        _ if command.starts_agent() => Some("agent"),
        _ => DesignCommand::of_words(&words).map(DesignCommand::word),
    }
}

/// When the newest write to an agent's log happened, for <pid> when it is a
/// `builds agent run` or `resume`, which holds the log open. A claude process
/// that builds started writes nothing there itself: its output goes to builds
/// through a pipe, so its movement is builds' write to the log.
fn agent_log_at(pid: i32) -> Option<i64> {
    crate::procs::open_files(pid)
        .iter()
        .filter(|path| crate::agent_launch::is_log(path))
        .filter_map(|path| std::fs::metadata(path).ok())
        .map(|meta| meta.mtime())
        .max()
}

fn output_at(pid: i32) -> std::result::Result<Option<i64>, String> {
    let mut newest = None;
    for path in crate::procs::output_paths(pid) {
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => newest = newest.max(Some(meta.mtime())),
            Ok(_) => {}
            // The process may close or replace a descriptor after the scan.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "could not read output at {}: {error}",
                    path.display()
                ));
            }
        }
    }
    Ok(newest)
}

/// Adds a node for each process of <scanned>'s hosts that works for a worktree
/// or for a build, with the processes it starts, and returns for each worktree
/// path the processes of this Mac that run in it.
fn process_work(
    graph: &mut WorkGraph,
    health: &Health,
    scanned: &Scanned,
) -> BTreeMap<String, Vec<Key>> {
    let assigned: BTreeSet<_> = health
        .worktrees
        .iter()
        .flat_map(worktree_pids)
        .chain(
            health
                .locks
                .iter()
                .filter_map(|lock| lock.holder.as_ref().map(|h| h.pid)),
        )
        .chain(
            health
                .queues
                .iter()
                .flat_map(|q| q.queue.iter().map(|entry| entry.pid)),
        )
        .collect();
    let mut owned: BTreeMap<String, Vec<Key>> = BTreeMap::new();
    for (host, scan) in &scanned.scans {
        let Ok(scan) = scan else { continue };
        let local = host.target.is_none();
        let key = |pid| Key::Process(host.name.clone(), pid);
        let mut roots = BTreeSet::new();
        if local {
            roots.extend(&assigned);
            for row in scan
                .rows
                .iter()
                .filter(|row| row.uid == scan.uid && !row.zombie)
            {
                if program(row) == "builds"
                    && Command::of(&arguments(row)).is_some_and(|parsed| {
                        matches!(
                            parsed.command,
                            Command::Fix | Command::Dashboard(_) | Command::Version
                        )
                    })
                {
                    continue;
                }
                let explicit =
                    command_kind(row).is_some() || crate::shells::is_agent_command(&row.command);
                let here = scan.here.get(&row.pid);
                let checkout = here.and_then(|here| here.cwd.as_ref()).and_then(|cwd| {
                    crate::procs::deepest_containing(
                        health.worktrees.iter().map(|tree| Path::new(&tree.path)),
                        cwd,
                    )
                    .map(|at| &health.worktrees[at])
                });
                if let Some(tree) = checkout {
                    owned
                        .entry(tree.path.clone())
                        .or_default()
                        .push(key(row.pid));
                }
                if explicit || checkout.is_some() || here.is_some_and(|here| here.agent) {
                    roots.insert(row.pid);
                }
            }
        }
        roots.extend(scan.jobs.iter().map(|job| job.leader));
        let rows = crate::host_scan::trees(&scan.rows, &roots);
        let mut children: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for row in rows.iter().filter(|row| !row.zombie) {
            children.entry(row.ppid).or_default().push(row.pid);
        }
        let by_pid: BTreeMap<i32, &Row> = rows.iter().map(|row| (row.pid, *row)).collect();
        for row in rows.into_iter().filter(|row| !row.zombie) {
            let pid = row.pid;
            let activity = scan
                .active
                .get(&pid)
                .map(|at| scanned.at - (scan.at - at).max(0));
            // The builds command that starts an agent holds its log, and the
            // agent's own process writes only to builds through a pipe.
            let holder = match (command_kind(row), by_pid.get(&row.ppid)) {
                (Some("agent"), _) => Some(pid),
                (_, Some(parent)) if command_kind(parent) == Some("agent") => Some(parent.pid),
                _ => None,
            };
            let log = holder.filter(|_| local).and_then(agent_log_at);
            let at = match if local { output_at(pid) } else { Ok(None) } {
                Ok(output) => activity.max(output).max(log),
                Err(error) => {
                    crate::output::note(format!("process {pid}: {error}"));
                    activity
                }
            };
            let mut work = Work::new(at);
            work.doing.extend(
                children
                    .get(&pid)
                    .into_iter()
                    .flatten()
                    .map(|pid| key(*pid)),
            );
            graph.0.insert(key(pid), work);
        }
    }
    for (host, scan) in &scanned.scans {
        let Ok(scan) = scan else { continue };
        for job in &scan.jobs {
            if scanned.holders.holder(&job.run) == Some(crate::job_claim::Holder::Runs)
                && let Some(caller) = job.caller()
                && let Some(work) = graph.get_mut(&Key::local(caller))
            {
                work.doing
                    .insert(Key::Process(host.name.clone(), job.leader));
            }
        }
    }
    owned
}

/// Moves each app lock guard under its parent, and sets the time of a process
/// that holds an app lock to the time its run moved.
fn lock_holders(graph: &mut WorkGraph, health: &Health, scanned: &Scanned) {
    if let Some((_, Ok(local))) = scanned.scans.iter().find(|(host, _)| host.target.is_none()) {
        for row in &local.rows {
            // The guard holds an app build's lock for the life of its parent
            // and does nothing else, so it moves when its parent moves.
            if program(row) == "builds"
                && arguments(row) == [crate::app_lock_guard::COMMAND]
                && let Some(work) = graph.get_mut(&Key::local(row.pid))
            {
                work.doing.insert(Key::local(row.ppid));
                if let Some(parent) = graph.get_mut(&Key::local(row.ppid)) {
                    parent.doing.remove(&Key::local(row.pid));
                }
            }
        }
    }
    for lock in &health.locks {
        if let Some(holder) = &lock.holder
            && let Some(work) = graph.get_mut(&Key::local(holder.pid))
            && let Some(run) = &holder.run
        {
            work.moved_at = work.moved_at.max(Some(run.moved_at));
        }
    }
}

/// Progress that the fixes read from the stores.
#[derive(Default)]
pub struct Progress(BTreeMap<String, std::result::Result<Arc<ProjectProgress>, String>>);

struct ProjectProgress {
    reviews: Vec<crate::review::record::ReviewProgress>,
    ends: Vec<crate::branch_end::BranchEnd>,
}

impl ProjectProgress {
    fn read(store: &crate::lists::store::Store) -> Result<Self> {
        let db = store.open_existing()?;
        db.execute_batch("BEGIN").sql()?;
        let reviews = crate::review::record::open_progress(&db)?;
        let mut ends = crate::app_timing::branch_ends(&db)?;
        ends.extend(crate::land_run::branch_ends(&db)?);
        db.execute_batch("END").sql()?;
        Ok(Self { reviews, ends })
    }
}

impl Progress {
    pub fn read(
        places: &Places,
        loaded: &std::result::Result<Vec<Loaded>, String>,
    ) -> std::result::Result<Self, String> {
        let projects = loaded.as_ref().map_err(Clone::clone)?;
        let mut progress = BTreeMap::new();
        for project in projects {
            let name = &project.project;
            let store = crate::lists::store::Store::named(places, name).map_err(Fail::text)?;
            progress.insert(
                name.clone(),
                ProjectProgress::read(&store)
                    .map(Arc::new)
                    .map_err(Fail::text),
            );
        }
        Ok(Self(progress))
    }

    pub fn complete(&self) -> bool {
        self.0.values().all(|project| project.is_ok())
    }

    fn for_branch(&self, repo: &str, tree: &WorktreeHealth) -> Option<i64> {
        self.0
            .values()
            .filter_map(|project| project.as_ref().ok())
            .flat_map(|project| &project.ends)
            .filter(|end| {
                end.repo == repo
                    && (tree.branch_at_work() == Some(end.reference.as_str())
                        || tree.git.as_ref().is_ok_and(|git| git.owns(&end.reference)))
            })
            .map(|end| end.at)
            .max()
    }
}

/// Sets the time each worktree of <health> last moved, and whether its claim
/// may be released: only when <progress> read every project and this Mac's
/// processes were read.
pub fn append(
    health: &mut Health,
    progress: &std::result::Result<Progress, String>,
    scanned: &Scanned,
) {
    let mut graph = WorkGraph::default();
    let has_progress = progress.as_ref().is_ok_and(Progress::complete);
    let progress = progress.as_ref().ok();
    let owned = process_work(&mut graph, health, scanned);
    lock_holders(&mut graph, health, scanned);
    worktrees(&mut graph, health, &owned, progress);
    let times = graph.times();
    let local_scan = scanned
        .scans
        .iter()
        .any(|(host, scan)| host.target.is_none() && scan.is_ok());
    for tree in &mut health.worktrees {
        let key = Key::Worktree(tree.path.clone());
        tree.moved_at = times[&key].expect("the worktree has a claim time");
        tree.idle_for_release &= has_progress && local_scan;
    }
}

#[cfg(test)]
#[path = "worktree_movement_tests.rs"]
mod tests;
