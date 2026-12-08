//! The merge base an app build built to make the runs its shots compare
//! with, and whether that build failed (app_build_bases.sql). A merge base is
//! a commit of origin/main, so a failed one is a lane that origin/main did
//! not build in. app_timing.rs calls `record` in the transaction that writes
//! the run and `read` when it reads the run back; `builds health` reads the
//! failed ones with `failed_in` (main_broken.rs).

#[cfg(test)]
use rusqlite::OptionalExtension;
use rusqlite::{Connection, Transaction, params};

use crate::db::Sql;
use crate::fail::{Context, Result};

/// The merge base a run built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaseBuild {
    pub commit: String,
    /// The position of the step that failed building it; None when it built.
    pub failed: Option<usize>,
}

/// Writes <base> as the merge base of run <run_id>.
pub fn record(tx: &Transaction, run_id: i64, base: &BaseBuild) -> Result<()> {
    tx.execute(
        "INSERT INTO app_build_bases (run_id, base_commit, failed_position) VALUES (?1, ?2, ?3)",
        params![run_id, base.commit, base.failed.map(|at| at as i64)],
    )
    .sql()?;
    Ok(())
}

/// The merge base run <run_id> built; None when it built none.
#[cfg(test)]
pub fn read(db: &Connection, run_id: i64) -> Result<Option<BaseBuild>> {
    db.query_row(
        "SELECT base_commit, failed_position FROM app_build_bases WHERE run_id = ?1",
        [run_id],
        |row| {
            Ok(BaseBuild {
                commit: row.get(0)?,
                failed: row.get::<_, Option<i64>>(1)?.map(|at| at as usize),
            })
        },
    )
    .optional()
    .context(|| format!("reading the merge base run {run_id} built"))
}

/// One merge base that a run built in a lane, and how it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub repo: String,
    pub lane: String,
    pub commit: String,
    /// Seconds since 1970, when the step that failed started, or when the
    /// run did for a base that built.
    pub at: i64,
    /// The name of the step that failed building it and the lines of its
    /// output that say why; None when it built.
    pub failure: Option<Failure>,
}

/// The step that failed building a merge base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub step: String,
    pub excerpt: Option<String>,
}

/// Every merge base the runs in <db> built, oldest run first.
pub fn built_in(db: &Connection) -> Result<Vec<Built>> {
    let what = || "reading the merge bases that app builds built".to_string();
    let mut statement = db
        .prepare(
            "SELECT r.repo, r.lane, b.base_commit, COALESCE(st.started_at, r.started_at),
                    st.name, f.excerpt
             FROM app_build_bases b
             JOIN app_build_runs r ON r.id = b.run_id
             LEFT JOIN app_build_steps st ON st.run_id = b.run_id AND st.position = b.failed_position
             LEFT JOIN app_build_step_failure f ON f.run_id = b.run_id AND f.position = b.failed_position
             ORDER BY r.id",
        )
        .context(what)?;
    let rows = statement
        .query_map([], |row| {
            let step: Option<String> = row.get(4)?;
            let excerpt: Option<String> = row.get(5)?;
            Ok(Built {
                repo: row.get(0)?,
                lane: row.get(1)?,
                commit: row.get(2)?,
                at: row.get(3)?,
                failure: step.map(|step| Failure { step, excerpt }),
            })
        })
        .context(what)?;
    rows.collect::<std::result::Result<_, _>>().context(what)
}

#[cfg(test)]
#[path = "app_build_bases_tests.rs"]
mod tests;
