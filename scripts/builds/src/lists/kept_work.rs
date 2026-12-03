//! Where an item keeps a worktree with no agent: `builds item stop` records
//! the worktree and branch of an item whose run ended with work left in
//! them, and the item waits in the queue, ready, until an agent takes it
//! there (take.rs). A kept worktree has no claim, since no agent works
//! there, and `builds new`, `prune` and `retire` never hand it out or remove
//! it. `findings` is what `builds health` says about kept work.

use std::collections::BTreeMap;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::db::Sql;
use crate::fail;
use crate::fail::Result;
use crate::health::Advice;
use crate::lists::derive::unmet_waits;
use crate::lists::item::{self, Item};
use crate::lists::item_wait_foreign::ForeignStanding;
use crate::lists::running::{PlaceTable, insert_places};
use crate::lists::store::Loaded;
use crate::lists::{Closed, Id, Lists, Stamp, Wait};

/// A worktree an open item keeps, in one repo (an item that spans repos has
/// one of these per repo): its work waits there on the branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeptWork {
    /// The absolute path of a side worktree of a project repo.
    pub worktree: String,
    pub branch: String,
    pub since: Stamp,
}

/// Has open item <id> keep <places>, stamped with the `since` of the first
/// place.
pub fn keep(db: &Connection, id: Id, places: &[KeptWork]) -> Result<()> {
    let Some(first) = places.first() else {
        fail!("an item keeps at least one worktree")
    };
    item::require_open_item(db, id)?;
    db.execute(
        "INSERT INTO kept_work (item_id, since_at, since_by) VALUES (?1, ?2, ?3)",
        params![id, first.since.at, first.since.by],
    )
    .sql()?;
    insert_places(
        db,
        PlaceTable::Kept,
        id,
        places
            .iter()
            .map(|place| (place.worktree.as_str(), place.branch.as_str())),
    )
}

/// Ends what item <id> keeps, if it keeps anything.
pub fn end(db: &Connection, id: Id) -> Result<()> {
    db.execute("DELETE FROM kept_work WHERE item_id = ?1", [id])
        .sql()?;
    Ok(())
}

/// What every item keeps, by item.
pub fn read(db: &Connection) -> Result<BTreeMap<Id, Vec<KeptWork>>> {
    let mut statement = db
        .prepare(
            "SELECT k.item_id, p.worktree, p.branch, k.since_at, k.since_by \
             FROM kept_work k JOIN kept_work_place p ON p.item_id = k.item_id ORDER BY k.item_id, p.repo",
        )
        .sql()?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, Id>(0)?,
                KeptWork {
                    worktree: row.get(1)?,
                    branch: row.get(2)?,
                    since: Stamp {
                        at: row.get(3)?,
                        by: row.get(4)?,
                    },
                },
            ))
        })
        .sql()?;
    let mut all: BTreeMap<Id, Vec<KeptWork>> = BTreeMap::new();
    for row in rows {
        let (id, kept) = row.sql()?;
        all.entry(id).or_default().push(kept);
    }
    Ok(all)
}

/// The open item that keeps <worktree>, if one does: a worktree holds one
/// item's kept work alone (check.rs).
pub fn kept_in<'a>(lists: &'a Lists, worktree: &str) -> Option<&'a Item> {
    lists
        .items
        .iter()
        .find(|item| item.kept.iter().any(|p| p.worktree == worktree))
}

/// The worktrees an open item of any store keeps; Err names a store that
/// does not load, whose kept work is unknown.
pub fn kept_worktrees(
    loaded: &std::result::Result<Vec<Loaded>, String>,
) -> std::result::Result<Vec<String>, String> {
    let mut kept = Vec::new();
    for project in loaded.as_ref().map_err(String::clone)? {
        let lists = project
            .lists
            .as_ref()
            .map_err(|fault| format!("project {}'s lists: {fault}", project.project))?;
        for item in &lists.items {
            kept.extend(item.kept.iter().map(|p| p.worktree.clone()));
        }
    }
    Ok(kept)
}

/// What the waits of an item that keeps a worktree stand at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptWaits {
    /// The item has no waits: it waits only for an agent.
    None,
    /// A wait is not met.
    Open,
    /// Every wait is met: each record that met one, and how it closed.
    Met(Vec<String>),
}

/// What the waits of <item>, which keeps a worktree, stand at. Fails when a
/// met wait names a record that is not closed.
pub fn kept_waits(lists: &Lists, item: &Item) -> Result<KeptWaits> {
    if item.waits.is_empty() {
        return Ok(KeptWaits::None);
    }
    if !unmet_waits(lists, item).is_empty() {
        return Ok(KeptWaits::Open);
    }
    let mut met = Vec::new();
    for wait in &item.waits {
        if let Wait::Foreign { project, item } = wait {
            met.push(foreign_met_words(lists, project, *item)?);
            continue;
        }
        let closed = met_by(lists, wait)?;
        met.push(format!(
            "{} {} {}: {}",
            closed.record.kind().name(),
            closed.record.id(),
            closed.how.words(),
            closed.record.title()
        ));
    }
    Ok(KeptWaits::Met(met))
}

/// What met the wait on item <item> of <project>, which is met.
fn foreign_met_words(lists: &Lists, project: &str, item: Id) -> Result<String> {
    match lists.foreign_item_read(project, item).title() {
        Some(title) => Ok(format!("item {project}/{item} landed: {title}")),
        None => fail!("a met wait names {item} of project {project}, which no store shows landed"),
    }
}

/// When <wait>, which is met, was met: the time the record that met it
/// closed.
pub fn met_at(lists: &Lists, wait: &Wait) -> Result<i64> {
    if let Wait::Foreign { project, item } = wait {
        return match lists.foreign_item_read(project, *item).standing() {
            Some(ForeignStanding::Met(at)) => Ok(*at),
            _ => fail!("a met wait names {item} of project {project}, which no store shows landed"),
        };
    }
    Ok(met_by(lists, wait)?.closed.at)
}

/// The record that met <wait>, which is met, so it names a closed record. A
/// condition is never met, so it never reaches here.
pub fn met_by<'a>(lists: &'a Lists, wait: &Wait) -> Result<&'a Closed> {
    let (Wait::Question(id) | Wait::Item(id) | Wait::Design(id)) = wait else {
        unreachable!("only a wait on a record of this project has a closed record here")
    };
    match lists.closed_record(*id) {
        Some(closed) => Ok(closed),
        None => fail!("a met wait names {id}, which no closed record holds"),
    }
}

/// Is <claim> older than the keep <kept>? A claim made before the item kept
/// the worktree names the agent that worked there, and no agent works there
/// now. A claim made after it, to take the item, is a new agent's. A claim
/// records its minute, so a claim in the minute of the keep is a new one.
pub fn is_stale_claim(kept: &KeptWork, claim: &crate::claim::Claim) -> bool {
    claim.since < kept.since.at - kept.since.at.rem_euclid(60)
}

/// What `builds health` says about kept work: one line for each item that
/// keeps a worktree that is not a live worktree, one for each kept
/// worktree that still has a claim older than the keep.
pub fn findings(loaded: &std::result::Result<Vec<Loaded>, String>) -> Result<Vec<Advice>> {
    let Ok(loaded) = loaded else {
        return Ok(Vec::new());
    };
    let mut findings = Vec::new();
    for project in loaded {
        let Ok(lists) = &project.lists else { continue };
        for item in &lists.items {
            for kept in &item.kept {
                if let Some(checkout) = crate::lists::running::live_worktree(&kept.worktree)? {
                    if let Some(claim) = crate::claim::Claim::read(&checkout.claim_file())?
                        .filter(|claim| is_stale_claim(kept, claim))
                    {
                        findings.push(Advice::run(
                            format!(
                                "lists: item {} \"{}\" keeps {}, which still has a claim ({}); remove the claim with",
                                item.id.0,
                                item.title,
                                kept.worktree,
                                claim.text()
                            ),
                            format!(
                                "builds item stop {} --why WHY --project {}",
                                item.id.0, project.project
                            ),
                        ));
                    }
                    continue;
                }
                findings.push(Advice::run(
                    format!(
                        "lists: item {} \"{}\" keeps {}, which is not a live worktree; see what it holds with",
                        item.id.0, item.title, kept.worktree
                    ),
                    format!("builds item show {} --project {}", item.id.0, project.project),
                ));
            }
        }
    }
    Ok(findings)
}

/// The worktrees and branches <places> name, as a message lists them.
pub fn places_words<'a>(places: impl IntoIterator<Item = (&'a String, &'a String)>) -> String {
    places
        .into_iter()
        .map(|(worktree, branch)| format!("{worktree} on {branch}"))
        .collect::<Vec<_>>()
        .join(" and ")
}

#[cfg(test)]
#[path = "kept_work_tests.rs"]
mod tests;
