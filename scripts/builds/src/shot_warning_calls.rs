//! `builds shots warning-call` and `warning-calls`: what agents say of the
//! shot warnings that fail their runs.
//!
//! A branch's shots run fails on a warning its base's run lacks. The agent
//! whose run failed records for the scene and kind of warning whether the
//! difference is real, so the checker should call it a finding, or noise, so
//! the checker should not warn of it. Each call keeps the run's records of
//! those warnings in the store of its project (shot_warning_calls.sql), and
//! `warning-calls` lists the calls of every project, from which the checker's
//! warning rules are tuned. A call changes no run's verdict.
//!
//! The table is this file's: no other code writes it.

use rusqlite::{Connection, params};
use serde_json::Value;

use crate::args::Args;
use crate::db::Sql;
use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::lists::Stamp;
use crate::lists::store::Store;
use crate::output::note;
use crate::places::Places;
use crate::shots_cache;
use crate::tool::Tool;

/// Whether a kind of warning is a difference that matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// A real difference: the checker should call it a finding.
    Real,
    /// No difference that matters: the checker should not warn of it.
    Noise,
}

impl Verdict {
    fn parse(word: &str) -> Option<Verdict> {
        [Verdict::Real, Verdict::Noise]
            .into_iter()
            .find(|verdict| verdict.word() == word)
    }

    fn word(self) -> &'static str {
        match self {
            Verdict::Real => "real",
            Verdict::Noise => "noise",
        }
    }
}

/// The new warnings of one kind in one scene of a run.
#[derive(Clone, Debug, PartialEq)]
pub struct Warned {
    pub repo: String,
    pub commit: String,
    pub scene: String,
    pub kind: String,
    /// The comparison version of the checker that warned.
    pub comparison: String,
    /// The run's records of the warnings, as findings.json holds them.
    pub warnings: Vec<Value>,
}

/// A recorded call.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub warned: Warned,
    pub verdict: Verdict,
    pub at: i64,
    pub by: String,
    pub why: String,
}

/// The new warnings of <kind> in <scene> that the newest cached run of
/// <commit> that has any holds, among the runs of this builds' shots program
/// that cover the scene. Fails, naming the new warnings those runs hold of
/// the scene, when none does.
pub fn warned(
    places: &Places,
    (repo, commit): (&str, &str),
    lane: Lane,
    scene: &str,
    kind: &str,
) -> Result<Warned> {
    let versions = crate::shots_program::versions(lane.platform());
    let _reading = shots_cache::writing(places)?;
    let mut runs = Vec::new();
    for key in shots_cache::covering_keys(
        places,
        repo,
        commit,
        lane,
        shots_cache::Made::Anywhere,
        scene,
        versions,
    )? {
        if let Some(run) = shots_cache::lookup(places, &key)?
            && run.findings_json().is_file()
        {
            runs.push(run);
        }
    }
    runs.sort_by_key(|run| std::cmp::Reverse(run.recorded_at()));
    let mut kinds = std::collections::BTreeSet::new();
    for run in runs {
        let path = run.findings_json();
        let text =
            std::fs::read_to_string(&path).context(|| format!("reading {}", path.display()))?;
        let file: Value =
            serde_json::from_str(&text).context(|| format!("reading {}", path.display()))?;
        let Some(records) = file["findings"].as_array() else {
            fail!("{} holds no list `findings`", path.display());
        };
        let new = records
            .iter()
            .filter(|record| record["scene"] == scene && record["new"] == true);
        kinds.extend(
            new.clone()
                .filter_map(|record| record["kind"].as_str())
                .map(str::to_string),
        );
        let warnings: Vec<Value> = new
            .filter(|record| record["kind"] == kind)
            .cloned()
            .collect();
        if !warnings.is_empty() {
            return Ok(Warned {
                repo: repo.to_string(),
                commit: commit.to_string(),
                scene: scene.to_string(),
                kind: kind.to_string(),
                comparison: versions.comparison.clone(),
                warnings,
            });
        }
    }
    let found = if kinds.is_empty() {
        "they hold no new warning of the scene".to_string()
    } else {
        format!(
            "their new warnings of the scene are of the kinds {}",
            kinds.into_iter().collect::<Vec<_>>().join(", ")
        )
    };
    fail!(
        "no cached run of {repo} at {commit} that covers {scene} has a new {kind} warning of it; {found}"
    )
}

/// Records <verdict> on <warned>, from the writer of <stamp>, for <why>.
pub fn record(
    db: &Connection,
    warned: &Warned,
    verdict: Verdict,
    why: &str,
    stamp: &Stamp,
) -> Result<()> {
    db.execute(
        "INSERT INTO shot_warning_call (repo, commit_id, scene, kind, verdict, comparison, warnings, at, by, why) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            warned.repo,
            warned.commit,
            warned.scene,
            warned.kind,
            verdict.word(),
            warned.comparison,
            Value::from(warned.warnings.clone()).to_string(),
            stamp.at,
            stamp.by,
            why
        ],
    )
    .sql()?;
    Ok(())
}

/// The calls recorded in <db>.
pub fn calls(db: &Connection) -> Result<Vec<Call>> {
    let mut statement = db
        .prepare(
            "SELECT repo, commit_id, scene, kind, comparison, warnings, verdict, at, by, why
             FROM shot_warning_call ORDER BY id",
        )
        .sql()?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                [
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ],
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
            ))
        })
        .sql()?;
    rows.map(|row| {
        let ([repo, commit, scene, kind, comparison, warnings, verdict], at, by, why) =
            row.sql()?;
        let Some(verdict) = Verdict::parse(&verdict) else {
            fail!("a call on a shot warning says {verdict:?}, which is no verdict");
        };
        let warnings = serde_json::from_str(&warnings)
            .context(|| format!("reading the warnings of a call on {scene}"))?;
        Ok(Call {
            warned: Warned {
                repo,
                commit,
                scene,
                kind,
                comparison,
                warnings,
            },
            verdict,
            at,
            by,
            why,
        })
    })
    .collect()
}

/// <calls> as `warning-calls` prints them: oldest first, each with the
/// comparison version that warned and the sentences of its warnings, then a
/// count of each kind's verdicts.
pub fn text(mut calls: Vec<Call>) -> Result<String> {
    calls.sort_by_key(|call| call.at);
    let mut out = String::new();
    let mut counts: std::collections::BTreeMap<String, [usize; 2]> = Default::default();
    for call in &calls {
        let warned = &call.warned;
        out.push_str(&format!(
            "{} {} {} {} {} {} (comparison version {}), by {}: {}\n",
            crate::text::local_minute(call.at),
            call.verdict.word(),
            warned.kind,
            warned.repo,
            crate::shots_compare_again::short(&warned.commit),
            warned.scene,
            crate::shots_compare_again::short(&warned.comparison),
            call.by,
            call.why
        ));
        for record in &warned.warnings {
            let Some(sentence) = record["sentence"].as_str() else {
                fail!("a warning of {} has no sentence: {record}", warned.scene);
            };
            out.push_str(&format!("    {sentence}\n"));
        }
        counts.entry(warned.kind.clone()).or_default()
            [usize::from(call.verdict == Verdict::Noise)] += 1;
    }
    for (kind, [real, noise]) in counts {
        out.push_str(&format!("{kind}: {real} real, {noise} noise\n"));
    }
    if calls.is_empty() {
        out.push_str("no calls on shot warnings are recorded\n");
    }
    Ok(out)
}

/// `builds shots warning-call`.
pub fn cmd_call(tool: &Tool, args: &Args) -> Result<()> {
    let [repo, git_ref, scene, kind, verdict] = args.exactly(5)? else {
        unreachable!("exactly five")
    };
    let Some(verdict) = Verdict::parse(verdict) else {
        fail!("{verdict} is neither real nor noise");
    };
    let why = args.why()?;
    let store = Store::resolve(&tool.places, args, &tool.dir)?;
    let stamp = Stamp::resolve(tool.now, args, &tool.dir)?;
    let app = scene.split('.').next().expect("a split has a first part");
    let lane = crate::repo_lanes::parse(&tool.places, repo, app)?;
    let commit = crate::shot_findings::commit_of(&tool.places, repo, git_ref)?;
    let warned = warned(&tool.places, (repo, &commit), lane, scene, kind)?;
    store.write(&stamp, &format!("call {kind} of {scene}"), |db| {
        record(db, &warned, verdict, why, &stamp)
    })?;
    note(format!(
        "recorded the {kind} warning of {scene} as {}. The run's verdict stays as it was.",
        verdict.word()
    ));
    Ok(())
}

/// `builds shots warning-calls`: the calls of every project's store.
pub fn cmd_calls(places: &Places, args: &Args) -> Result<()> {
    args.exactly(0)?;
    let mut all = Vec::new();
    for path in crate::lists::store::database_paths(places)? {
        if let Some(db) = crate::db::open_reader(&path)? {
            all.extend(calls(&db)?);
        }
    }
    crate::output::answer(text(all)?);
    Ok(())
}

#[cfg(test)]
#[path = "shot_warning_calls_tests.rs"]
mod tests;
