//! The record of every `builds app-build` run: each lane's run writes one row
//! to `builds.sqlite` in the store of the project that records the build
//! (`recording_project`), with every step it started and every shots
//! comparison it reused. What reads the runs of a repo reads the store of every
//! project that holds it (`BuildRecords`). The dashboard reads the figures
//! back; they are SQL rows and Rust medians over the last `WINDOW_SECONDS`,
//! never stored.
//!
//! A run records when it joined the lane's queue, how long it waited there
//! before it took a checkout (a wait after a takeover included), the checkout,
//! the ref and the claim of the worktree the caller ran in, how it ended
//! (passed, failed, or stopped by a stop signal), and for each step its start,
//! wall time, CPU time and result. It is written once, when the run ends, in
//! one transaction. A write that fails is a warning and changes
//! nothing about the build's result, as with the hook's record.
//!
//! A step's figures count only its passing runs: the time of a failed,
//! timed-out or stopped step says nothing about how long the step takes. A
//! run's wait counts always.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};

use crate::app_config::PickKind;
use crate::clock::Moment;
use crate::fail;
use crate::fail::{Context, Result};
use crate::hook_stats::median_of;
use crate::lane::Lane;
use crate::run_end::RunEnd;
use crate::step_failure::StepFailure;

use crate::branch_end::BranchEnd;
pub use crate::db::DATABASE;
use crate::db::Sql;

/// The trailing time the dashboard's figures cover.
pub const WINDOW_SECONDS: i64 = crate::hook_stats::DASHBOARD_WINDOW_SECONDS;
/// How many of a lane's latest runs the wait figure draws a bar for.
pub const WAITS_SHOWN: usize = 20;

/// What kind of step a row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    /// A step of `.app-build`.
    Step,
    /// A `--test` class.
    Test,
    /// A `--shots` selection.
    Shots,
}

impl StepKind {
    /// The kind `word` names, as the store holds it, or None for a word that
    /// is no kind's.
    pub fn from_word(word: &str) -> Option<StepKind> {
        [StepKind::Step, StepKind::Test, StepKind::Shots]
            .into_iter()
            .find(|kind| kind.word() == word)
    }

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
pub enum StepResult {
    Passed,
    Failed(StepFailure),
    TimedOut(StepFailure),
    TakenOver,
    /// A stop signal (SIGTERM, SIGINT or SIGHUP) ended it.
    Stopped,
}

impl StepResult {
    pub fn word(&self) -> &'static str {
        match self {
            StepResult::Passed => "passed",
            StepResult::Failed(_) => "failed",
            StepResult::TimedOut(_) => "timed out",
            StepResult::TakenOver => "taken over",
            StepResult::Stopped => "stopped",
        }
    }

    /// The result `word` names, as the store holds it. A step that failed or
    /// ran past its limit carries <failure>, what the store kept of what it
    /// said; a store with none for such a step is damaged.
    pub fn from_word(word: &str, failure: Option<StepFailure>) -> Result<StepResult> {
        let said = || match failure.clone() {
            Some(failure) => Ok(failure),
            None => fail!("a step that {word} has no failure row"),
        };
        Ok(match word {
            "passed" => StepResult::Passed,
            "failed" => StepResult::Failed(said()?),
            "timed out" => StepResult::TimedOut(said()?),
            "taken over" => StepResult::TakenOver,
            "stopped" => StepResult::Stopped,
            other => fail!("a step ended {other:?}"),
        })
    }

    /// What a step that failed or ran past its limit said.
    pub fn failure(&self) -> Option<&StepFailure> {
        match self {
            StepResult::Failed(failure) | StepResult::TimedOut(failure) => Some(failure),
            StepResult::Passed | StepResult::TakenOver | StepResult::Stopped => None,
        }
    }
}

/// One step a run started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepRecord {
    pub name: String,
    pub kind: StepKind,
    /// Seconds since 1970.
    pub started_at: i64,
    /// How long the step took, the time the Mac slept during it included.
    pub wall_ms: u64,
    /// User and system CPU time of the step's processes and of the daemons
    /// that ran its compiles (step_measure.rs); 0 for a step with no measure.
    pub cpu_ms: Option<u64>,
    /// The most memory those processes had at once, in KiB; None for a step
    /// with no measure.
    pub peak_kib: Option<u64>,
    /// Whether the step ran at the merge base to make the run the commit's
    /// shots compare with (true) or at the commit (false); None for a step
    /// that builds recorded before it kept this, and until the lane's run of
    /// the commit sets it.
    pub at_merge_base: Option<bool>,
    pub result: StepResult,
    /// What a shots step used (app_build_step_shots.rs); None for any other
    /// step.
    pub shots: Option<crate::app_build_step_shots::ShotsUse>,
}

/// One lane's run, as `record` writes it.
#[derive(Clone, Debug, PartialEq)]
pub struct RunRecord {
    /// When it joined the lane's queue, seconds since 1970.
    pub started_at: i64,
    pub repo: String,
    pub lane: Lane,
    pub checkout: String,
    pub built_ref: String,
    /// The commit the requested ref resolved to. Older records lack a target.
    pub requested_commit: Option<String>,
    /// The commit the run checked out for <built_ref>; None when the run
    /// ended before it checked one out.
    pub built_commit: Option<BuiltCommit>,
    pub who: Option<String>,
    pub wait_ms: u64,
    pub outcome: RunEnd,
    /// The cores and load of the checkout's host when the run took the
    /// checkout; None when the host did not answer.
    pub load: Option<crate::host::Load>,
    pub steps: Vec<StepRecord>,
    /// The merge base the run built to make the runs its shots compare with;
    /// None when it built none.
    pub base: Option<crate::app_build_bases::BaseBuild>,
}

/// The checked-out commit and the comparisons the run reused for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltCommit {
    pub sha: String,
    pub reused_shots: Vec<shots::Prefix>,
}

impl BuiltCommit {
    fn read(conn: &Connection, run: i64, sha: String) -> Result<Self> {
        Ok(Self {
            sha,
            reused_shots: crate::app_build_reused_shots::read(conn, run)?,
        })
    }
}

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

/// Times one step: start it with `Timer::start`, end it with `finish`.
pub struct Timer {
    started_at: i64,
    /// When the step began, on a clock that counts the time the machine
    /// sleeps during it (clock.rs).
    began: Moment,
}

impl Timer {
    pub fn start() -> Timer {
        Timer {
            started_at: now(),
            began: Moment::now(),
        }
    }

    /// The step's record, with what the step cost when `step_measure`
    /// measured it.
    pub fn finish(
        self,
        name: &str,
        kind: StepKind,
        result: StepResult,
        measures: Option<crate::step_measure::Measures>,
    ) -> StepRecord {
        StepRecord {
            name: name.to_string(),
            kind,
            started_at: self.started_at,
            wall_ms: self.began.elapsed().as_millis() as u64,
            cpu_ms: measures.map(|measures| measures.cpu_ms),
            peak_kib: measures.map(|measures| measures.peak_kib),
            at_merge_base: None,
            result,
            shots: None,
        }
    }
}

/// The project whose store records an app build of <git_ref> of <repo>, or
/// None for a repo in no project, which has nowhere to record. When a
/// worktree has the branch <git_ref> checked out, it is the project
/// `project_of` finds for that worktree, which its claim outranks <flag> in
/// naming. For a ref that no worktree has checked out, such as a commit, it is
/// `project_named`: <flag>, else the one project that holds the repo. A repo
/// two projects hold, with neither a claim nor <flag> to name one, is refused.
pub fn recording_project(
    places: &crate::places::Places,
    repo: &str,
    git_ref: &str,
    flag: Option<&str>,
) -> Result<Option<String>> {
    use crate::lists::store::{project_named, project_of, projects_holding};
    if projects_holding(places, repo)?.is_empty() {
        return Ok(None);
    }
    let branch = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
    let source = crate::app_remote::local_source(places, repo)?;
    let holder = crate::checkout::worktree_list(&source)?
        .into_iter()
        .find(|worktree| worktree.branch.as_deref() == Some(branch));
    match holder {
        Some(worktree) => {
            let Some(checkout) = crate::checkout::Checkout::at(&worktree.top)? else {
                fail!("git finds no checkout at {}", worktree.top.display());
            };
            project_of(places, &checkout, flag)
        }
        None => project_named(places, repo, flag),
    }
}

/// The app build records of one repository, as read while planning a build
/// or checking a landing: the store of every project that holds the repo,
/// since each build is recorded in one of them.
pub struct BuildRecords<'a> {
    pub repo: &'a str,
    pub stores: Vec<RecordStore>,
}

/// One project's store, open to read.
pub struct RecordStore {
    pub conn: crate::db::Held,
    pub path: std::path::PathBuf,
}

impl RecordStore {
    pub fn open(path: std::path::PathBuf) -> Result<Self> {
        let conn = crate::db::open(&path, crate::db::Make::Never)?;
        Ok(Self { conn, path })
    }
}

impl<'a> BuildRecords<'a> {
    /// None for a repo in no project.
    pub fn open(places: &crate::places::Places, repo: &'a str) -> Result<Option<Self>> {
        let stores = crate::lists::store::databases_holding(places, repo)?
            .into_iter()
            .map(RecordStore::open)
            .collect::<Result<Vec<_>>>()?;
        Ok((!stores.is_empty()).then_some(Self { repo, stores }))
    }

    /// The lists of each project that holds the repo.
    pub fn lists(&self) -> Result<Vec<crate::lists::Lists>> {
        self.stores
            .iter()
            .map(|store| crate::lists::store::read(&store.conn))
            .collect()
    }

    /// `passed_runs` of every store, newest first.
    pub fn passed_runs(
        &self,
        lane: Lane,
        named: Option<&str>,
        commits: &[String],
    ) -> Result<Vec<PassedRun>> {
        let mut found = Vec::new();
        for store in &self.stores {
            found.extend(passed_runs(
                &store.conn,
                self.repo,
                lane,
                &store.path,
                named,
                commits,
            )?);
        }
        // Stable, so that two runs of one store keep that store's order.
        found.sort_by_key(|run| std::cmp::Reverse(run.started_at));
        Ok(found)
    }

    /// `shots_ran` of every store: each prefix once, in name order.
    pub fn shots_ran(
        &self,
        lane: Lane,
        named: &str,
        commits: &[String],
        since: i64,
    ) -> Result<Vec<String>> {
        let mut found = std::collections::BTreeSet::new();
        for store in &self.stores {
            found.extend(shots_ran(
                &store.conn,
                self.repo,
                lane,
                named,
                commits,
                since,
                &store.path,
            )?);
        }
        Ok(found.into_iter().collect())
    }

    pub fn has_passing_run(
        &self,
        lane: Lane,
        commit: &str,
        covered: impl FnMut(&PassedRun) -> bool,
    ) -> Result<bool> {
        let own = [commit.to_string()];
        Ok(self.passed_runs(lane, None, &own)?.iter().any(covered))
    }
}

/// Writes <run>, its steps and the commit it built (app_build_commit.rs) to
/// the existing database at <path>, in one transaction.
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
            .prepare("INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, at_merge_base, result) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)")
            .context(what)?;
        for (position, s) in run.steps.iter().enumerate() {
            step.execute(params![
                id,
                position as i64,
                s.name,
                s.kind.word(),
                s.started_at,
                s.wall_ms as i64,
                s.cpu_ms.map(|cpu| cpu as i64),
                s.at_merge_base,
                s.result.word()
            ])
            .context(what)?;
        }
    }
    crate::app_build_step_failure::record(&tx, id, &run.steps)?;
    crate::app_build_step_shots::record(&tx, id, &run.steps)?;
    crate::app_build_step_peaks::record(&tx, id, &run.steps)?;
    if let Some(base) = &run.base {
        crate::app_build_bases::record(&tx, id, base)?;
    }
    if let Some(commit) = &run.requested_commit {
        crate::app_build_requested_commit::record(&tx, id, commit).context(what)?;
    }
    if let Some(commit) = &run.built_commit {
        crate::app_build_commit::record(&tx, id, &commit.sha).context(what)?;
        crate::app_build_reused_shots::record(&tx, id, &commit.reused_shots)?;
    }
    tx.commit().context(what)
}

/// A step's columns as `read_run` reads them: name, kind, start, wall time,
/// CPU time, whether it ran at the merge base, and result.
type StepRow = (String, String, i64, i64, Option<i64>, Option<bool>, String);

/// The one run the database at <path> records, as `record` wrote it: what a
/// lane's run hands the installed builds when an install moved the stores
/// while the run built (handed_runs.rs). Fails when the store holds none or
/// more than one.
pub fn read_run(
    path: &Path,
    lane_of: impl FnOnce(&str, &str) -> Result<Lane>,
) -> Result<RunRecord> {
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
    let lane = lane_of(&repo, &lane)?;
    let mut run = RunRecord {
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
        base: crate::app_build_bases::read(&conn, id)?,
    };
    let mut said = crate::app_build_step_failure::read(&conn, id)?;
    let mut used = crate::app_build_step_shots::read(&conn, id)?;
    let mut peaks = crate::app_build_step_peaks::read(&conn, id)?;
    let steps: Vec<StepRow> = conn
        .prepare(
            "SELECT name, kind, started_at, wall_ms, cpu_ms, at_merge_base, result FROM app_build_steps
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
                row.get(6)?,
            ))
        })
        .context(what)?
        .collect::<std::result::Result<_, _>>()
        .context(what)?;
    for (position, (name, kind, started_at, wall_ms, cpu_ms, at_merge_base, result)) in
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
            cpu_ms: cpu_ms.map(|cpu| cpu as u64),
            peak_kib: peaks.remove(&(position as u32)),
            at_merge_base,
            result,
            shots: used.remove(&(position as u32)),
        });
    }
    Ok(run)
}

/// Moves a store from before an app build run could end stopped: makes the
/// runs' table again with how each run ended in place of whether it passed
/// (a run that passed keeps `passed`, and every other run is `failed`), and
/// the steps' table again with the check that takes a stopped step. Each run
/// and step keeps its row. migrate.rs runs it with the foreign keys off.
pub fn record_stopped_runs(db: &Connection) -> Result<()> {
    use crate::db::{Sql, remake_table, statement};
    let schema = include_str!("app_timing.sql");
    remake_table(
        db,
        "app_build_runs",
        // A comment in the table holds a semicolon, so the statement ends at
        // the table's options.
        statement(
            schema,
            "CREATE TABLE IF NOT EXISTS app_build_runs",
            ") STRICT;",
        ),
        |db| {
            db.execute_batch(
                "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, who, wait_ms, outcome, cores, load) SELECT id, started_at, repo, lane, checkout, built_ref, who, wait_ms, CASE passed WHEN 1 THEN 'passed' ELSE 'failed' END, cores, load FROM app_build_runs_old",
            )
            .sql()
        },
        &[statement(
            schema,
            "CREATE INDEX IF NOT EXISTS idx_app_build_runs_started",
            ";",
        )],
    )?;
    remake_table(
        db,
        "app_build_steps",
        statement(
            schema,
            "CREATE TABLE IF NOT EXISTS app_build_steps",
            ") STRICT, WITHOUT ROWID;",
        ),
        |db| {
            db.execute_batch(
                "INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) SELECT run_id, position, name, kind, started_at, wall_ms, cpu_ms, result FROM app_build_steps_old",
            )
            .sql()
        },
        &[statement(
            schema,
            "CREATE INDEX IF NOT EXISTS idx_app_build_steps_name",
            ";",
        )],
    )
}

/// Makes `app_build_steps` again as app_timing.sql writes it, with whether
/// each step ran at the merge base: a store from before kept no such column,
/// and each step in it has NULL, since builds never recorded which it was.
pub fn add_at_merge_base(db: &Connection) -> Result<()> {
    use crate::db::{Sql, remake_table, statement};
    let schema = include_str!("app_timing.sql");
    remake_table(
        db,
        "app_build_steps",
        statement(
            schema,
            "CREATE TABLE IF NOT EXISTS app_build_steps",
            ") STRICT, WITHOUT ROWID;",
        ),
        |db| {
            db.execute_batch(
                "INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, result) SELECT run_id, position, name, kind, started_at, wall_ms, cpu_ms, result FROM app_build_steps_old",
            )
            .sql()
        },
        &[statement(
            schema,
            "CREATE INDEX IF NOT EXISTS idx_app_build_steps_name",
            ";",
        )],
    )
}

/// Makes `app_build_steps` again as app_timing.sql writes it, with a CPU time
/// that a step may lack: a store from before took one for every step. Each
/// step keeps its row and its figure.
pub fn allow_unmeasured_cpu(db: &Connection) -> Result<()> {
    use crate::db::{Sql, remake_table, statement};
    let schema = include_str!("app_timing.sql");
    remake_table(
        db,
        "app_build_steps",
        statement(
            schema,
            "CREATE TABLE IF NOT EXISTS app_build_steps",
            ") STRICT, WITHOUT ROWID;",
        ),
        |db| {
            db.execute_batch(
                "INSERT INTO app_build_steps (run_id, position, name, kind, started_at, wall_ms, cpu_ms, at_merge_base, result) SELECT run_id, position, name, kind, started_at, wall_ms, cpu_ms, at_merge_base, result FROM app_build_steps_old",
            )
            .sql()
        },
        &[statement(
            schema,
            "CREATE INDEX IF NOT EXISTS idx_app_build_steps_name",
            ";",
        )],
    )
}

/// Makes `app_build_runs` again as app_timing.sql writes it, which takes any
/// app's name as a run's lane: a store from before took only `mac` and
/// `android`. Each run keeps its row. migrate.rs runs it with the foreign
/// keys off, so the rows that point at a run stay.
pub fn allow_named_lanes(db: &Connection) -> Result<()> {
    use crate::db::{Sql, remake_table, statement};
    let schema = include_str!("app_timing.sql");
    remake_table(
        db,
        "app_build_runs",
        statement(
            schema,
            "CREATE TABLE IF NOT EXISTS app_build_runs",
            ") STRICT;",
        ),
        |db| {
            db.execute_batch(
                "INSERT INTO app_build_runs (id, started_at, repo, lane, checkout, built_ref, who, wait_ms, outcome, cores, load) SELECT id, started_at, repo, lane, checkout, built_ref, who, wait_ms, outcome, cores, load FROM app_build_runs_old",
            )
            .sql()
        },
        &[statement(
            schema,
            "CREATE INDEX IF NOT EXISTS idx_app_build_runs_started",
            ";",
        )],
    )
}

/// A passing app build run: the commit it built (app_build_commit.rs) and
/// the steps that passed and the comparisons it reused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassedRun {
    /// When it joined the lane's queue, seconds since 1970.
    pub started_at: i64,
    pub commit: BuiltCommit,
    pub steps: Vec<String>,
}

impl PassedRun {
    /// The prefixes of the shots comparisons that passed or were reused.
    pub fn shots_prefixes(&self) -> impl Iterator<Item = &str> {
        self.steps
            .iter()
            .filter_map(|step| PickKind::Shots.argument_of_step(step))
            .flat_map(str::split_whitespace)
            .chain(self.commit.reused_shots.iter().map(shots::Prefix::as_str))
    }

    /// Whether a test step of the run ran the class <class>: its name lists
    /// the classes one run of a test line took (`test A B`).
    pub fn ran_class(&self, class: &str) -> bool {
        self.steps
            .iter()
            .filter_map(|step| PickKind::Class.argument_of_step(step))
            .any(|classes| classes.split_whitespace().any(|ran| ran == class))
    }

    /// Whether a shots step of the run covers <prefix>: a run of the prefix,
    /// or of a prefix it starts with (`mac.` runs every shot of the lane).
    pub fn ran_shots(&self, prefix: &str) -> bool {
        self.shots_prefixes().any(|ran| prefix.starts_with(ran))
    }
}

/// A run belongs to a branch by its requested ref or its commit. The query
/// supplies the commit column or expression it reads.
fn branch_run_match(commit: &str, named: &str, commits: &str) -> String {
    format!("(r.built_ref IS {named} OR {commit} IN (SELECT value FROM json_each({commits})))")
}

/// The passing runs of <repo>'s <lane> that recorded the commit they built
/// and are a branch's: the ref the caller named (`built_ref`) is <named>, when
/// there is one, or the commit they built is one of <commits>, the branch's
/// commits since its merge base. The database is open as <conn> at <path>. Newest first, however
/// many other runs came after them.
pub fn passed_runs(
    conn: &Connection,
    repo: &str,
    lane: Lane,
    path: &Path,
    named: Option<&str>,
    commits: &[String],
) -> Result<Vec<PassedRun>> {
    let what = || format!("reading {}", path.display());
    let commits = serde_json::to_string(commits).context(what)?;
    let matches_branch = branch_run_match("c.built_commit", "?3", "?4");
    let mut runs = conn
        .prepare(
            format!(
                "SELECT r.id, r.started_at, c.built_commit FROM app_build_runs r
                 JOIN app_build_run_commit c ON c.run_id = r.id
                 WHERE r.repo = ?1 AND r.lane = ?2 AND r.outcome = 'passed'
                   AND {matches_branch}
                 ORDER BY r.started_at DESC, r.id DESC"
            )
            .as_str(),
        )
        .context(what)?;
    let found: Vec<(i64, i64, String)> = runs
        .query_map(params![repo, lane.word(), named, commits], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .context(what)?
        .collect::<std::result::Result<_, _>>()
        .context(what)?;
    found
        .into_iter()
        .map(|(id, started_at, commit)| {
            Ok(PassedRun {
                started_at,
                commit: BuiltCommit::read(conn, id, commit)?,
                steps: passed_steps(conn, id, path)?,
            })
        })
        .collect()
}

/// The names of the steps that passed at the commit the run <id> built.
fn passed_steps(conn: &Connection, id: i64, path: &Path) -> Result<Vec<String>> {
    let what = || format!("reading {}", path.display());
    conn.prepare(
        "SELECT name FROM app_build_steps
         WHERE run_id = ?1 AND at_merge_base IS NOT 1 AND result = 'passed'
         ORDER BY position",
    )
    .context(what)?
    .query_map([id], |row| row.get(0))
    .context(what)?
    .collect::<std::result::Result<_, _>>()
    .context(what)
}

/// The shots prefixes that app builds of <repo>'s <lane> ran to a verdict or
/// reused, when asked for <named> or targeting one of <commits>. The target
/// matches even if the run ended before reaching its checkout.
/// Counts runs that started at or after <since> (seconds since 1970),
/// whatever their outcome, in the database open as <conn> at <path>.
/// Returns each prefix once, in name order.
pub fn shots_ran(
    conn: &Connection,
    repo: &str,
    lane: Lane,
    named: &str,
    commits: &[String],
    since: i64,
    path: &Path,
) -> Result<Vec<String>> {
    let what = || format!("reading {}", path.display());
    let commits = serde_json::to_string(commits).context(what)?;
    // A recorded checkout can also identify the target when a run recorded
    // only the checkout, and a run named by one of the commits matches by its
    // name when it recorded neither. A raw ref is matched by name, as refs can
    // move.
    let matches_branch = format!(
        "({} OR r.built_ref IN (SELECT value FROM json_each(?5)))",
        branch_run_match("COALESCE(q.requested_commit, c.built_commit)", "?4", "?5")
    );
    let mut statement = conn
        .prepare(
            format!(
                "{SHOTS_VERDICTS}
                 SELECT DISTINCT s.name FROM shots_verdicts s
                 JOIN app_build_runs r ON r.id = s.run_id
                 LEFT JOIN app_build_run_commit c ON c.run_id = r.id
                 LEFT JOIN app_build_requested_commit q ON q.run_id = r.id
                 WHERE r.repo = ?2 AND r.lane = ?3 AND r.started_at >= ?6
                   AND {matches_branch}
                 ORDER BY s.name"
            )
            .as_str(),
        )
        .context(what)?;
    let names: Vec<String> = statement
        .query_map(
            params![
                PickKind::Shots.step_prefix(),
                repo,
                lane.word(),
                named,
                commits,
                since
            ],
            |row| row.get(0),
        )
        .context(what)?
        .collect::<std::result::Result<_, _>>()
        .context(what)?;
    let mut prefixes = Vec::new();
    for name in &names {
        prefixes.extend(shots_prefixes(name, path)?.map(str::to_string));
    }
    Ok(prefixes)
}

/// The shots comparisons that reached a verdict during a build or were
/// reused from a passing build.
const SHOTS_VERDICTS: &str = "WITH shots_verdicts AS (
    SELECT run_id, name FROM app_build_steps
    WHERE kind = 'shots' AND result IN ('passed', 'failed', 'timed out')
    UNION ALL
    SELECT run_id, ?1 || prefix FROM app_build_reused_shots
)";

/// The shots prefixes a shots step <name> names, in the database at <path>.
fn shots_prefixes<'a>(name: &'a str, path: &Path) -> Result<impl Iterator<Item = &'a str>> {
    let kind = PickKind::Shots;
    match kind.argument_of_step(name) {
        Some(prefixes) => Ok(prefixes.split_whitespace()),
        None => fail!(
            "{} holds a shots step named {name:?}, which does not start with {:?}",
            path.display(),
            kind.step_prefix()
        ),
    }
}

/// One shots comparison that an app build ran or reused: the branch the build
/// named, the commit it built, and the shots prefix it covered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotsBuild {
    pub branch: String,
    pub commit: String,
    /// The app's name.
    pub lane: String,
    pub prefix: String,
    /// When the app build joined the lane's queue, seconds since 1970.
    pub started_at: i64,
}

/// The shots comparisons that app builds of <repo> ran to a verdict or
/// reused at or after <since> (seconds since 1970). A build that recorded no
/// commit has none. Reads the database open as <conn> at <path>.
pub fn shots_builds(
    conn: &Connection,
    repo: &str,
    since: i64,
    path: &Path,
) -> Result<Vec<ShotsBuild>> {
    let what = || format!("reading {}", path.display());
    let mut statement = conn
        .prepare(
            format!(
                "{SHOTS_VERDICTS}
                 SELECT DISTINCT r.built_ref, c.built_commit, r.lane, s.name, r.started_at
                 FROM shots_verdicts s
                 JOIN app_build_runs r ON r.id = s.run_id
                 JOIN app_build_run_commit c ON c.run_id = r.id
                 WHERE r.repo = ?2 AND r.started_at >= ?3
                 ORDER BY r.started_at, s.name"
            )
            .as_str(),
        )
        .context(what)?;
    let rows: Vec<(String, String, String, String, i64)> = statement
        .query_map(params![PickKind::Shots.step_prefix(), repo, since], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .context(what)?
        .collect::<std::result::Result<_, _>>()
        .context(what)?;
    let mut builds = Vec::new();
    for (branch, commit, lane, name, started_at) in rows {
        for prefix in shots_prefixes(&name, path)? {
            builds.push(ShotsBuild {
                branch: branch.clone(),
                commit: commit.clone(),
                lane: lane.clone(),
                prefix: prefix.to_string(),
                started_at,
            });
        }
    }
    Ok(builds)
}

/// The runs of <repo>'s lane <lane> that started at or after <since>, as
/// (start, seconds waited in the queue, seconds its steps took).
pub fn lane_runs(
    conn: &Connection,
    repo: &str,
    lane: &str,
    since: i64,
    path: &Path,
) -> Result<Vec<(i64, i64, i64)>> {
    let what = || format!("reading the app builds in {}", path.display());
    let mut statement = conn
        .prepare(
            "SELECT r.started_at, r.wait_ms / 1000,
                    COALESCE((SELECT SUM(s.wall_ms) FROM app_build_steps s
                              WHERE s.run_id = r.id), 0) / 1000
             FROM app_build_runs r
             WHERE r.repo = ?1 AND r.lane = ?2 AND r.started_at >= ?3",
        )
        .context(what)?;
    let rows = statement
        .query_map(params![repo, lane, since], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .context(what)?;
    rows.map(|row| row.context(what)).collect()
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
            Kind::AppBuildQueue,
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

/// One step's figures in one repo and lane.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepStats {
    /// As the dashboard words it: `macos`, `Foo` for the test class `Foo`,
    /// `mac.welcome.*` for the shot prefix `mac.welcome.`.
    pub name: String,
    pub kind: StepKind,
    /// Passing runs in the window.
    pub ran: u32,
    pub median_ms: u64,
    pub slowest_ms: u64,
    /// The time the step took in all: its runs times its median.
    pub total_ms: u64,
}

/// One app build lane's figures in one repo.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaneStats {
    /// The app's name.
    pub lane: String,
    /// Runs in the window, whether they passed or not.
    pub runs: u32,
    /// The median time a run waited in the lane's queue.
    pub median_wait_ms: u64,
    /// The latest `WAITS_SHOWN` runs' waits, oldest first.
    pub waits_ms: Vec<u64>,
    /// The steps that passed, the one that took the most time in all first.
    pub steps: Vec<StepStats>,
}

/// One repo's figures over the window.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoStats {
    pub repo: String,
    /// The lanes with a run in the window, mac first.
    pub lanes: Vec<LaneStats>,
}

/// How the dashboard words a step recorded under <name>.
fn step_word(name: &str, kind: StepKind) -> String {
    let (pick, star) = match kind {
        StepKind::Step => return name.to_string(),
        StepKind::Test => (PickKind::Class, ""),
        StepKind::Shots => (PickKind::Shots, "*"),
    };
    let bare = pick.argument_of_step(name).unwrap_or(name);
    bare.split(' ')
        .map(|word| {
            if star.is_empty() || !word.ends_with('.') {
                word.to_string()
            } else {
                format!("{word}{star}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// For each checkout that ran a <lane> build, the time its latest run in the
/// database at <path> ended: the end of its last step, or the end of its wait
/// when it ran none (seconds since 1970). The records outlive a checkout that
/// builds removed. Empty when nothing was recorded.
pub fn last_ends(path: &Path, lane: Lane) -> Result<Vec<(String, i64)>> {
    let Some(conn) = crate::db::open_reader(path)? else {
        return Ok(Vec::new());
    };
    let what = || format!("reading {}", path.display());
    let mut statement = conn
        .prepare(&format!(
            "SELECT r.checkout, MAX({RUN_END}) FROM app_build_runs r WHERE r.lane = ?1 GROUP BY r.checkout"
        ))
        .context(what)?;
    let rows = statement
        .query_map([lane.word()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .context(what)?;
    rows.map(|row| row.context(what)).collect()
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

/// The figures of each repo of <repos> with a run since <since> (seconds
/// since 1970) in any of its databases, the paths given with it; the repos
/// keep their order, and one with no such run is left out.
pub fn stats(repos: &[RepoDatabases], since: i64) -> Result<Vec<RepoStats>> {
    let mut found = Vec::new();
    for RepoDatabases { repo, paths } in repos {
        let mut open = Vec::new();
        for path in paths {
            if let Some(conn) = crate::db::open_reader(path)? {
                open.push((conn, path.as_path()));
            }
        }
        let stats = repo_stats(&open, repo, since)?;
        if !stats.lanes.is_empty() {
            found.push(stats);
        }
    }
    Ok(found)
}

/// A repo and the databases that record its app builds: the store of each
/// project that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoDatabases {
    pub repo: String,
    pub paths: Vec<std::path::PathBuf>,
}

/// The rows <sql> selects with <params> from each of <open>, together.
fn rows_of_each<T>(
    open: &[(crate::db::Held, &Path)],
    sql: &str,
    params: impl rusqlite::Params + Copy,
    row: impl Fn(&rusqlite::Row) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut rows = Vec::new();
    for (conn, path) in open {
        let what = || format!("reading {}", path.display());
        let mut statement = conn.prepare(sql).context(what)?;
        for found in statement.query_map(params, &row).context(what)? {
            rows.push(found.context(what)?);
        }
    }
    Ok(rows)
}

fn repo_stats(open: &[(crate::db::Held, &Path)], repo: &str, since: i64) -> Result<RepoStats> {
    let mut words: Vec<String> = rows_of_each(
        open,
        "SELECT DISTINCT lane FROM app_build_runs WHERE repo = ?1",
        [repo],
        |row| row.get(0),
    )?;
    words.sort_by(|a, b| Lane::word_order(a).cmp(&Lane::word_order(b)));
    words.dedup();
    let mut lanes = Vec::new();
    for lane in &words {
        let mut runs: Vec<(i64, u64)> = rows_of_each(
            open,
            "SELECT started_at, wait_ms FROM app_build_runs
             WHERE repo = ?1 AND lane = ?2 AND started_at >= ?3
             ORDER BY started_at, id",
            params![repo, lane, since],
            |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)),
        )?;
        if runs.is_empty() {
            continue;
        }
        // Oldest first.
        runs.sort_by_key(|(started_at, _)| *started_at);
        let waits: Vec<u64> = runs.into_iter().map(|(_, wait)| wait).collect();
        // Each step's passing wall times.
        let mut rows: Vec<(String, String, u64)> = rows_of_each(
            open,
            "SELECT s.name, s.kind, s.wall_ms
             FROM app_build_steps s JOIN app_build_runs r ON r.id = s.run_id
             WHERE r.repo = ?1 AND r.lane = ?2 AND s.started_at >= ?3 AND s.result = 'passed'",
            params![repo, lane, since],
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? as u64)),
        )?;
        rows.sort();
        let mut groups: Vec<(String, String, Vec<u64>)> = Vec::new();
        for (name, kind, wall) in rows {
            match groups.last_mut() {
                Some((n, k, times)) if *n == name && *k == kind => times.push(wall),
                _ => groups.push((name, kind, vec![wall])),
            }
        }
        let mut steps: Vec<StepStats> = groups
            .into_iter()
            .map(|(name, kind, mut times)| -> Result<StepStats> {
                let Some(kind) = StepKind::from_word(&kind) else {
                    fail!("a step {name} of {repo} is of kind {kind:?}");
                };
                let ran = times.len() as u32;
                let slowest_ms = times.iter().copied().max().unwrap_or(0);
                let median_ms = median_of(&mut times);
                Ok(StepStats {
                    name: step_word(&name, kind),
                    kind,
                    ran,
                    median_ms,
                    slowest_ms,
                    total_ms: u64::from(ran) * median_ms,
                })
            })
            .collect::<Result<_>>()?;
        steps.sort_by(|a, b| b.total_ms.cmp(&a.total_ms).then(a.name.cmp(&b.name)));
        let runs = waits.len() as u32;
        let mut sorted = waits.clone();
        lanes.push(LaneStats {
            lane: lane.clone(),
            runs,
            median_wait_ms: median_of(&mut sorted),
            waits_ms: waits[waits.len().saturating_sub(WAITS_SHOWN)..].to_vec(),
            steps,
        });
    }
    Ok(RepoStats {
        repo: repo.to_string(),
        lanes,
    })
}

/// What the dashboard's page reads of the app builds' timing: the window and
/// each repo's figures, or why the database can't be read.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum AppBuilds {
    Failed {
        error: String,
    },
    Read {
        window_seconds: i64,
        repos: Vec<RepoStats>,
    },
}

/// The dashboard's app builds figures for the repos <repos> of one project,
/// over the `WINDOW_SECONDS` before <now>.
pub fn dashboard_figures(repos: &[RepoDatabases], now: i64) -> AppBuilds {
    match stats(repos, now - WINDOW_SECONDS) {
        Err(error) => AppBuilds::Failed {
            error: error.text(),
        },
        Ok(repos) => AppBuilds::Read {
            window_seconds: WINDOW_SECONDS,
            repos,
        },
    }
}

impl serde::Serialize for StepKind {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.word())
    }
}

impl<'de> serde::Deserialize<'de> for StepKind {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<StepKind, D::Error> {
        let word = <String as serde::Deserialize>::deserialize(deserializer)?;
        StepKind::from_word(&word)
            .ok_or_else(|| serde::de::Error::custom(format!("no step kind {word:?}")))
    }
}

/// `read_run` for a run of an app named for its platform.
#[cfg(test)]
pub fn read_named_run(path: &Path) -> Result<RunRecord> {
    read_run(path, |_, word| {
        Ok(Lane::named_for(word).expect("a platform's app"))
    })
}

/// A lane's run of `builds app-build` that started at or after a moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRow {
    pub started_at: i64,
    pub repo: String,
    pub lane: String,
    /// Seconds in the lane's queue.
    pub waited: i64,
    pub failed: bool,
    /// The first step that failed and the first line of what it printed.
    pub failure: Option<(String, String)>,
}

/// The runs of every repo that started at or after <since>, oldest first. A
/// run a stop signal ended is left out.
pub fn runs_since(conn: &Connection, since: i64, path: &Path) -> Result<Vec<RunRow>> {
    let what = || format!("reading the app builds in {}", path.display());
    let mut statement = conn
        .prepare(
            "SELECT r.started_at, r.repo, r.lane, r.wait_ms / 1000, r.outcome, \
                    (SELECT s.name || char(10) || COALESCE(f.excerpt, '') \
                     FROM app_build_steps s \
                     JOIN app_build_step_failure f ON f.run_id = s.run_id AND f.position = s.position \
                     WHERE s.run_id = r.id ORDER BY s.position LIMIT 1) \
             FROM app_build_runs r WHERE r.started_at >= ?1 AND r.outcome <> 'stopped' \
             ORDER BY r.started_at, r.id",
        )
        .context(what)?;
    let rows = statement
        .query_map([since], |row| {
            let failure: Option<String> = row.get(5)?;
            Ok(RunRow {
                started_at: row.get(0)?,
                repo: row.get(1)?,
                lane: row.get(2)?,
                waited: row.get(3)?,
                failed: row.get::<_, String>(4)? == "failed",
                failure: failure.map(|text| {
                    let (step, excerpt) = text.split_once('\n').unwrap_or((&text, ""));
                    (
                        step.to_string(),
                        excerpt.lines().next().unwrap_or("").to_string(),
                    )
                }),
            })
        })
        .context(what)?;
    rows.map(|row| row.context(what)).collect()
}

#[cfg(test)]
#[path = "app_timing_tests.rs"]
mod tests;
