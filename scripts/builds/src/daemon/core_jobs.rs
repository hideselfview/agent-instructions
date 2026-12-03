//! The jobs of the core ledger (reservations.rs) as the page shows them:
//! each with the agent, worktree and branch it is for, and whether it runs
//! or waits for cores. The ledger is the one that `builds host list` reads.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::lists::store::{Loaded, Store};
use crate::places::Places;
use crate::reservations::Ledger;

/// Who a job is for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Builder {
    /// The first eight characters of the session of the agent that holds the
    /// item running in the worktree; None when no agent holds one.
    pub agent: Option<String>,
    /// The worktree's folder name.
    pub worktree: String,
    /// The branch of the item running there, else None.
    pub branch: Option<String>,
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
pub fn jobs(
    ledger: &Ledger,
    builder_of: &dyn Fn(&str) -> Option<Builder>,
    now: u128,
) -> Vec<CoreJob> {
    let of = |worktree: &Option<String>| worktree.as_deref().and_then(builder_of);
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

/// The agent, worktree and branch of the item that runs in <worktree>, from
/// the lists <loaded> and the agent records of the project's store.
pub fn builder_of(places: &Places, loaded: &[Loaded], worktree: &str) -> Option<Builder> {
    let name = Path::new(worktree)
        .file_name()?
        .to_string_lossy()
        .to_string();
    for project in loaded {
        let Ok(lists) = &project.lists else { continue };
        let Some(item) = lists
            .items
            .iter()
            .find(|item| item.running.iter().any(|run| run.worktree == worktree))
        else {
            continue;
        };
        let branch = item
            .running
            .iter()
            .find(|run| run.worktree == worktree)
            .map(|run| run.branch.clone());
        let agent = Store::named(places, &project.project)
            .and_then(|store| store.open_existing())
            .and_then(|conn| crate::agent_record::read_all(&conn))
            .ok()
            .and_then(|agents| {
                agents
                    .into_iter()
                    .find(|agent| agent.items.contains(&item.id.0))
            })
            .map(|agent| agent.session.chars().take(8).collect());
        return Some(Builder {
            agent,
            worktree: name,
            branch,
        });
    }
    None
}

#[cfg(test)]
#[path = "core_jobs_tests.rs"]
mod tests;
