//! The dashboard's actions table: the slots and counted resources that the
//! actions on each NativeLink worker hold, and the actions that wait in the
//! scheduler's queue with what each asks for, from the scheduler's admin
//! endpoints (nativelink_workers.rs, nativelink_queue.rs); and the Bazel
//! invocations that builds runs now, from their files (bazel.rs `running`).
//!
//! NativeLink 1.9.4's admin answers name no invocation, target or mnemonic of
//! an action: the workers' answer counts each worker's running actions and
//! what they hold, and the queue's gives each queued action its priority, the
//! properties it asks for and when it was queued. So the table names no
//! project or agent of an action; the rows of the invocations name whose
//! Bazel runs go on.

use std::net::Ipv4Addr;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::bazel::Owner;
use crate::nativelink_queue::Queued;
use crate::nativelink_workers::{COUNTED, Worker};
use crate::places::Places;
use crate::reservations::Priority;

/// What the daemon last read: each part, or why it could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub workers: Result<Vec<Worker>, String>,
    pub queued: Result<Vec<Queued>, String>,
    /// The owners of the invocations, and why each file that names none
    /// could not be read.
    pub invocations: Result<(Vec<Owner>, Vec<String>), String>,
}

/// Asks the scheduler, through this Mac's relay, for its workers and its
/// queue, and reads the invocations' files.
pub fn read(places: &Places) -> Reading {
    let port = crate::nativelink_service::WORKER_PORT;
    Reading {
        workers: crate::nativelink_workers::read(Ipv4Addr::LOCALHOST, port)
            .map_err(crate::fail::Fail::text),
        queued: crate::nativelink_queue::read(Ipv4Addr::LOCALHOST, port)
            .map_err(crate::fail::Fail::text),
        invocations: crate::bazel::running(places).map_err(crate::fail::Fail::text),
    }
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
    /// The word of the priority its invocation passed (`Priority::word`),
    /// or the number when it is none of builds'.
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
        Ok((owners, unread)) => {
            page.invocations = owners.iter().map(invocation_row).collect();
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
            let count = properties.get(counted.name)?.parse::<u64>().ok()?;
            (count > 0).then(|| counted.words(count))
        })
        .collect();
    if let Some(pool) = properties.get("pool") {
        asks.push(format!("pool {pool}"));
    }
    if properties
        .get("signing")
        .is_some_and(|signing| signing == "1")
    {
        asks.push("signing".to_string());
    }
    WaitingRow {
        asks: asks.join(", "),
        properties: properties
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(", "),
        priority: Priority::ALL
            .into_iter()
            .find(|priority| i64::from(crate::bazel::priority_number(*priority)) == action.priority)
            .map_or_else(
                || action.priority.to_string(),
                |priority| priority.word().to_string(),
            ),
        count: 1,
        waited_ms: now_ms.saturating_sub(action.queued_since_ms),
    }
}

fn invocation_row(owner: &Owner) -> InvocationRow {
    InvocationRow {
        project: owner.project.clone(),
        agent: crate::checkout::file_name(Path::new(&owner.checkout)),
        checkout: owner.checkout.clone(),
        command: owner.command.clone(),
    }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
