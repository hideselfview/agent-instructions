//! Held work: a worktree kept on purpose with no agent running must wait on
//! something that can end, or no list would ever restart it. `builds note
//! --state held` asks `require_hold_allowed`; `builds health` asks
//! `inspect` for claims it can release.

use std::collections::BTreeSet;

use crate::checkout::Checkout;
use crate::claim::Claim;
use crate::fail;
use crate::fail::Result;
use crate::health::Advice;
use crate::lists::running::{
    SpanKind, end_span, open_span, running_in, running_in_any, runs_in_any,
};
use crate::lists::store::{Loaded, Store, lists_of};
use crate::lists::{Id, Item, Lists, Located, Stamp, Standing, Wait};
use crate::places::Places;
use crate::review::verdicts::{Judging, Worktree as Reviewed};
use crate::side_git::SideRead;

/// Does <wait> still hold something: a condition, or an open question or
/// item? A wait on a record that closed without meeting it
/// (dropped, deferred) holds nothing either.
pub fn wait_open(lists: &Lists, wait: &Wait) -> bool {
    let id = match wait {
        Wait::Condition { .. } => return true,
        // Open, in the backlog or unreadable holds something; landed or
        // closed without meeting the wait holds nothing.
        Wait::Foreign { project, item } => {
            return lists.foreign_item_read(project, *item).holds();
        }
        Wait::Item(id) | Wait::Question(id) => *id,
    };
    matches!(
        lists.locate(id),
        Some(Located {
            standing: Standing::Open,
            ..
        })
    )
}

pub fn waits_on_open(lists: &Lists, item: &Item) -> bool {
    item.waits.iter().any(|wait| wait_open(lists, wait))
}

/// Why <worktree> may not be held, given the items of every project that run
/// there (<running>, each with its lists): no item runs there, or a running
/// item waits on nothing open. None when it may.
fn hold_fault(running: &[(&Lists, &Item)], worktree: &str) -> Option<String> {
    if running.is_empty() {
        return Some(format!(
            "{worktree} runs no item, so nothing says what it waits on"
        ));
    }
    let idle: Vec<String> = running
        .iter()
        .filter(|(lists, item)| !waits_on_open(lists, item))
        .map(|(_, item)| format!("{} \"{}\"", item.id.0, item.title))
        .collect();
    if idle.is_empty() {
        None
    } else {
        Some(format!(
            "{worktree} runs {}, which waits on nothing open",
            idle.join("; ")
        ))
    }
}

/// Refuses `builds note --state held` unless every item running in the
/// worktree waits on an open question, item or condition.
pub fn require_hold_allowed(places: &Places, checkout: &Checkout) -> Result<()> {
    let top = checkout.top.display().to_string();
    let every = crate::lists::store::every_lists(places)?;
    match hold_fault(&running_in_any(&every, &top), &top) {
        None => Ok(()),
        Some(fault) => fail!(
            "{fault}; a held worktree waits on an open record. Make the running item wait on one with `builds item wait N --on REF` (REF is question:N, item:N or condition:TEXT with --until agent|coordinator|ci; work that waits on the person waits on a your-step question), then note it held"
        ),
    }
}

/// Starts (when <held>) or ends at <stamp> the `held` span of each item of
/// every project that runs in <checkout>, and writes <noted>, the claim with
/// its new note, as the worktree's claim. The spans change in every store
/// or in none (`store::write_each`). record_hold writes the new claim to a
/// file beside the claim file before the stores commit, and moves it over
/// the claim file only after every store has committed, so a refused write
/// leaves the claim file as it was.
pub fn record_hold(
    places: &Places,
    checkout: &Checkout,
    held: bool,
    stamp: &Stamp,
    noted: &Claim,
) -> Result<()> {
    let top = checkout.top.display().to_string();
    let every = crate::lists::store::every_lists(places)?;
    let running: Vec<(&str, Vec<Id>)> = every
        .iter()
        .map(|lists| {
            let ids = running_in(lists, &top).iter().map(|item| item.id).collect();
            (lists.project.as_str(), ids)
        })
        .filter(|(_, ids): &(&str, Vec<Id>)| !ids.is_empty())
        .collect();
    let writes = running
        .into_iter()
        .map(|(project, ids)| Ok((Store::named(places, project)?, ids)))
        .collect::<Result<Vec<_>>>()?;
    let staged = noted.stage(&checkout.claim_file())?;
    let words = format!("note {top} {}", if held { "held" } else { "not held" });
    let spans = |db: &rusqlite::Connection, ids: &[Id]| -> Result<()> {
        for id in ids {
            if held {
                open_span(db, *id, SpanKind::Held, stamp.at)?;
            } else {
                end_span(db, *id, SpanKind::Held, stamp.at)?;
            }
        }
        Ok(())
    };
    if let Err(refused) =
        crate::lists::store::write_each(&writes, stamp, &words, |db, ids| spans(db, ids))
    {
        return Err(match staged.discard() {
            Ok(()) => refused,
            Err(removal) => crate::fail::Fail::Message(format!(
                "{}; removing the staged claim then failed too: {}",
                refused.text(),
                removal.text()
            )),
        });
    }
    staged.put()
}

/// A claimed worktree as `builds health` read it.
#[derive(Debug)]
pub struct Worktree {
    pub label: String,
    pub checkout: Checkout,
    /// The branch HEAD is on; None when HEAD is detached.
    pub branch: Option<String>,
    pub claim: Claim,
    /// The project the claim names (`builds claim --project`), or None when
    /// the claim names none.
    pub project: Option<String>,
    /// What git said of it, or what git said when it could not read it.
    pub git: std::result::Result<SideRead, String>,
    /// The pids of the `git commit`s that run in it, or why builds cannot
    /// tell.
    pub committing: std::result::Result<Vec<i32>, String>,
}

impl Worktree {
    /// The claimed worktree and the latest reads of its git state and
    /// processes. The release check reads copies only when no item runs.
    pub fn read(
        label: String,
        checkout: &Checkout,
        claim: &Claim,
        branch: Option<String>,
        git: &std::result::Result<SideRead, String>,
        commits: &crate::procs::GitCommits,
    ) -> Result<Worktree> {
        Ok(Worktree {
            label,
            checkout: checkout.clone(),
            branch,
            claim: claim.clone(),
            project: checkout.claimed_project()?,
            git: git.clone(),
            committing: crate::procs::commits_in(commits, &checkout.top),
        })
    }

    /// The branches that hold its commits when health may release this claim.
    /// An empty set means nothing waits to land. None means the claim stays.
    pub fn idle_claim(
        &self,
        nothing_runs: bool,
        lists: &[Lists],
    ) -> Result<Option<BTreeSet<String>>> {
        crate::kept::idle_claim(
            &self.checkout,
            &self.claim,
            lists,
            nothing_runs,
            || self.committing.clone(),
            self.git.as_ref().ok(),
        )
    }

    /// What blocks its branch from landing, read from the review records
    /// (`review::idle::landing`), or why builds cannot tell: None for a held
    /// worktree, an app checkout, one with no commits that origin/main lacks,
    /// and one whose lists `inspect` already names as unreadable. <reviews>
    /// says how the verdict is read; when it gives none, this says why.
    pub fn landing(
        &self,
        places: &Places,
        loaded: &std::result::Result<Vec<Loaded>, String>,
        reviews: Judging,
    ) -> Option<std::result::Result<crate::review::idle::Landing, String>> {
        if self.claim.is_held() {
            return None;
        }
        let git = self.git.as_ref().ok()?;
        if git.ahead.is_empty() {
            return None;
        }
        let lists = self.lists(loaded).ok()??;
        let reviewed = Reviewed {
            repo: &self.checkout.repo(),
            top: &self.checkout.top,
            branch: self.branch.as_deref(),
            git,
        };
        Some(reviews.verdict_of(places, lists, &reviewed).map(|verdict| {
            crate::review::idle::landing(
                &verdict,
                lists,
                &self.checkout.top,
                &git.ahead_oldest_first(),
            )
        }))
    }

    /// The lists of the project its work is in (`store::lists_of`).
    fn lists<'a>(
        &self,
        loaded: &'a std::result::Result<Vec<Loaded>, String>,
    ) -> std::result::Result<Option<&'a Lists>, String> {
        lists_of(
            loaded,
            &self.checkout.top,
            &self.checkout.repo(),
            self.project.as_deref(),
        )
    }
}

#[derive(Default)]
pub struct Inspection {
    pub findings: Vec<Advice>,
}

/// Claims that health can release. It also names a worktree whose lists it
/// can't choose: its claim names a project that does not hold its repo,
/// names none of the two that do, or names a project whose store fails its
/// check. `running::findings` names the stores when builds can't list them
/// and each store that fails its check, so `inspect` says nothing more when
/// builds can't list the stores.
///
/// <loaded> may be older than the claims in <worktrees>: the dashboard's
/// reading of the lists lags a write, while it reads each claim from its file
/// when health asks. A claim that looks idle in <loaded> is checked again
/// against <current>, which reads the lists then, after the claim was read,
/// so that an item started since is seen.
pub fn inspect(
    loaded: &std::result::Result<Vec<Loaded>, String>,
    worktrees: &[Worktree],
    current: &dyn Fn() -> std::result::Result<Vec<Lists>, String>,
) -> Inspection {
    let Ok(every) = loaded else {
        return Inspection::default();
    };
    // Health reads the items of every project, whatever project the claim
    // names: in a repo two projects hold, either project's items run in its
    // worktrees. `running::findings` names a store that fails its check.
    let project_count = every.len();
    let every: Vec<Lists> = every
        .iter()
        .filter_map(|project| project.lists.clone().ok())
        .collect();
    let complete = every.len() == project_count;
    let mut inspection = Inspection::default();
    let mut latest: Option<std::result::Result<Vec<Lists>, String>> = None;
    for worktree in worktrees {
        let top = worktree.checkout.top.display().to_string();
        let running = running_in_any(&every, &top);
        // Release refuses a worktree with commits, files or a running git
        // commit that nothing else holds, so health says to release only one
        // with none of them.
        if complete {
            let mut idle = worktree.idle_claim(running.is_empty(), &every);
            if matches!(idle, Ok(Some(_))) {
                match latest.get_or_insert_with(current) {
                    Ok(now) => idle = worktree.idle_claim(!runs_in_any(now, &top), now),
                    Err(fault) => {
                        idle = Err(crate::fail::Fail::Message(format!(
                            "reading the lists again failed: {fault}"
                        )))
                    }
                }
            }
            match idle {
                Ok(Some(_)) => inspection.findings.push(Advice::run(
                    format!(
                        "lists: {} claims {}, but no item runs there and the worktree has no commits that origin/main lacks, no files not committed and no git commit running; release it with",
                        worktree.claim.who, worktree.label
                    ),
                    format!("builds release {}", crate::text::shell_word(&top)),
                )),
                Ok(None) => {}
                Err(error) => inspection.findings.push(Advice::said(format!(
                    "lists: health cannot check whether it can release {}: {}",
                    worktree.label,
                    error.text()
                ))),
            }
        }
        if let Err(fault) = worktree.lists(loaded) {
            inspection.findings.push(Advice::said(format!(
                "lists: health can't choose the lists of {}: {fault}",
                worktree.label
            )));
        }
    }
    inspection
}

#[cfg(test)]
#[path = "held_tests.rs"]
mod tests;
