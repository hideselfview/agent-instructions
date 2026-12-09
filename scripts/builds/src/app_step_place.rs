//! What running a stored step of an app build on the Mac other than its
//! build's adds to the step's time there (token_place.rs `Extra`), by which
//! the step goes to the Mac where it would finish first (app_job.rs
//! `AppJob::place_step`).
//!
//! - A cold tree: the other Mac's tree compiles the step's crates again when
//!   no build there ran the step lately. builds reads the time that costs
//!   from the steps it recorded: the average time of the step's first run in
//!   a tree, less that of a run after the same tree ran it (`cold_extra`).
//! - The copy of its outputs back to the build's tree, at the rate the link
//!   between the Macs copies (`COPY_BYTES_PER_SECOND`).
//!
//! A step's own work takes about as long on either Mac, so only these
//! differences count.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, params};

use crate::fail::{Context, Result};

/// How many recent runs of a step `cold_extra` reads.
const RECENT_RUNS: u32 = 500;

/// How long ago a run of a step on a Mac may have been for that Mac's tree
/// to count as warm for it.
const WARM_FOR_SECONDS: i64 = 7 * 24 * 60 * 60;

/// How fast builds copies a step's outputs between the Macs: 1.7 GB of the
/// iOS bridge's outputs went from this Mac to the M1 in 2.1 s by tar over
/// ssh on their Thunderbolt link.
const COPY_BYTES_PER_SECOND: u64 = 800_000_000;

/// How much longer <step> takes in a tree that never ran it, by the last
/// `RECENT_RUNS` passed runs of it that the database <conn> at <path>
/// records: the average of a tree's first run less that of a run after the
/// same tree on the same Mac ran it. Zero while either kind has no run, or
/// the first runs took no longer.
pub fn cold_extra(conn: &Connection, step: &str, path: &Path) -> Result<Duration> {
    let (first, again): (Option<f64>, Option<f64>) = conn
        .query_row(
            "WITH recent AS (
                 SELECT s.wall_ms AS ms, LAG(s.run_id) OVER (
                     PARTITION BY r.checkout, u.host ORDER BY s.started_at, s.run_id) AS before
                 FROM app_build_steps s
                 JOIN app_build_runs r ON r.id = s.run_id
                 JOIN app_build_step_usage u ON u.run_id = s.run_id AND u.position = s.position
                 WHERE s.name = ?1 AND s.result = 'passed'
                 ORDER BY s.started_at DESC LIMIT ?2)
             SELECT AVG(CASE WHEN before IS NULL THEN ms END),
                    AVG(CASE WHEN before IS NOT NULL THEN ms END)
             FROM recent",
            params![step, RECENT_RUNS],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .context(|| format!("reading {}", path.display()))?;
    let extra = match (first, again) {
        (Some(first), Some(again)) if first > again => first - again,
        _ => 0.0,
    };
    Ok(Duration::from_millis(extra as u64))
}

/// The runs that ran their steps in one tree on a Mac, as the step records
/// name them: the runs whose build was in the tree (`checkout`, the run's
/// tree name, such as `m1:remote-side-14`), and the steps of the build in
/// `away_of` that ran on the Mac `host` on their own (`movable` in
/// app_build.rs), which used the tree there.
pub struct Tree {
    pub checkout: String,
    pub away_of: String,
    pub host: String,
}

/// Whether the tree <tree> ran <step> to its end since <since> (seconds
/// since 1970), by the database <conn> at <path>: the tree is then warm for
/// the step. Warmth is the tree's, not its Mac's: another tree on the same
/// Mac compiled into its own build folders.
pub fn ran_lately(
    conn: &Connection,
    step: &str,
    tree: &Tree,
    since: i64,
    path: &Path,
) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM app_build_steps s
             JOIN app_build_runs r ON r.id = s.run_id
             JOIN app_build_step_usage u ON u.run_id = s.run_id AND u.position = s.position
             WHERE s.name = ?1 AND s.result = 'passed' AND s.started_at >= ?2
               AND (r.checkout = ?3 OR (r.checkout = ?4 AND u.host = ?5)))",
        params![step, since, tree.checkout, tree.away_of, tree.host],
        |row| row.get(0),
    )
    .context(|| format!("reading {}", path.display()))
}

/// What running <step> in the tree <tree> on another Mac adds to its time
/// there, by the project's store at <database>: the cold tree's time when
/// the tree has not run it lately (`ran_lately`), and the time to copy
/// <bytes> of its outputs back, the size they have in the build's tree from
/// its last run. With no store, only the copy counts; with no outputs in
/// the build's tree yet, whose size nothing else gives, only the cold tree
/// does.
pub fn away_extra(
    database: Option<&Path>,
    (step, tree): (&str, &Tree),
    bytes: Option<u64>,
) -> Result<crate::token_place::Extra> {
    let copy =
        Duration::from_millis(bytes.unwrap_or(0).saturating_mul(1000) / COPY_BYTES_PER_SECOND);
    let Some(path) = database else {
        return Ok(crate::token_place::Extra(copy));
    };
    let Some(conn) = crate::db::open_reader(path)? else {
        return Ok(crate::token_place::Extra(copy));
    };
    let since = crate::app_timing::now() - WARM_FOR_SECONDS;
    let cold = if ran_lately(&conn, step, tree, since, path)? {
        Duration::ZERO
    } else {
        cold_extra(&conn, step, path)?
    };
    Ok(crate::token_place::Extra(cold + copy))
}

/// The bytes of the files that the patterns <outputs> match in the checkout
/// <top> (step_store.rs `matches`), as they are there now; None when they
/// match nothing.
pub fn outputs_bytes(top: &Path, outputs: &[String]) -> Result<Option<u64>> {
    let mut bytes = 0;
    let mut any = false;
    for output in outputs {
        for path in crate::step_store::matches(top, output)? {
            any = true;
            bytes += tree_bytes(&top.join(path))?;
        }
    }
    Ok(any.then_some(bytes))
}

/// The bytes of the file <path>, or of every file under the folder <path>.
fn tree_bytes(path: &Path) -> Result<u64> {
    let meta = std::fs::symlink_metadata(path).context(|| format!("reading {}", path.display()))?;
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    let mut bytes = 0;
    for entry in std::fs::read_dir(path).context(|| format!("listing {}", path.display()))? {
        let entry = entry.context(|| format!("listing {}", path.display()))?;
        bytes += tree_bytes(&entry.path())?;
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "app_step_place_tests.rs"]
mod tests;
