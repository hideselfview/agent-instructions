//! The jobs of the core ledger (reservations.rs) as the page shows them:
//! each with the agent, worktree and branch it is for, and whether it runs
//! or waits for cores. The ledger is the one that `builds host list` reads.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::Result;
use crate::lists::store::Store;
use crate::places::Places;
use crate::reservations::Ledger;

type Snapshot = std::result::Result<Vec<crate::lists::store::Loaded>, String>;

/// The item that runs in a worktree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunningItem {
    /// The branch the item runs on.
    pub branch: String,
    /// The first eight characters of the session of the agent that holds the
    /// item; None when no agent holds it.
    pub agent: Option<String>,
}

/// Who a job is for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Builder {
    /// The worktree's folder name.
    pub worktree: String,
    /// The item that runs there; None when no item does.
    pub item: Option<RunningItem>,
}

/// The items that run in each worktree, by the worktree's path.
pub type Running = HashMap<String, RunningItem>;

/// Who builds in <worktree>.
pub fn builder(running: &Running, worktree: &str) -> Builder {
    Builder {
        worktree: Path::new(worktree)
            .file_name()
            .map_or(worktree.to_string(), |name| {
                name.to_string_lossy().to_string()
            }),
        item: running.get(worktree).cloned(),
    }
}

/// Where a job stands in the ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Step {
    Running {
        host: String,
        cores: u32,
    },
    Waiting {
        hosts: Vec<String>,
        cores: u32,
        minutes: i64,
    },
}

/// A job of the ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CoreJob {
    /// What the job is: "bae's mac-1, step test".
    pub what: String,
    /// The folder of the worktree it is for, when it is for one.
    pub worktree: Option<String>,
    pub builder: Option<Builder>,
    pub step: Step,
}

/// The ledger's jobs, waiting ones first in line order, then running ones,
/// each with its builder, at <now> nanoseconds since 1970.
pub fn jobs(ledger: &Ledger, running: &Running, now: u128) -> Vec<CoreJob> {
    let of = |worktree: &Option<String>| {
        worktree
            .as_deref()
            .map(|worktree| builder(running, worktree))
    };
    let waiting = ledger.waiting.iter().map(|waiter| CoreJob {
        what: waiter.what.clone(),
        worktree: waiter.worktree.clone(),
        builder: of(&waiter.worktree),
        step: Step::Waiting {
            hosts: waiter.hosts.clone(),
            cores: waiter.cores,
            minutes: (now.saturating_sub(waiter.joined) / 60_000_000_000) as i64,
        },
    });
    let running = ledger.reserved.iter().map(|held| CoreJob {
        what: held.what.clone(),
        worktree: held.worktree.clone(),
        builder: of(&held.worktree),
        step: Step::Running {
            host: held.host.clone(),
            cores: held.cores,
        },
    });
    waiting.chain(running).collect()
}

/// The jobs of <all> that wait for cores, in line order.
pub fn waiting(all: &[CoreJob]) -> Vec<CoreJob> {
    all.iter()
        .filter(|job| matches!(job.step, Step::Waiting { .. }))
        .cloned()
        .collect()
}

/// The item that runs in each worktree of the lists <loaded>, with the agent
/// that holds it, from the agent records of its project's store. Fails when
/// a project's lists or agent records cannot be read.
pub fn running_items(places: &Places, loaded: &Snapshot) -> Result<Running> {
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(error) => fail!("the lists could not be read: {error}"),
    };
    let mut running = Running::new();
    for project in loaded {
        let lists = match &project.lists {
            Ok(lists) => lists,
            Err(error) => fail!(
                "the lists of {} could not be read: {error}",
                project.project
            ),
        };
        if lists.items.iter().all(|item| item.running.is_empty()) {
            continue;
        }
        let agents = crate::agent_record::read_all(
            &*Store::named(places, &project.project)?.open_existing()?,
        )?;
        for item in &lists.items {
            for run in &item.running {
                running.insert(
                    run.worktree.clone(),
                    RunningItem {
                        branch: run.branch.clone(),
                        agent: agents
                            .iter()
                            .find(|agent| agent.items.contains(&item.id.0))
                            .map(|agent| agent.session.chars().take(8).collect()),
                    },
                );
            }
        }
    }
    Ok(running)
}

#[cfg(test)]
#[path = "core_jobs_tests.rs"]
mod tests;
