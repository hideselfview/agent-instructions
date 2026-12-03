//! The lists JSON the page reads and `lists show --json` prints: the whole
//! state with the derived fields joined in, less the claim fields the daemon
//! adds (agent, note, note state, commits waiting to land).

use std::collections::BTreeMap;

use serde::Serialize;

use crate::fail::Result;
use crate::lists::Ender;
use crate::lists::citation::{CitedDecision, question_cites};
use crate::lists::derive::{self, Times};
use crate::lists::trail::{Trail, trail};
use crate::lists::{
    Audience, Effect, Id, Item, LandedPart, Lists, Note, Placement, PlanRef, Priority,
    QuestionKind, Stamp, Wait, side_worktree_parts,
};

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct View {
    pub project: String,
    pub version: u64,
    /// What is wrong with the store, when it fails its check; then nothing
    /// else is filled.
    pub error: Option<String>,
    pub stack: Vec<StackView>,
    pub areas: Vec<String>,
    pub items: Vec<ItemView>,
    pub decisions: Vec<DecisionView>,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct Named {
    pub id: Id,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct StackView {
    pub id: Id,
    pub title: String,
    pub kind: QuestionKind,
    pub effect: Effect,
    pub details: String,
    /// The decisions its title and details cite (`decision #N`), with their
    /// titles.
    pub cites: Vec<CitedDecision>,
    /// The open items that wait on it directly.
    pub blocks: Vec<BlockedView>,
    pub blocked_count: usize,
    pub blocks_nothing: Option<String>,
    pub placed: Option<Placement>,
    pub plan: Option<PlanRef>,
    pub opened: Stamp,
    /// Where it came from (trail.rs).
    pub trail: Trail,
}

/// An open item that waits on a question directly.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct BlockedView {
    pub id: Id,
    pub title: String,
    pub priority: Option<Priority>,
    /// How many open items wait on it directly or through a chain of open
    /// items.
    pub behind: usize,
    pub opened: Stamp,
}

/// What an item waits on, one variant for each kind of wait; the JSON names
/// the kind in `kind`.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WaitView {
    Item(RecordWaitView),
    Question(RecordWaitView),
    /// An item of another project.
    Foreign(ForeignWaitView),
    /// A condition, which is never met until its ender removes it.
    Condition {
        text: String,
        until: Ender,
    },
}

/// A wait on an item of another project.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct ForeignWaitView {
    pub project: String,
    pub id: Id,
    /// None when that project's store could not be read.
    pub title: Option<String>,
    pub met: bool,
    /// Where the item stands, in words.
    pub standing: String,
}

/// A wait on a record.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct RecordWaitView {
    pub id: Id,
    pub title: Option<String>,
    pub met: bool,
    /// How the question it names left the stack, with the reason or the
    /// decision that closed it; None for any other wait.
    pub closing: Option<String>,
    /// Does it wait on the person (`derive::wait_on_person`)?
    pub on_person: bool,
}

impl WaitView {
    /// Does it wait on the person? A condition never does.
    pub fn on_person(&self) -> bool {
        match self {
            WaitView::Item(record) | WaitView::Question(record) => record.on_person,
            WaitView::Foreign(_) | WaitView::Condition { .. } => false,
        }
    }
}

/// What the daemon joins to a running item from the worktree's claim and
/// git; `lists show --json` has none of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ClaimFacts {
    /// The claim's who; None when the worktree has no claim.
    pub agent: Option<String>,
    pub note: Option<String>,
    pub note_state: Option<String>,
    /// Commits on the worktree's HEAD that origin/main has no copy of.
    pub waiting_to_land: usize,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct RunningView {
    pub worktree: String,
    pub repo: String,
    pub checkout: String,
    pub branch: String,
    pub brief: String,
    pub since: Stamp,
    /// What the runs on its branch add up to, the runs of other items on
    /// the branch included.
    pub times: Times,
    #[serde(flatten)]
    pub claim: Option<ClaimFacts>,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct ItemView {
    pub id: Id,
    pub title: String,
    pub area: String,
    pub details: String,
    #[serde(rename = "for")]
    pub r#for: Audience,
    pub state: derive::ItemState,
    pub priority: Option<Priority>,
    /// Why the item waits in the backlog, who moved it there and when; None
    /// when it is not in the backlog.
    pub backlog: Option<crate::lists::item::Backlog>,
    /// How many open items wait on it directly or through a chain of open
    /// items.
    pub behind: usize,
    pub brief: Option<String>,
    pub waits: Vec<WaitView>,
    /// One per repo the item runs in; empty when it is not running.
    pub running: Vec<RunningView>,
    /// One per repo the item is kept in: its work waits there with no
    /// agent. Empty when it is not kept.
    pub kept: Vec<crate::lists::kept_work::KeptWork>,
    pub landed: Vec<LandedPart>,
    /// What its runs add up to; None when it never ran.
    pub times: Option<Times>,
    pub notes: Vec<Note>,
    pub opened: Stamp,
    /// Where it came from (trail.rs).
    pub trail: Trail,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct WorkView {
    pub id: Id,
    pub title: String,
    pub open: bool,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct DecisionView {
    pub id: Id,
    pub date: String,
    pub title: String,
    pub by: String,
    pub body: String,
    pub question: Option<Id>,
    pub work: Vec<WorkView>,
    pub replaces: Option<Id>,
    pub replaced_by: Option<Id>,
    pub plan: Option<PlanRef>,
}

impl View {
    /// What the page shows for a store that fails its check.
    pub fn failed(project: &str, version: u64, error: String) -> View {
        View {
            project: project.to_string(),
            version,
            error: Some(error),
            stack: Vec::new(),
            areas: Vec::new(),
            items: Vec::new(),
            decisions: Vec::new(),
        }
    }

    /// The view of <lists>. Fails when `trail::trail` fails on a
    /// record's trail.
    pub fn build(lists: &Lists) -> Result<View> {
        Ok(View {
            project: lists.project.clone(),
            version: lists.version,
            error: None,
            stack: derive::stack_order(lists)
                .into_iter()
                .map(|entry| {
                    Ok(StackView {
                        id: entry.question.id,
                        title: entry.question.title.clone(),
                        kind: entry.question.kind,
                        effect: entry.question.effect,
                        details: entry.question.details.clone(),
                        cites: question_cites(lists, entry.question),
                        blocks: entry
                            .blocks
                            .iter()
                            .map(|blocked| BlockedView {
                                id: blocked.item.id,
                                title: blocked.item.title.clone(),
                                priority: blocked.item.priority.clone(),
                                behind: blocked.behind,
                                opened: blocked.item.opened.clone(),
                            })
                            .collect(),
                        blocked_count: entry.blocked_count,
                        blocks_nothing: entry.question.blocks_nothing.clone(),
                        placed: entry.question.placed.clone(),
                        plan: entry.question.plan.clone(),
                        opened: entry.question.opened.clone(),
                        trail: trail(lists, entry.question.id)?,
                    })
                })
                .collect::<Result<_>>()?,
            areas: lists.areas.clone(),
            items: {
                let branches = derive::branch_times(lists)?;
                lists
                    .items
                    .iter()
                    .map(|item| item_view(lists, item, &branches))
                    .collect::<Result<_>>()?
            },
            decisions: decisions(lists),
        })
    }
}

fn wait_view(lists: &Lists, wait: &Wait) -> Result<WaitView> {
    let record = |id: Id| -> Result<RecordWaitView> {
        Ok(RecordWaitView {
            id,
            title: lists.locate(id).map(|found| found.title.to_string()),
            met: derive::wait_met(lists, wait),
            closing: crate::lists::show::question_closing_words(lists, wait)?,
            on_person: derive::wait_on_person(lists, wait),
        })
    };
    Ok(match wait {
        Wait::Item(id) => WaitView::Item(record(*id)?),
        Wait::Question(id) => WaitView::Question(record(*id)?),
        Wait::Foreign { project, item } => {
            let found = lists.foreign_item_read(project, *item);
            WaitView::Foreign(ForeignWaitView {
                project: project.clone(),
                id: *item,
                title: found.title().map(str::to_string),
                met: derive::wait_met(lists, wait),
                standing: found.words(),
            })
        }
        Wait::Condition { text, until } => WaitView::Condition {
            text: text.clone(),
            until: *until,
        },
    })
}

/// The view of open <item>, with <branches> the times of every branch
/// (`derive::branch_times`).
fn item_view(
    lists: &Lists,
    item: &Item,
    branches: &BTreeMap<(String, String), Times>,
) -> Result<ItemView> {
    Ok(ItemView {
        id: item.id,
        title: item.title.clone(),
        area: item.area.clone(),
        details: item.details.clone(),
        r#for: item.r#for,
        state: derive::item_state(lists, item),
        priority: item.priority.clone(),
        backlog: item.backlog.clone(),
        behind: derive::behind(lists, item.id),
        brief: item.brief.clone(),
        waits: item
            .waits
            .iter()
            .map(|wait| wait_view(lists, wait))
            .collect::<Result<_>>()?,
        running: item
            .running
            .iter()
            .map(|running| {
                let (repo, checkout) = side_worktree_parts(&running.worktree)
                    .expect("a stored running worktree passed the check on load");
                let times = branches[&(repo.clone(), running.branch.clone())].clone();
                RunningView {
                    worktree: running.worktree.clone(),
                    repo,
                    checkout,
                    branch: running.branch.clone(),
                    brief: running.brief.clone(),
                    since: running.since.clone(),
                    times,
                    claim: None,
                }
            })
            .collect(),
        kept: item.kept.clone(),
        landed: item.landed.clone(),
        times: derive::item_times(lists, item, None)?,
        notes: item.notes.clone(),
        opened: item.opened.clone(),
        trail: trail(lists, item.id)?,
    })
}

fn decisions(lists: &Lists) -> Vec<DecisionView> {
    derive::decisions_newest_first(lists)
        .into_iter()
        .map(|decision| DecisionView {
            id: decision.id,
            date: decision.date.clone(),
            title: decision.title.clone(),
            by: decision.by.clone(),
            body: decision.body.clone(),
            question: decision.question,
            work: decision
                .work
                .iter()
                .map(|id| WorkView {
                    id: *id,
                    title: lists
                        .locate(*id)
                        .map(|found| found.title.to_string())
                        .unwrap_or_default(),
                    open: lists.item(*id).is_some(),
                })
                .collect(),
            replaces: decision.replaces,
            replaced_by: derive::replaced_by(lists, decision.id),
            plan: decision.plan.clone(),
        })
        .collect()
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
