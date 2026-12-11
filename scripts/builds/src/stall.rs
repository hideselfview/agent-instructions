//! The Bazel runs that stall, and what builds says of each. A run stalls when
//! one of three things holds of it:
//!
//!  - `Kind::NoProgress`: the count of its finished steps has stayed the same
//!    for `NO_PROGRESS_LIMIT` and none of its steps runs, as Bazel's last
//!    progress line counts them (bazel_events.rs);
//!  - `Kind::NoWorker`: steps wait in the scheduler's queue for properties
//!    that no connected worker offers and no cloud box would offer, so they
//!    wait for ever (`unoffered`);
//!  - `Kind::ServerBusy`: its Bazel client has written no event file for
//!    `SERVER_WAIT_LIMIT`, which means it waits for its server to end another
//!    command (Bazel starts the file when a command starts).
//!
//! The daemon reads the runs, the workers and the queue as it does for the
//! actions table (daemon/actions.rs), gives them to a `Watch` and tells the
//! project's coordinator of each stall once (`Stall::text`). A `builds bazel`
//! run asks the same question of its own run and cancels it on `NoWorker`
//! (bazel.rs).

use std::collections::{BTreeMap, BTreeSet};

use crate::bazel::{Running, Verb};
use crate::nativelink_queue::Queued;
use crate::nativelink_workers::{COUNTED, EXACT, Worker, counts_that_are_no_number, matched};

const MINUTE_MS: u64 = 60_000;

/// How long the finished count stays the same, with no step running, before
/// the run has stalled.
pub const NO_PROGRESS_LIMIT: u64 = 10 * MINUTE_MS;

/// How long a client waits for its server before the run has stalled.
pub const SERVER_WAIT_LIMIT: u64 = 2 * MINUTE_MS;

/// How long a step waits in the queue before builds says no worker offers
/// what it asks for: a worker that restarts is absent for some seconds, and
/// every step then asks for what no connected worker offers.
pub const UNOFFERED_LIMIT: u64 = 2 * MINUTE_MS;

/// Why a run stalled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    NoProgress,
    NoWorker,
    ServerBusy,
}

/// A request that no connected worker offers and no cloud box would offer,
/// with how many steps wait with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unoffered {
    /// The properties the scheduler matches (`EXACT`, `COUNTED`) in the
    /// request, in name order.
    pub asks: BTreeMap<String, String>,
    pub steps: usize,
}

impl Unoffered {
    /// `OSFamily=linux, cpu_arch=x86_64`.
    pub fn words(&self) -> String {
        join(&self.asks)
    }
}

fn join(properties: &BTreeMap<String, String>) -> String {
    properties
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether a cloud box that builds would start offers what <asks> asks for:
/// its exact properties (`cloud_worker::OFFERS`) and as many of each counted
/// one as it asks.
fn box_offers(asks: &BTreeMap<String, String>) -> bool {
    let mut offered: BTreeMap<String, String> = crate::cloud_worker::OFFERS
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    for counted in COUNTED {
        offered.insert(counted.name.to_string(), u64::MAX.to_string());
    }
    crate::nativelink_workers::offers(&offered, asks)
}

/// The requests of the steps that have waited `UNOFFERED_LIMIT` at <now_ms>
/// in <queued> and that no worker of <workers> offers, nor a cloud box would.
/// With no worker connected nothing is unoffered: the scheduler then has no
/// workers at all, which is no request that no worker offers.
pub fn unoffered(queued: &[Queued], workers: &[Worker], now_ms: u64) -> Vec<Unoffered> {
    if workers.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<Unoffered> = Vec::new();
    for step in queued {
        if now_ms.saturating_sub(step.queued_since_ms) < UNOFFERED_LIMIT {
            continue;
        }
        let asks = matched(&step.platform_properties);
        if workers.iter().any(|worker| worker.offers(&asks)) || box_offers(&asks) {
            continue;
        }
        match found.iter_mut().find(|other| other.asks == asks) {
            Some(other) => other.steps += 1,
            None => found.push(Unoffered { asks, steps: 1 }),
        }
    }
    found
}

/// What the connected workers offer, for a message: each worker's exact
/// properties, and what a cloud box would offer.
pub fn offers_words(workers: &[Worker]) -> String {
    let mut lines: Vec<String> = workers
        .iter()
        .map(|worker| {
            let exact: BTreeMap<String, String> = matched(&worker.platform_properties)
                .into_iter()
                .filter(|(name, _)| EXACT.contains(&name.as_str()))
                .collect();
            format!("{}: {}", worker.name().unwrap_or(&worker.id), join(&exact))
        })
        .collect();
    lines.sort();
    let boxes: BTreeMap<String, String> = crate::cloud_worker::OFFERS
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    lines.push(format!("a cloud box that builds starts: {}", join(&boxes)));
    lines.join("; ")
}

/// Why steps that ask for <unoffered> cannot run, given the <workers>.
pub fn no_worker_words(unoffered: &[Unoffered], workers: &[Worker]) -> String {
    let asked: Vec<String> = unoffered
        .iter()
        .map(|asks| format!("{} steps ask for {}", asks.steps, asks.words()))
        .collect();
    format!(
        "{}, which no connected worker offers and no cloud box would offer. Offered: {}",
        asked.join("; "),
        offers_words(workers)
    )
}

/// How many steps of <run> wait for the scheduler by Bazel's last progress
/// line: 0 before Bazel has written its event file, None when the file cannot
/// be read.
fn waiting(run: &Running) -> Option<u64> {
    match &run.events {
        Ok(Some(progress)) => Some(progress.waiting),
        Ok(None) => Some(0),
        Err(_) => None,
    }
}

/// Whether <run> is the only one of <runs> with steps that wait for the
/// scheduler, so the steps that no worker offers are its own: the scheduler's
/// queue names no run. A run whose event file cannot be read may wait too, so
/// then no run is the only one.
pub fn alone_waiting(runs: &[Running], run: &Running) -> bool {
    waiting(run).is_some_and(|waits| waits > 0)
        && runs.iter().all(|other| {
            other.owner.run == run.owner.run || waiting(other).is_some_and(|waits| waits == 0)
        })
}

/// Why the run <me> (`Owner::run`) among <runs> cannot go on, when steps that
/// no worker offers wait in <queued> and no other run waits for the scheduler,
/// so the steps are its own (`alone_waiting`); None otherwise.
pub fn no_worker_cause(
    now_ms: u64,
    runs: &[Running],
    me: &str,
    workers: &[Worker],
    queued: &[Queued],
) -> Option<String> {
    let run = runs.iter().find(|run| run.owner.run == me)?;
    let unoffered = unoffered(queued, workers, now_ms);
    (!unoffered.is_empty() && alone_waiting(runs, run))
        .then(|| no_worker_words(&unoffered, workers))
}

/// Whether <command>, Bazel's verb and the words after it, runs actions: only
/// then does Bazel write an event file (bazel.rs `words`).
pub fn is_executing(command: &str) -> bool {
    command
        .split_whitespace()
        .next()
        .and_then(|verb| Verb::of(verb).ok())
        .is_some_and(Verb::executes)
}

/// A run that stalled, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct Stall {
    pub run: crate::bazel::Owner,
    pub kind: Kind,
    /// The reason, in words.
    pub why: String,
}

impl Stall {
    /// What builds tells the coordinator: the agent, the worktree, the command
    /// and the reason.
    pub fn text(&self) -> String {
        let agent = self.run.agent.as_deref().unwrap_or("no agent");
        format!(
            "a Bazel run stalled. Agent: {agent}. Worktree: {}. Command: bazel {}. Why: {}",
            self.run.checkout, self.run.command, self.why
        )
    }
}

/// What became of the message about a stall.
#[derive(Debug, PartialEq, Eq)]
pub enum Told {
    /// The run's project has a coordinator that listens, and builds sent it
    /// the message (`coordinator::tell`).
    Coordinator(crate::coordinator::Told),
    /// The run belongs to no project, so no coordinator is the one to tell.
    NoProject,
}

impl Told {
    /// Whether nobody needs telling again: a coordinator got the message, or
    /// the run has no project. A project with no listening coordinator is told
    /// when one listens.
    pub fn done(&self) -> bool {
        !matches!(self, Told::Coordinator(crate::coordinator::Told::Nobody))
    }
}

/// Tells the coordinator of the project of <stall>'s run what stalled.
pub fn tell(
    places: &crate::places::Places,
    sessions: &crate::inbox::Sessions,
    stall: &Stall,
) -> crate::fail::Result<Told> {
    let Some(project) = &stall.run.project else {
        return Ok(Told::NoProject);
    };
    let store = crate::lists::store::Store::named(places, project)?;
    let running = crate::claude_sessions::running_sessions(places)?;
    crate::coordinator::tell(
        &*store.open_existing()?,
        project,
        sessions,
        &running,
        &stall.text(),
    )
    .map(Told::Coordinator)
}

/// What a `Watch` knows of a run it read before.
#[derive(Clone, Debug, Default)]
struct Seen {
    /// The finished count of the last reading, and since when it has stayed
    /// the same with no step running.
    finished: Option<u64>,
    idle_since: u64,
    /// Since when the run's event file has been missing; None while it exists.
    no_events_since: Option<u64>,
}

/// The stalls builds has told of and the runs it has read, kept from one
/// reading to the next.
#[derive(Debug, Default)]
pub struct Watch {
    seen: BTreeMap<String, Seen>,
    told: BTreeSet<(String, Kind)>,
    /// The counts that are no number that builds has said so of.
    said: BTreeSet<(String, String)>,
}

impl Watch {
    /// Records that builds told of <stall>, so that no later reading gives it
    /// again.
    pub fn told(&mut self, stall: &Stall) {
        self.told.insert((stall.run.run.clone(), stall.kind));
    }

    /// Reads <runs>, <workers> and <queued> at <now_ms> (milliseconds since
    /// 1970) and gives each stall that builds has not told of (`told`). A run
    /// that no longer runs is forgotten. The workers and the queue are None
    /// when they could not be read: no run stalls for want of a worker then.
    pub fn read(
        &mut self,
        now_ms: u64,
        runs: &[Running],
        workers: Option<&[Worker]>,
        queued: Option<&[Queued]>,
    ) -> Vec<Stall> {
        let runs_now = |run: &String| runs.iter().any(|running| running.owner.run == *run);
        self.seen.retain(|run, _| runs_now(run));
        self.told.retain(|(run, _)| runs_now(run));
        for properties in workers
            .unwrap_or_default()
            .iter()
            .map(|worker| &worker.platform_properties)
            .chain(
                queued
                    .unwrap_or_default()
                    .iter()
                    .map(|step| &step.platform_properties),
            )
        {
            for (name, value) in counts_that_are_no_number(properties) {
                if self.said.insert((name.clone(), value.clone())) {
                    crate::output::note(format!(
                        "NativeLink's property {name} has the value {value:?}, which is no count, so builds takes it as offered"
                    ));
                }
            }
        }
        let unoffered = match (workers, queued) {
            (Some(workers), Some(queued)) => unoffered(queued, workers, now_ms),
            _ => Vec::new(),
        };
        let mut stalls = Vec::new();
        for run in runs {
            let seen = self
                .seen
                .entry(run.owner.run.clone())
                .or_insert_with(|| Seen {
                    idle_since: now_ms,
                    ..Seen::default()
                });
            let mut found = Vec::new();
            match &run.events {
                Ok(Some(progress)) => {
                    seen.no_events_since = None;
                    let finished = progress.actions.map(|(done, _)| done);
                    if finished != seen.finished || progress.running > 0 {
                        seen.finished = finished;
                        seen.idle_since = now_ms;
                    }
                    let idle = now_ms.saturating_sub(seen.idle_since);
                    if let Some((done, total)) = progress.actions
                        && idle >= NO_PROGRESS_LIMIT
                    {
                        found.push((
                            Kind::NoProgress,
                            format!(
                                "none of its steps runs, and its finished count has stayed at {done} of {total} for {} minutes",
                                idle / MINUTE_MS
                            ),
                        ));
                    }
                    if progress.waiting > 0
                        && !unoffered.is_empty()
                        && let Some(workers) = workers
                    {
                        found.push((Kind::NoWorker, no_worker_words(&unoffered, workers)));
                    }
                }
                Ok(None) if is_executing(&run.owner.command) => {
                    let since = *seen.no_events_since.get_or_insert(now_ms);
                    let waited = now_ms.saturating_sub(since);
                    if waited >= SERVER_WAIT_LIMIT {
                        found.push((
                            Kind::ServerBusy,
                            format!(
                                "its client has waited {} minutes for the Bazel server to end another command: Bazel has written no event file of the run",
                                waited / MINUTE_MS
                            ),
                        ));
                    }
                }
                Ok(None) | Err(_) => {}
            }
            for (kind, why) in found {
                if !self.told.contains(&(run.owner.run.clone(), kind)) {
                    stalls.push(Stall {
                        run: run.owner.clone(),
                        kind,
                        why,
                    });
                }
            }
        }
        stalls
    }
}

#[cfg(test)]
#[path = "stall_tests.rs"]
mod tests;
