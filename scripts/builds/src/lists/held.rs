//! Held work: a worktree kept on purpose with no agent running must wait on
//! something that can end, or no list would ever restart it. `builds note
//! --state held` asks `require_hold_allowed`.

use crate::checkout::Checkout;
use crate::claim::Claim;
use crate::fail;
use crate::fail::Result;
use crate::lists::running::{SpanKind, end_span, open_span, running_in, running_in_any};
use crate::lists::store::Store;
use crate::lists::{Id, Item, Lists, Located, Stamp, Standing, Wait};
use crate::places::Places;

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

#[cfg(test)]
#[path = "held_tests.rs"]
mod tests;
