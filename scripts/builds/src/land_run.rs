//! The record of every `builds land` run that reached a project's lists
//! (land_run.sql). land.rs times each step of the run and, once the landing
//! ends and before land fast-forwards the main checkout, whose post-merge
//! hook in agent-instructions may install a builds that moves the store, the
//! program writes the run here, in one transaction, while the landing still
//! holds its use of the stores (install_gate.rs). A write that fails
//! is said on stderr and changes nothing about the landing's result, as with
//! the hook's and the app builds' records.

use std::path::Path;

use rusqlite::{Connection, params};

use crate::branch_end::BranchEnd;
use crate::db::Sql;
use crate::fail::Result;
use crate::lists::Id;

/// What a step of a landing is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// Waiting for an earlier landing in the worktree.
    Lock,
    /// The checks of the lists and of the review, and of the branch's app
    /// builds, before anything is fetched.
    ListsCheck,
    Fetch,
    /// The fast-forward or cherry-pick onto origin/main.
    Pick,
    /// The whole-tree checks and the compile check of the result.
    Checks,
    Push,
    /// The records after the push.
    Records,
    /// Leaving the worktree on the landed commit or the branch, and releasing
    /// it. The fast-forward of the main checkout comes after the run's record,
    /// so no step times it.
    Finish,
}

impl StepKind {
    pub fn word(self) -> &'static str {
        match self {
            StepKind::Lock => "lock",
            StepKind::ListsCheck => "lists-check",
            StepKind::Fetch => "fetch",
            StepKind::Pick => "pick",
            StepKind::Checks => "checks",
            StepKind::Push => "push",
            StepKind::Records => "records",
            StepKind::Finish => "finish",
        }
    }
}

/// One step, as the run observed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub kind: StepKind,
    /// Seconds since 1970.
    pub started_at: i64,
    pub ms: u64,
}

/// One `builds land` run, as it goes into the store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LandRun {
    /// The project whose store holds the run.
    pub project: String,
    pub started_at: i64,
    pub repo: String,
    pub worktree: String,
    /// None for a detached HEAD.
    pub branch: Option<String>,
    pub by: String,
    pub ms: u64,
    pub landed: bool,
    /// The items the run finished or advanced.
    pub items: Vec<Id>,
    /// Each commit the run was asked to land, with its commit time.
    pub commits: Vec<(String, i64)>,
    pub steps: Vec<Step>,
}

/// Writes <run> to the store database at <path>, in one transaction.
pub fn record(path: &Path, run: &LandRun) -> Result<()> {
    let mut conn = crate::db::open(path, crate::db::Make::Never)?;
    write(&mut conn, run)
}

/// Writes <run> to the store database open as <conn>, in one transaction.
pub fn write(conn: &mut Connection, run: &LandRun) -> Result<()> {
    let tx = conn.transaction().sql()?;
    tx.execute(
        "INSERT INTO land_run (started_at, repo, worktree, branch, by, ms, landed) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            run.started_at,
            run.repo,
            run.worktree,
            run.branch,
            run.by,
            run.ms as i64,
            run.landed
        ],
    )
    .sql()?;
    let id = tx.last_insert_rowid();
    for item in &run.items {
        tx.execute(
            "INSERT OR IGNORE INTO land_run_item (land_id, item_id) VALUES (?1, ?2)",
            params![id, item],
        )
        .sql()?;
    }
    for (position, (sha, committed_at)) in run.commits.iter().enumerate() {
        tx.execute(
            "INSERT INTO land_run_commit (land_id, position, sha, committed_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, position as i64, sha, committed_at],
        )
        .sql()?;
    }
    for (position, step) in run.steps.iter().enumerate() {
        tx.execute(
            "INSERT INTO land_step (land_id, position, kind, started_at, ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, position as i64, step.kind.word(), step.started_at, step.ms as i64],
        )
        .sql()?;
    }
    tx.commit().sql()
}

/// The end of a recorded landing, rounded up to a whole second.
pub const END_AT: &str = "l.started_at + (l.ms + 999) / 1000";

/// The branch and the items of the newest landing of <repo> that landed
/// <commit>, one of the commits `builds land` was asked to land: None when
/// the store records none. A landing that rebased its commits pushed others,
/// which no record names. The branch is None for a detached HEAD, and the
/// items are those the landing finished or advanced, in id order.
pub fn landing_of(
    db: &Connection,
    repo: &str,
    commit: &str,
) -> Result<Option<(Option<String>, Vec<Id>)>> {
    use crate::fail::Context;
    use rusqlite::OptionalExtension;
    let what = || format!("reading the landing of {commit} in {repo}");
    let found: Option<(i64, Option<String>)> = db
        .query_row(
            "SELECT l.id, l.branch FROM land_run l JOIN land_run_commit c ON c.land_id = l.id
             WHERE l.repo = ?1 AND c.sha = ?2 AND l.landed = 1
             ORDER BY l.id DESC LIMIT 1",
            [repo, commit],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .context(what)?;
    let Some((id, branch)) = found else {
        return Ok(None);
    };
    let items = db
        .prepare("SELECT item_id FROM land_run_item WHERE land_id = ?1 ORDER BY item_id")
        .context(what)?
        .query_map([id], |row| row.get(0))
        .context(what)?
        .collect::<std::result::Result<_, _>>()
        .context(what)?;
    Ok(Some((branch, items)))
}

pub fn branch_ends(db: &Connection) -> Result<Vec<BranchEnd>> {
    let mut statement = db
        .prepare(&format!(
            "SELECT l.repo, l.branch, MAX({END_AT}) FROM land_run l
         WHERE l.branch IS NOT NULL GROUP BY l.repo, l.branch ORDER BY l.repo, l.branch"
        ))
        .sql()?;
    let rows = statement.query_map([], BranchEnd::from_row).sql()?;
    rows.map(|row| row.sql()).collect()
}

/// Makes `land_step` again as land_run.sql writes it, with the kinds of the
/// wait for the turn of a landing that changes the apps and of the app build
/// of the result, which a store from before allowed neither; each step keeps
/// its row.
pub fn allow_app_steps(db: &Connection) -> Result<()> {
    crate::db::remake_table(
        db,
        "land_step",
        crate::db::statement(include_str!("land_run.sql"), "CREATE TABLE land_step", ";"),
        |db| {
            db.execute_batch(
                "INSERT INTO land_step (land_id, position, kind, started_at, ms) SELECT land_id, position, kind, started_at, ms FROM land_step_old",
            )
            .sql()
        },
        &[],
    )
}

/// A landing run that started at or after a moment: its branch, whether it
/// landed, and the kind of the last step it reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Landing {
    pub started_at: i64,
    pub branch: Option<String>,
    pub landed: bool,
    pub last_step: Option<String>,
}

/// The landing runs that started at or after <since>, oldest first.
pub fn runs_since(db: &Connection, since: i64) -> Result<Vec<Landing>> {
    let mut statement = db
        .prepare(
            "SELECT r.started_at, r.branch, r.landed, \
                    (SELECT s.kind FROM land_step s WHERE s.land_id = r.id \
                     ORDER BY s.position DESC LIMIT 1) \
             FROM land_run r WHERE r.started_at >= ?1 ORDER BY r.started_at, r.id",
        )
        .sql()?;
    let rows = statement
        .query_map([since], |row| {
            Ok(Landing {
                started_at: row.get(0)?,
                branch: row.get(1)?,
                landed: row.get::<_, i64>(2)? == 1,
                last_step: row.get(3)?,
            })
        })
        .sql()?;
    rows.map(|row| row.sql()).collect()
}

#[cfg(test)]
#[path = "land_run_tests.rs"]
mod tests;
