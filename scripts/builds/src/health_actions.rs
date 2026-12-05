//! The lines that `builds health` prints under "needs action": a finding that
//! asks the coordinator for the same step as others of its kind (start an
//! item, land a branch, fix confirmed findings) joins one line for its kind,
//! with the count and the names the step needs. `--json` carries every
//! finding whole.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::health::Finding;

/// How many names a line of a kind shows.
const SHOWN: usize = 3;

/// What a finding of a stalled record asks of the coordinator, for the
/// findings that name the same step as others of their kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "kebab-case")]
pub enum Cause {
    /// An item that nothing blocks and no agent works on.
    Unstarted {
        project: String,
        /// The item as `#N`.
        item: String,
        /// Its place in the project's queue order, 0 first.
        rank: usize,
        /// The open items that wait on it, directly or through other items.
        blocks: usize,
    },
    /// A reviewed branch with no open finding.
    ReadyToLand { worktree: String },
    /// A branch whose agent must fix confirmed findings.
    MustFix { worktree: String, confirmed: usize },
    /// A review with findings that wait for the judge or the coordinator.
    JudgeWaits { findings: usize },
    /// A finding that prints its own line and stays one finding while its
    /// identity (a host, a pid and a kind) stays, whatever its text says.
    Identified { identity: String },
}

/// A line under "needs action": its text, and what the finding is when the
/// text changes between runs while the finding stays the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub identity: Option<String>,
}

impl Line {
    fn of(text: String) -> Line {
        Line {
            text,
            identity: None,
        }
    }
}

/// The text of the lines under "needs action" for <findings>.
pub fn lines(findings: &[Finding]) -> Vec<String> {
    printed(findings)
        .into_iter()
        .map(|line| line.text)
        .collect()
}

/// The lines under "needs action" for <findings>: each finding with no cause
/// or an identity as its own line, then one line for each kind of cause.
pub fn printed(findings: &[Finding]) -> Vec<Line> {
    let mut out: Vec<Line> = findings
        .iter()
        .filter_map(|finding| match &finding.cause {
            None => Some((finding, None)),
            Some(Cause::Identified { identity }) => Some((finding, Some(identity.clone()))),
            Some(_) => None,
        })
        .map(|(finding, identity)| Line {
            text: finding.advice.line(),
            identity,
        })
        .collect();
    let causes: Vec<&Cause> = findings
        .iter()
        .filter_map(|finding| finding.cause.as_ref())
        .collect();
    out.extend(landing(&causes).map(Line::of));
    out.extend(fixing(&causes).map(Line::of));
    out.extend(judging(&causes).map(Line::of));
    out.extend(unstarted(&causes).into_iter().map(Line::of));
    out
}

fn landing(causes: &[&Cause]) -> Option<String> {
    let names: BTreeSet<&str> = causes
        .iter()
        .filter_map(|cause| match cause {
            Cause::ReadyToLand { worktree } => Some(worktree.as_str()),
            _ => None,
        })
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "reviewed and ready to land ({}): {}",
            names.len(),
            names.into_iter().collect::<Vec<_>>().join(", ")
        )
    })
}

fn fixing(causes: &[&Cause]) -> Option<String> {
    let mut branches: Vec<(&str, usize)> = causes
        .iter()
        .filter_map(|cause| match cause {
            Cause::MustFix {
                worktree,
                confirmed,
            } => Some((worktree.as_str(), *confirmed)),
            _ => None,
        })
        .collect();
    branches.sort();
    (!branches.is_empty()).then(|| {
        format!(
            "agent must fix confirmed findings ({}): {}",
            branches.len(),
            branches
                .iter()
                .map(|(worktree, count)| format!("{worktree} ({count})"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

fn judging(causes: &[&Cause]) -> Option<String> {
    let waits: Vec<usize> = causes
        .iter()
        .filter_map(|cause| match cause {
            Cause::JudgeWaits { findings } => Some(*findings),
            _ => None,
        })
        .collect();
    (!waits.is_empty()).then(|| {
        format!(
            "findings wait for the judge or coordinator: {} in {}",
            crate::text::counted(waits.iter().sum(), "finding", "findings"),
            crate::text::counted(waits.len(), "review", "reviews")
        )
    })
}

/// The items ready with no agent among <causes>, in queue order, as
/// (project, rank, item, how many items wait on it).
fn unstarted_items<'a>(causes: &[&'a Cause]) -> Vec<(&'a str, usize, &'a str, usize)> {
    let mut items: Vec<(&str, usize, &str, usize)> = causes
        .iter()
        .filter_map(|cause| match cause {
            Cause::Unstarted {
                project,
                item,
                rank,
                blocks,
            } => Some((project.as_str(), *rank, item.as_str(), *blocks)),
            _ => None,
        })
        .collect();
    items.sort();
    items
}

/// The name of <item> of <project>, with the project when <projects> holds
/// more than one.
fn named(projects: &BTreeSet<&str>, project: &str, item: &str) -> String {
    if projects.len() > 1 {
        format!("{project} {item}")
    } else {
        item.to_string()
    }
}

/// The items ready with no agent among <findings>, in queue order, each
/// named as the "ready with no agent" line names it.
pub fn ready_names(findings: &[Finding]) -> Vec<String> {
    let causes: Vec<&Cause> = findings
        .iter()
        .filter_map(|finding| finding.cause.as_ref())
        .collect();
    let items = unstarted_items(&causes);
    let projects: BTreeSet<&str> = items.iter().map(|item| item.0).collect();
    items
        .iter()
        .map(|(project, _, item, _)| named(&projects, project, item))
        .collect()
}

/// The line of items ready with no agent, then the line of those that block
/// other items.
fn unstarted(causes: &[&Cause]) -> Vec<String> {
    let items = unstarted_items(causes);
    if items.is_empty() {
        return Vec::new();
    }
    let projects: BTreeSet<&str> = items.iter().map(|item| item.0).collect();
    let name = |project: &str, item: &str| named(&projects, project, item);
    let first: Vec<String> = items
        .iter()
        .take(SHOWN)
        .map(|(project, _, item, _)| name(project, item))
        .collect();
    let mut out = vec![format!(
        "ready with no agent: {}; first in queue order: {}",
        crate::text::counted(items.len(), "item", "items"),
        first.join(", ")
    )];
    let mut blocking: Vec<_> = items.iter().filter(|item| item.3 > 0).collect();
    blocking.sort_by_key(|item| std::cmp::Reverse(item.3));
    if !blocking.is_empty() {
        out.push(format!(
            "items that block others ({}): {}",
            blocking.len(),
            blocking
                .iter()
                .take(SHOWN)
                .map(|(project, _, item, blocks)| format!(
                    "{} blocks {}",
                    name(project, item),
                    crate::text::counted(*blocks, "item", "items")
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    out
}

#[cfg(test)]
#[path = "health_actions_tests.rs"]
mod tests;
