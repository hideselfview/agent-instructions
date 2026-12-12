//! The dashboard's actions table: the slots and counted resources that the
//! actions on each NativeLink worker hold, and the actions that wait in the
//! scheduler's queue with what each asks for, from the scheduler's admin
//! endpoints (nativelink_workers.rs, nativelink_queue.rs); and the Bazel
//! invocations that builds runs now, from their folders (bazel.rs
//! `running`), each with how far it has come by Bazel's event file
//! (bazel_events.rs).
//!
//! NativeLink 1.9.4's admin answers name no invocation, target or mnemonic of
//! an action: the workers' answer counts each worker's running actions and
//! what they hold, and the queue's gives each queued action its priority, the
//! properties it asks for and when it was queued. So the table names no
//! project or agent of an action; the rows of the invocations name whose
//! Bazel runs go on, and Bazel's own events say what each has done.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::bazel::Running;
use crate::bazel_events::Progress;
use crate::nativelink_queue::Queued;
use crate::nativelink_workers::{COUNTED, Worker};
use crate::places::Places;

/// What the daemon last read: each part, or why it could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub workers: Result<Vec<Worker>, String>,
    pub queued: Result<Vec<Queued>, String>,
    /// The running invocations, and why each folder that names no owner
    /// could not be read.
    pub invocations: Result<(Vec<Running>, Vec<String>), String>,
    /// For each run (`Owner::run`) whose steps wait for the scheduler now,
    /// when the daemon first read it waiting in this stretch of waiting, in
    /// milliseconds since 1970, kept from one reading to the next.
    pub waiting_since: BTreeMap<String, u64>,
}

/// Asks the scheduler, through this Mac's relay, for its workers and its
/// queue, and reads the invocations' files, at <now_ms> (milliseconds since
/// 1970). <before> is the reading before, whose time of first waiting each
/// run that still waits keeps.
pub fn read(places: &Places, before: Option<&Reading>, now_ms: u64) -> Reading {
    let port = crate::nativelink_service::WORKER_PORT;
    let invocations = crate::bazel::running(places).map_err(crate::fail::Fail::text);
    let waiting_since = waiting_since(&invocations, before, now_ms);
    Reading {
        waiting_since,
        workers: crate::nativelink_workers::read(Ipv4Addr::LOCALHOST, port)
            .map_err(crate::fail::Fail::text),
        queued: crate::nativelink_queue::read(Ipv4Addr::LOCALHOST, port)
            .map_err(crate::fail::Fail::text),
        invocations,
    }
}

/// The runs of <invocations> with steps that wait now, each with when the
/// daemon first read it waiting in this stretch of waiting: the time <before>
/// has while the run waited then too, else <now_ms>. A run that waits no
/// step has none. What cannot be read leaves what <before> has: a run whose
/// event file cannot be read keeps its time, and when the invocations cannot
/// be read every run keeps its.
fn waiting_since(
    invocations: &Result<(Vec<Running>, Vec<String>), String>,
    before: Option<&Reading>,
    now_ms: u64,
) -> BTreeMap<String, u64> {
    let kept = |run: &str| before.and_then(|before| before.waiting_since.get(run).copied());
    let Ok((runs, _)) = invocations else {
        return before
            .map(|before| before.waiting_since.clone())
            .unwrap_or_default();
    };
    runs.iter()
        .filter_map(|run| {
            let since = match waiting_steps(run) {
                Some(0) => return None,
                Some(_) => kept(&run.owner.run).unwrap_or(now_ms),
                None => kept(&run.owner.run)?,
            };
            Some((run.owner.run.clone(), since))
        })
        .collect()
}

/// How many steps of <run> wait for the scheduler by Bazel's last progress
/// line; None while its event file is unread or unreadable.
fn waiting_steps(run: &Running) -> Option<u64> {
    run.events
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .map(|progress| progress.waiting)
}

/// A worker's group: its slots and how many its actions take, and the
/// counted resources they hold.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkerRow {
    /// The name its config gives it, such as `m1-display`.
    pub name: String,
    pub slots: u64,
    pub running: u64,
    /// Whether it takes no new action until it exits.
    pub draining: bool,
    /// Each counted resource it offers, held of offered: `7 of 10 cores`.
    pub held: Vec<String>,
}

/// The actions that wait in the scheduler's queue with one request: the same
/// properties at the same priority.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct WaitingRow {
    /// The counted resources and the pool it asks for: `1 core, pool main`.
    pub asks: String,
    /// Every property it asks for, `name=value`, in name order.
    pub properties: String,
    /// What the priority its invocation passed means (`priority_label`), or
    /// its number when it is none of builds'.
    pub priority: String,
    /// How many actions wait with the request.
    pub count: usize,
    /// How long the oldest of them has waited.
    pub waited_ms: u64,
}

/// A Bazel invocation that builds runs now.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct InvocationRow {
    /// The project its checkout's work is in, when builds could tell.
    pub project: Option<String>,
    /// The worktree it runs in: its checkout's folder name.
    pub agent: String,
    pub checkout: String,
    /// Bazel's verb and the words after it.
    pub command: String,
    /// What Bazel's event file says so far; None before Bazel writes it.
    pub progress: Option<Progress>,
    /// How long it has had steps waiting without a break, since the daemon
    /// first read it waiting; None while none waits.
    pub waiting_ms: Option<u64>,
}

/// What the page's actions table draws.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionsPage {
    /// In name order, so this Mac's workers (`local`) come first.
    pub workers: Vec<WorkerRow>,
    /// One row for each request, in the scheduler's order of each request's
    /// first action: highest priority first, then oldest.
    pub waiting: Vec<WaitingRow>,
    /// By project, then worktree, then command.
    pub invocations: Vec<InvocationRow>,
    /// What could not be read, each with why.
    pub errors: Vec<String>,
}

/// A host's NativeLink slots: how many run actions, of how many.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slots {
    pub running: u64,
    pub total: u64,
}

/// Each host's slots, those of every worker that names it as its `host`.
pub fn host_slots(workers: &[Worker]) -> BTreeMap<String, Slots> {
    let mut hosts: BTreeMap<String, Slots> = BTreeMap::new();
    for worker in workers {
        if let Some(host) = worker.platform_properties.text("host") {
            let slots = hosts.entry(host.to_string()).or_default();
            slots.running += worker.running_actions;
            slots.total += worker.max_inflight_tasks;
        }
    }
    hosts
}

/// The page's actions table from <reading>, at <now_ms> (milliseconds since
/// 1970).
pub fn page(reading: &Reading, now_ms: u64) -> ActionsPage {
    let mut page = ActionsPage::default();
    match &reading.workers {
        Ok(workers) => {
            page.workers = workers.iter().map(worker_row).collect();
            page.workers.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Err(error) => page.errors.push(format!("NativeLink's workers: {error}")),
    }
    match &reading.queued {
        Ok(queued) => {
            for action in queued {
                let row = waiting_row(action, now_ms);
                match page.waiting.iter_mut().find(|kept| {
                    (&kept.properties, &kept.priority) == (&row.properties, &row.priority)
                }) {
                    Some(kept) => {
                        kept.count += 1;
                        kept.waited_ms = kept.waited_ms.max(row.waited_ms);
                    }
                    None => page.waiting.push(row),
                }
            }
        }
        Err(error) => page.errors.push(format!("NativeLink's queue: {error}")),
    }
    match &reading.invocations {
        Ok((runs, unread)) => {
            for run in runs {
                if let Err(error) = &run.events {
                    page.errors.push(format!(
                        "Bazel's events of the run in {}: {error}",
                        run.owner.checkout
                    ));
                }
            }
            page.invocations = runs
                .iter()
                .map(|run| invocation_row(run, reading, now_ms))
                .collect();
            page.invocations.sort_by(|a, b| {
                (&a.project, &a.agent, &a.command).cmp(&(&b.project, &b.agent, &b.command))
            });
            page.errors.extend(unread.iter().cloned());
        }
        Err(error) => page
            .errors
            .push(format!("builds' Bazel invocations: {error}")),
    }
    page
}

fn worker_row(worker: &Worker) -> WorkerRow {
    WorkerRow {
        name: worker.name().unwrap_or(&worker.id).to_string(),
        slots: worker.max_inflight_tasks,
        running: worker.running_actions,
        draining: worker.is_draining,
        held: COUNTED
            .iter()
            .filter_map(|counted| {
                let (held, offered) = worker.held(counted.name)?;
                Some(format!("{held} of {}", counted.words(offered)))
            })
            .collect(),
    }
}

fn waiting_row(action: &Queued, now_ms: u64) -> WaitingRow {
    let properties = &action.platform_properties;
    let mut asks: Vec<String> = COUNTED
        .iter()
        .filter_map(|counted| {
            let count = properties.count(counted.name)?;
            (count > 0).then(|| counted.words(count))
        })
        .collect();
    if let Some(pool) = properties.text("pool") {
        asks.push(format!("pool {pool}"));
    }
    if properties.text("signing") == Some("1") {
        asks.push("signing".to_string());
    }
    WaitingRow {
        asks: asks.join(", "),
        properties: properties.words(),
        priority: priority_label(action.priority),
        count: 1,
        waited_ms: now_ms.saturating_sub(action.queued_since_ms),
    }
}

/// What the priority number <number> of a waiting action means: whose build
/// passed it (bazel.rs `priority_word`), or the number when it is none of
/// builds'.
fn priority_label(number: i64) -> String {
    match crate::bazel::priority_word(number) {
        Some("person") => "person".to_string(),
        Some("check") => "hook or landing".to_string(),
        Some("first") => "placed first".to_string(),
        Some(word) => word.to_string(),
        None => number.to_string(),
    }
}

fn invocation_row(run: &Running, reading: &Reading, now_ms: u64) -> InvocationRow {
    let owner = &run.owner;
    InvocationRow {
        project: owner.project.clone(),
        agent: crate::checkout::file_name(Path::new(&owner.checkout)),
        checkout: owner.checkout.clone(),
        command: owner.command.clone(),
        progress: run.events.clone().ok().flatten(),
        waiting_ms: reading
            .waiting_since
            .get(&owner.run)
            .map(|since| now_ms.saturating_sub(*since)),
    }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
