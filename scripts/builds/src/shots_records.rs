//! What the projects' stores record about a branch's takes: each prefix
//! `builds shots take` ran (shots_records.sql). This module is the only code
//! that writes or reads that table. Each record goes to the store of the
//! project its command named, so a read takes every store that holds the
//! repo.

use rusqlite::{Connection, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::lists::Stamp;
use crate::places::Places;

/// A prefix a take ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Take {
    pub branch: String,
    pub commit: String,
    pub prefix: String,
    pub passed: bool,
}

/// A take of a branch's prefix, and when it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub branch: String,
    pub commit: String,
    pub prefix: String,
    /// Seconds since 1970.
    pub at: i64,
}

/// The takes of <repo> in <db> at or after <since>.
pub fn takes_since(db: &Connection, repo: &str, since: i64) -> Result<Vec<Ran>> {
    let mut statement = db
        .prepare(
            "SELECT branch, built_commit, prefix, at FROM shots_take
             WHERE repo = ?1 AND at >= ?2 ORDER BY id",
        )
        .sql()?;
    let rows = statement
        .query_map(params![repo, since], |row| {
            Ok(Ran {
                branch: row.get(0)?,
                commit: row.get(1)?,
                prefix: row.get(2)?,
                at: row.get(3)?,
            })
        })
        .sql()?;
    rows.map(|row| row.sql()).collect()
}

/// Records <take> of <repo>, made by the writer of <stamp>.
pub fn record_take(db: &Connection, repo: &str, take: &Take, stamp: &Stamp) -> Result<()> {
    db.execute(
        "INSERT INTO shots_take (repo, branch, built_commit, prefix, passed, at, by) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![repo, take.branch, take.commit, take.prefix, take.passed, stamp.at, stamp.by],
    )
    .sql()?;
    Ok(())
}

/// The takes of <repo> in <db> that are <branch>'s since <since> (seconds
/// since 1970): those taken of the ref <branch>, and those of a commit in
/// <commits>. A take older than the branch's first commit belongs to another
/// branch of the same name.
fn takes_in(
    db: &Connection,
    repo: &str,
    branch: &str,
    commits: &[String],
    since: i64,
) -> Result<Vec<Take>> {
    let commits = serde_json::to_string(commits).expect("commit ids serialize");
    let mut statement = db
        .prepare(
            "SELECT branch, built_commit, prefix, passed FROM shots_take
             WHERE repo = ?1 AND at >= ?2
               AND (branch = ?3 OR built_commit IN (SELECT value FROM json_each(?4)))
             ORDER BY id",
        )
        .sql()?;
    let rows = statement
        .query_map(params![repo, since, branch, commits], |row| {
            Ok(Take {
                branch: row.get(0)?,
                commit: row.get(1)?,
                prefix: row.get(2)?,
                passed: row.get(3)?,
            })
        })
        .sql()?;
    rows.map(|row| row.sql()).collect()
}

/// `takes_in` of every store that holds <repo>.
pub fn takes(
    places: &Places,
    repo: &str,
    branch: &str,
    commits: &[String],
    since: i64,
) -> Result<Vec<Take>> {
    let mut found = Vec::new();
    for path in crate::lists::store::databases_holding(places, repo)? {
        let db = crate::db::open(&path, crate::db::Make::Never)?;
        found.extend(takes_in(&db, repo, branch, commits, since)?);
    }
    Ok(found)
}

#[cfg(test)]
#[path = "shots_records_tests.rs"]
mod tests;
