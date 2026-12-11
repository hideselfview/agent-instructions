//! The records of the app builds that ran before `builds bazel` built the
//! apps: one row of each run, with every step it started, in the store of the
//! project that recorded it. The waits (waits.rs) and the branches' last
//! activity (branch_end.rs) read them; nothing adds to them.
//!
//! A run records when it started, how long it took before its tree was ready
//! (its placement, its tree and the commit gates), the tree, the ref and the
//! claim of the worktree the caller ran in, how it ended
//! (passed, failed, or stopped by a stop signal), and for each step its start,
//! wall time and result, and what it used (app_build_step_usage.rs). It is
//! written once, when the run ends, in one transaction. A write that fails
//! is a warning and changes nothing about the build's result, as with the
//! hook's record.
//!
//! A step's figures count only its passing runs: the time of a failed,
//! timed-out or stopped step says nothing about how long the step takes. A
//! run's wait counts always.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
#[cfg(test)]
use rusqlite::params;

#[cfg(test)]
use crate::fail;
use crate::fail::{Context, Result};
#[cfg(test)]
use crate::lane::Lane;
#[cfg(test)]
use crate::run_end::RunEnd;
#[cfg(test)]
use crate::step_failure::StepFailure;

use crate::branch_end::BranchEnd;
use crate::db::Sql;

/// What kind of step a row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(test)]
pub enum StepKind {
    /// A step of `.app-build`.
    Step,
    /// A `--test` class.
    Test,
    /// A `--shots` selection.
    Shots,
}

#[cfg(test)]
impl StepKind {
    /// The kind `word` names, as the store holds it, or None for a word that
    /// is no kind's.
    #[cfg(test)]
    pub fn from_word(word: &str) -> Option<StepKind> {
        [StepKind::Step, StepKind::Test, StepKind::Shots]
            .into_iter()
            .find(|kind| kind.word() == word)
    }

    #[cfg(test)]
    pub fn word(self) -> &'static str {
        match self {
            StepKind::Step => "step",
            StepKind::Test => "test",
            StepKind::Shots => "shots",
        }
    }
}

/// How a step ended. A step that failed or ran past its limit carries what
/// it said (app_build_step_failure.rs).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(test)]
pub enum StepResult {
    Passed,
    Failed(StepFailure),
    TimedOut(StepFailure),
    /// A stop signal (SIGTERM, SIGINT or SIGHUP) ended it.
    Stopped,
}

#[cfg(test)]
impl StepResult {
    #[cfg(test)]
    pub fn word(&self) -> &'static str {
        match self {
            StepResult::Passed => "passed",
            StepResult::Failed(_) => "failed",
            StepResult::TimedOut(_) => "timed out",
            StepResult::Stopped => "stopped",
        }
    }

    /// The result `word` names, as the store holds it. A step that failed or
    /// ran past its limit carries <failure>, what the store kept of what it
    /// said; a store with none for such a step is damaged.
    #[cfg(test)]
    pub fn from_word(word: &str, failure: Option<StepFailure>) -> Result<StepResult> {
        let said = || match failure.clone() {
            Some(failure) => Ok(failure),
            None => fail!("a step that {word} has no failure row"),
        };
        Ok(match word {
            "passed" => StepResult::Passed,
            "failed" => StepResult::Failed(said()?),
            "timed out" => StepResult::TimedOut(said()?),
            "stopped" => StepResult::Stopped,
            other => fail!("a step ended {other:?}"),
        })
    }

    /// What a step that failed or ran past its limit said.
    #[cfg(test)]
    pub fn failure(&self) -> Option<&StepFailure> {
        match self {
            StepResult::Failed(failure) | StepResult::TimedOut(failure) => Some(failure),
            StepResult::Passed | StepResult::Stopped => None,
        }
    }
}

/// One step a run started.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(test)]
pub struct StepRecord {
    pub name: String,
    pub kind: StepKind,
    /// Seconds since 1970.
    pub started_at: i64,
    /// How long the step took, the time the Mac slept during it included.
    pub wall_ms: u64,
    /// Whether the step ran at the merge base to make the run the commit's
    /// shots compare with (true) or at the commit (false); None for a step
    /// that builds recorded before it kept this, and until the lane's run of
    /// the commit sets it.
    pub at_merge_base: Option<bool>,
    pub result: StepResult,
    /// What a shots step used (app_build_step_shots.rs); None for any other
    /// step.
    pub shots: Option<crate::app_build_step_shots::ShotsUse>,
    /// The CPU time and memory the step used, as its hold measured them
    /// (app_build_step_usage.rs); None for a step whose hold printed no
    /// figures.
    pub usage: Option<crate::app_build_step_usage::StepUsage>,
    /// The Swift files xcodebuild compiled in the step, for each target
    /// (app_build_step_swift.rs); empty for a step that compiled none.
    pub swift: Vec<crate::app_build_step_swift::TargetFiles>,
}

/// One lane's run, as `record` writes it.
#[derive(Clone, Debug, PartialEq)]
#[cfg(test)]
pub struct RunRecord {
    pub purpose: crate::app_build_purpose::Purpose,
    /// When the app's build started, seconds since 1970.
    pub started_at: i64,
    pub repo: String,
    pub lane: Lane,
    /// The worktree it built in: its name here, or `host:name` on another
    /// Mac.
    pub checkout: String,
    pub built_ref: String,
    /// The commit the requested ref resolved to. Older records lack a target.
    pub requested_commit: Option<String>,
    /// The commit the run checked out for <built_ref>; None when the run
    /// ended before it checked one out.
    pub built_commit: Option<BuiltCommit>,
    pub who: Option<String>,
    /// The time from its start to its first step.
    pub wait_ms: u64,
    pub outcome: RunEnd,
    /// The cores and load of the tree's host when the run took the
    /// tree; None when the host did not answer.
    pub load: Option<crate::host::Load>,
    pub steps: Vec<StepRecord>,
}

/// The checked-out commit and the comparisons the run reused for it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(test)]
pub struct BuiltCommit {
    pub sha: String,
    pub reused_shots: Vec<shots::Prefix>,
}

#[cfg(test)]
impl BuiltCommit {
    fn read(conn: &Connection, run: i64, sha: String) -> Result<Self> {
        Ok(Self {
            sha,
            reused_shots: crate::app_build_reused_shots::read(conn, run)?,
        })
    }
}

#[cfg(test)]
impl From<String> for BuiltCommit {
    fn from(sha: String) -> Self {
        Self {
            sha,
            reused_shots: Vec::new(),
        }
    }
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs() as i64
}

/// Writes <run>, its steps and the commit it built (app_build_commit.rs) to
/// the existing database at <path>, in one transaction.
#[cfg(test)]
pub fn record(path: &Path, run: &RunRecord) -> Result<()> {
    let mut conn = crate::db::open(path, crate::db::Make::Never)?;
    let what = || format!("writing {}", path.display());
    let tx = conn.transaction().context(what)?;
    tx.execute(
        "INSERT INTO app_build_runs (started_at, repo, lane, checkout, built_ref, who, wait_ms, outcome, cores, load) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            run.started_at,
            run.repo,
            run.lane.word(),
            run.checkout,
            run.built_ref,
            run.who,
            run.wait_ms as i64,
            run.outcome.word(),
            run.load.map(|load| load.cores),
            run.load.map(|load| load.one_minute)
        ],
    )
    .context(what)?;
    let id = tx.last_insert_rowid();
    {
        let mut step = tx
            .prepare("INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, at_merge_base, result) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")
            .context(what)?;
        for (position, s) in run.steps.iter().enumerate() {
            step.execute(params![
                id,
                position as i64,
                s.name,
                s.kind.word(),
                s.started_at,
                s.wall_ms as i64,
                s.at_merge_base,
                s.result.word()
            ])
            .context(what)?;
        }
    }
    crate::app_build_purpose::record(&tx, id, run.purpose).context(what)?;
    crate::app_build_step_failure::record(&tx, id, &run.steps)?;
    crate::app_build_step_shots::record(&tx, id, &run.steps)?;
    crate::app_build_step_usage::record(&tx, id, &run.steps)?;
    crate::app_build_step_swift::record(&tx, id, &run.steps)?;
    if let Some(commit) = &run.requested_commit {
        crate::app_build_requested_commit::record(&tx, id, commit).context(what)?;
    }
    if let Some(commit) = &run.built_commit {
        crate::app_build_commit::record(&tx, id, &commit.sha).context(what)?;
        crate::app_build_reused_shots::record(&tx, id, &commit.reused_shots)?;
    }
    tx.commit().context(what)
}

/// A step's columns as `read_named_run` reads them: name, kind, start, wall time,
/// whether it ran at the merge base, and result.
#[cfg(test)]
type StepRow = (String, String, i64, i64, Option<bool>, String);

/// The one run the database at <path> records, as `record` wrote it, of an
/// app named for its platform. Fails when the store holds none or more than
/// one.
#[cfg(test)]
pub fn read_named_run(path: &Path) -> Result<RunRecord> {
    let Some(conn) = crate::db::open_reader(path)? else {
        fail!("{} does not exist", path.display());
    };
    let what = || format!("reading {}", path.display());
    let row = |row: &rusqlite::Row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<String>>(7)?,
            row.get::<_, i64>(8)?,
            row.get::<_, String>(9)?,
            row.get::<_, Option<i64>>(10)?,
            row.get::<_, Option<f64>>(11)?,
            row.get::<_, Option<String>>(12)?,
        ))
    };
    let mut found = conn
        .prepare(
            "SELECT r.id, r.started_at, r.repo, r.lane, r.checkout, r.built_ref, c.built_commit, r.who, r.wait_ms, r.outcome, r.cores, r.load, q.requested_commit
             FROM app_build_runs r LEFT JOIN app_build_run_commit c ON c.run_id = r.id
             LEFT JOIN app_build_requested_commit q ON q.run_id = r.id
             ORDER BY r.id",
        )
        .context(what)?
        .query_map([], row)
        .context(what)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .context(what)?;
    let (
        id,
        started_at,
        repo,
        lane,
        checkout,
        built_ref,
        built_commit,
        who,
        wait_ms,
        outcome,
        cores,
        load,
        requested_commit,
    ) = match (found.pop(), found.is_empty()) {
        (Some(one), true) => one,
        _ => fail!("{} does not hold exactly one run", path.display()),
    };
    let lane = Lane::named_for(&lane).expect("a platform's app");
    let mut run = RunRecord {
        purpose: crate::app_build_purpose::read(&conn, id).context(what)?,
        started_at,
        repo,
        lane,
        checkout,
        built_ref,
        requested_commit,
        built_commit: built_commit
            .map(|sha| BuiltCommit::read(&conn, id, sha))
            .transpose()?,
        who,
        wait_ms: wait_ms as u64,
        outcome: match RunEnd::from_word(&outcome) {
            Some(outcome) => outcome,
            None => fail!("{}: run {id} ended {outcome:?}", path.display()),
        },
        load: cores
            .zip(load)
            .map(|(cores, one_minute)| crate::host::Load {
                cores: cores as u32,
                one_minute,
            }),
        steps: Vec::new(),
    };
    let mut said = crate::app_build_step_failure::read(&conn, id)?;
    let mut used = crate::app_build_step_shots::read(&conn, id)?;
    let mut measured = crate::app_build_step_usage::read(&conn, id)?;
    let mut compiled = crate::app_build_step_swift::read(&conn, id)?;
    let steps: Vec<StepRow> = conn
        .prepare(
            "SELECT name, kind, started_at, wall_ms, at_merge_base, result FROM app_build_steps
             WHERE run_id = ?1 ORDER BY position",
        )
        .context(what)?
        .query_map([id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .context(what)?
        .collect::<std::result::Result<_, _>>()
        .context(what)?;
    for (position, (name, kind, started_at, wall_ms, at_merge_base, result)) in
        steps.into_iter().enumerate()
    {
        let Some(kind) = StepKind::from_word(&kind) else {
            fail!(
                "{}: step {name} of run {id} is of kind {kind:?}",
                path.display()
            );
        };
        let result =
            StepResult::from_word(&result, said.remove(&(position as u32))).map_err(|error| {
                crate::fail::Fail::Message(format!(
                    "{}: step {name} of run {id}: {}",
                    path.display(),
                    error.text()
                ))
            })?;
        run.steps.push(StepRecord {
            name,
            kind,
            started_at,
            wall_ms: wall_ms as u64,
            at_merge_base,
            result,
            shots: used.remove(&(position as u32)),
            usage: measured.remove(&(position as u32)),
            swift: compiled.remove(&(position as u32)).unwrap_or_default(),
        });
    }
    Ok(run)
}

/// Each app build run's queue wait and each step, of the runs and steps that
/// started at or after <since>, as waits (waits.rs), whatever their result,
/// each with the load of the run's host when the run took its checkout.
pub fn waits(conn: &Connection, since: i64, path: &Path) -> Result<Vec<crate::waits::Wait>> {
    use crate::waits::{Kind, Wait};
    let what = || format!("reading {}", path.display());
    let mut waits = Vec::new();
    for (kind, sql) in [
        (
            Kind::AppBuildWait,
            "SELECT started_at, wait_ms, cores, load FROM app_build_runs WHERE started_at >= ?1",
        ),
        (
            Kind::AppBuildStep,
            "SELECT s.started_at, s.wall_ms, r.cores, r.load
             FROM app_build_steps s JOIN app_build_runs r ON r.id = s.run_id
             WHERE s.started_at >= ?1",
        ),
    ] {
        let mut statement = conn.prepare(sql).context(what)?;
        let rows = statement
            .query_map([since], |row| {
                Ok(Wait {
                    kind,
                    started_at: row.get(0)?,
                    ms: row.get::<_, i64>(1)? as u64,
                    load: crate::host::Load::from_columns(row.get(2)?, row.get(3)?),
                })
            })
            .context(what)?;
        for row in rows {
            waits.push(row.context(what)?);
        }
    }
    Ok(waits)
}

const RUN_END: &str = "COALESCE(
    (SELECT MAX(s.started_at + s.wall_ms / 1000) FROM app_build_steps s WHERE s.run_id = r.id),
    r.started_at + r.wait_ms / 1000)";

pub fn branch_ends(db: &Connection) -> Result<Vec<BranchEnd>> {
    let mut statement = db
        .prepare(&format!(
            "SELECT r.repo, r.built_ref, MAX({RUN_END}) FROM app_build_runs r
         GROUP BY r.repo, r.built_ref ORDER BY r.repo, r.built_ref"
        ))
        .sql()?;
    let rows = statement.query_map([], BranchEnd::from_row).sql()?;
    rows.map(|row| row.sql()).collect()
}

#[cfg(test)]
impl serde::Serialize for StepKind {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.word())
    }
}

#[cfg(test)]
impl<'de> serde::Deserialize<'de> for StepKind {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<StepKind, D::Error> {
        let word = <String as serde::Deserialize>::deserialize(deserializer)?;
        StepKind::from_word(&word)
            .ok_or_else(|| serde::de::Error::custom(format!("no step kind {word:?}")))
    }
}

#[cfg(test)]
#[path = "app_timing_tests.rs"]
mod tests;
