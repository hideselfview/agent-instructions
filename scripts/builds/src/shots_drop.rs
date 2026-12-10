//! `builds shots take <repo> <branch> --drop <prefix> --why TEXT`: an agent's
//! record that the landing of <branch> needs no passing take of a prefix that
//! the branch's takes ran. `builds land` requires one for every such prefix
//! (shots_landing.rs), except those recorded here, and prints each one it
//! honors with its reason. This module is the only code that writes or reads
//! the table of the drops (shots_drop.sql).

use rusqlite::{Connection, params};

use crate::args::Args;
use crate::db::Sql;
use crate::fail;
use crate::fail::Result;
use crate::lists::Stamp;
use crate::lists::store::Store;
use crate::output::note;
use crate::places::Places;
use crate::shots_landing::branch_since;
use crate::tool::Tool;

/// Records the drop of <prefix>, which the takes of <branch> of <repo> ran
/// since the branch left origin/main, and says so. Runs in the branch's
/// worktree.
pub fn drop(tool: &Tool, args: &Args, (repo, branch): (&str, &str), prefix: &str) -> Result<()> {
    let why = args.why()?;
    let store = Store::of_repo(&tool.places, repo, args, &tool.dir)?;
    let stamp = Stamp::resolve(tool.now, args, &tool.dir)?;
    let Some(checkout) = crate::checkout::Checkout::at(&tool.dir)? else {
        fail!("{} is in no git checkout", tool.dir.display());
    };
    let since = branch_since(&checkout.top, "origin/main", branch)?;
    let commits = crate::git::commits_in_range(&checkout.top, "origin/main", branch)?;
    let mut ran: Vec<String> =
        crate::shots_records::takes(&tool.places, repo, branch, &commits, since)?
            .into_iter()
            .map(|take| take.prefix)
            .collect();
    ran.sort();
    ran.dedup();
    if !ran.iter().any(|ran| ran == prefix) {
        let said = if ran.is_empty() {
            format!("no take of {branch} ran any shots")
        } else {
            format!("its takes ran: {}", ran.join(", "))
        };
        fail!(
            "no take of {branch} ran the shots prefix {prefix} since the branch left origin/main; {said}"
        );
    }
    let Some((app, _)) = prefix.split_once('.') else {
        fail!("{prefix:?} is no shots prefix: it starts with an app's name and a dot");
    };
    store.write(&stamp, &format!("drop shots {prefix} of {branch}"), |db| {
        record_drop(db, (repo, branch), (app, prefix), why, &stamp)
    })?;
    note(format!(
        "builds land will not require the shots prefix {prefix} for {branch}, and prints why: {why}"
    ));
    Ok(())
}

/// A prefix an agent dropped from a branch's landing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drop {
    pub prefix: String,
    pub by: String,
    pub why: String,
}

/// The prefixes dropped from the landing of <branch> of <repo> at or after
/// <since>, oldest first in each store.
pub fn drops(places: &Places, repo: &str, branch: &str, since: i64) -> Result<Vec<Drop>> {
    let mut found = Vec::new();
    for path in crate::lists::store::databases_holding(places, repo)? {
        let db = crate::db::open(&path, crate::db::Make::Never)?;
        let mut statement = db
            .prepare(
                "SELECT prefix, by, why FROM app_shots_drop
                 WHERE repo = ?1 AND branch = ?2 AND at >= ?3 ORDER BY id",
            )
            .sql()?;
        let rows = statement
            .query_map(params![repo, branch, since], |row| {
                Ok(Drop {
                    prefix: row.get(0)?,
                    by: row.get(1)?,
                    why: row.get(2)?,
                })
            })
            .sql()?;
        for row in rows {
            found.push(row.sql()?);
        }
    }
    Ok(found)
}

/// Records that the writer of <stamp> dropped <prefix>, a prefix of the app
/// <app>, from the landing of <branch> of <repo>, for <why>.
pub fn record_drop(
    db: &Connection,
    (repo, branch): (&str, &str),
    (app, prefix): (&str, &str),
    why: &str,
    stamp: &Stamp,
) -> Result<()> {
    db.execute(
        "INSERT INTO app_shots_drop (repo, branch, lane, prefix, at, by, why) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![repo, branch, app, prefix, stamp.at, stamp.by, why],
    )
    .sql()?;
    Ok(())
}

#[cfg(test)]
#[path = "shots_drop_tests.rs"]
mod tests;
