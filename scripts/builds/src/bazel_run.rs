//! The record of each Bazel invocation that builds ran (bazel.rs), one row of
//! `bazel_runs` (bazel_run.sql) each, which `builds waits` and `builds item
//! times` read.

use std::path::Path;

use rusqlite::params;

use crate::fail::{Context, Result};

/// One row of `bazel_runs`.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub repo: String,
    pub checkout: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub verb: String,
    pub targets: Vec<String>,
    pub priority: u8,
    pub purpose: String,
    pub invocation_id: String,
    /// Seconds since 1970.
    pub started_at: i64,
    pub ms: i64,
    pub exit_code: i32,
    pub failed_targets: Vec<String>,
}

/// Writes <row> to the database at <path>, which it makes with its schema
/// when it does not exist.
pub fn insert(path: &Path, row: &Row) -> Result<()> {
    let conn = crate::db::open(path, crate::db::Make::Allowed)?;
    let json = |list: &[String]| serde_json::to_string(list).expect("a list of text is JSON");
    conn.execute(
        "INSERT INTO bazel_runs (repo, checkout, branch, head, verb, targets, priority, purpose,
             invocation_id, started_at, ms, exit_code, failed_targets)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            row.repo,
            row.checkout,
            row.branch,
            row.head,
            row.verb,
            json(&row.targets),
            row.priority,
            row.purpose,
            row.invocation_id,
            row.started_at,
            row.ms,
            row.exit_code,
            json(&row.failed_targets),
        ],
    )
    .context(|| format!("writing {}", path.display()))?;
    Ok(())
}

/// Each `builds bazel test` that an agent or the person ran and that started
/// at or after <since>, as a wait (waits.rs). builds records no load for
/// them: the scheduler spreads their actions over every Mac.
pub fn test_waits(
    conn: &rusqlite::Connection,
    since: i64,
    path: &Path,
) -> Result<Vec<crate::waits::Wait>> {
    let what = || format!("reading {}", path.display());
    let mut statement = conn
        .prepare(
            "SELECT started_at, ms FROM bazel_runs
             WHERE started_at >= ?1 AND verb = 'test' AND purpose IN ('agent', 'person')",
        )
        .context(what)?;
    let rows = statement
        .query_map([since], |row| {
            Ok(crate::waits::Wait {
                kind: crate::waits::Kind::TestRun,
                started_at: row.get(0)?,
                ms: row.get::<_, i64>(1)? as u64,
                load: None,
            })
        })
        .context(what)?;
    rows.map(|row| row.context(what)).collect()
}
