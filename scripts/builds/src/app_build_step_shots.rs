//! What each shots step of an app build said of the saved base run and the
//! saved pictures it used (app_build_step_shots.sql): whether the run of the
//! merge base that the step compares with was already saved, and how many of
//! its screenshots came from the picture folder and how many it shot. `builds
//! health` shows the rates (shots_hits.rs).
//!
//! app_build.rs reads each line of a shots step's output as it passes through
//! (`ReusedRead`) and builds each step's `ShotsUse`; app_timing.rs calls
//! `record` in the transaction that writes the run.

#[cfg(test)]
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[cfg(test)]
use rusqlite::Connection;
use rusqlite::{Transaction, params};

use crate::app_timing::StepRecord;
use crate::db::Sql;
use crate::fail;
use crate::fail::Result;
use crate::lock::EachLine;
use crate::shots_cache::MissCause;

/// Whether the run of the merge base that a shots step compares with was
/// there for the build to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseRun {
    /// The commit is on origin/main, or the step's prefix starts no shot
    /// declared at the merge base: the step compares with nothing.
    NotNeeded,
    /// The run was saved when the build looked for it.
    Saved,
    /// The run was missing, so the build made it in its own turn, or waited
    /// for the build that was making it.
    Built(MissCause),
}

impl BaseRun {
    pub fn word(self) -> &'static str {
        match self {
            BaseRun::NotNeeded => "not needed",
            BaseRun::Saved => "saved",
            BaseRun::Built(_) => "built",
        }
    }

    /// The base run a stored <word> says, with <miss> the stored cause of a
    /// built one, which every built step has.
    #[cfg(test)]
    pub fn from_word(word: &str, miss: Option<MissCause>) -> Result<BaseRun> {
        Ok(match word {
            "not needed" => BaseRun::NotNeeded,
            "saved" => BaseRun::Saved,
            "built" => match miss {
                Some(cause) => BaseRun::Built(cause),
                None => fail!("a built shots step has no stored cause for the miss"),
            },
            other => fail!("a shots step's base run is {other:?}"),
        })
    }
}

/// The screenshots of a finished shots step: those taken from the picture
/// folder and those shot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pictures {
    pub reused: u64,
    pub captured: u64,
}

impl Pictures {
    /// What a finished step took: <reused> screenshots from the picture
    /// folder, or, when it took none from it, all <scenes> it takes shot
    /// again. The checker takes either every selected shot from the folder
    /// or shoots every one, so the two never mix. None when <scenes> is None:
    /// the step's command counts no scenes.
    pub fn of(scenes: Option<usize>, reused: u64) -> Option<Pictures> {
        let scenes = scenes? as u64;
        Some(if reused > 0 {
            Pictures {
                reused,
                captured: 0,
            }
        } else {
            Pictures {
                reused: 0,
                captured: scenes,
            }
        })
    }
}

/// What a shots step used. `pictures` is None for a step that ended before
/// its run finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotsUse {
    /// The host software that drew the step's shots (app_platform.rs).
    pub environment: String,
    pub base_run: BaseRun,
    pub pictures: Option<Pictures>,
}

impl ShotsUse {
    /// The use a stored row says: the row's environment, base run word and
    /// counts.
    #[cfg(test)]
    pub fn stored(
        environment: String,
        base_run: &str,
        miss: Option<&str>,
        reused: Option<i64>,
        captured: Option<i64>,
    ) -> Result<ShotsUse> {
        Ok(ShotsUse {
            environment,
            base_run: BaseRun::from_word(base_run, miss.map(MissCause::from_word).transpose()?)?,
            pictures: match reused.zip(captured) {
                Some((reused, captured)) => Some(Pictures {
                    reused: u64::try_from(reused).map_err(|_| {
                        fail::Fail::Message(format!("a stored count of reused shots is {reused}"))
                    })?,
                    captured: u64::try_from(captured).map_err(|_| {
                        fail::Fail::Message(format!(
                            "a stored count of shot screenshots is {captured}"
                        ))
                    })?,
                }),
                None => None,
            },
        })
    }
}

/// The line the shots checker prints when a run takes every selected shot of
/// a platform from the picture folder, in two parts around the shot count
/// and the platform: `builds shots: took the 12 mac shots of app tree <tree>
/// from the picture folder; capturing none` (scripts/shots/src/lib.rs
/// `capture`).
const REUSED_START: &str = "builds shots: took the ";
const REUSED_END: &str = " from the picture folder; capturing none";

/// The count of screenshots <line> says the checker took from the picture
/// folder; None for any other line, and an error for a line with the
/// checker's words around a count that is no number.
pub fn reused_in(line: &str) -> Option<std::result::Result<u64, String>> {
    let (_, rest) = line.split_once(REUSED_START)?;
    if !rest.contains(REUSED_END) {
        return None;
    }
    let count = rest.split(' ').next().unwrap_or_default();
    Some(
        count
            .parse()
            .map_err(|_| format!("the shots checker said it took {count:?} shots from the picture folder, which is no count: {line}")),
    )
}

/// Reads each line of a shots step's output, from both streams, and adds up
/// the screenshots it says the checker took from the picture folder. Clones
/// share the count.
#[derive(Clone)]
pub struct ReusedRead(Arc<Mutex<std::result::Result<u64, String>>>);

impl Default for ReusedRead {
    fn default() -> Self {
        ReusedRead(Arc::new(Mutex::new(Ok(0))))
    }
}

impl ReusedRead {
    /// Reads one line, without its newline.
    pub fn line(&self, text: &str) {
        let Some(count) = reused_in(text) else {
            return;
        };
        let mut total = self.0.lock().expect("no panic holding it");
        *total = match (&*total, count) {
            (Ok(so_far), Ok(count)) => Ok(so_far + count),
            (Err(first), _) => Err(first.clone()),
            (_, Err(why)) => Err(why),
        };
    }

    /// The reader a run gives each line of the step's output to.
    pub fn each_line(&self) -> EachLine {
        let read = self.clone();
        Arc::new(move |text: &str| read.line(text))
    }

    /// The screenshots read so far, or why a line's count was no number.
    pub fn reused(&self) -> std::result::Result<u64, String> {
        self.0.lock().expect("no panic holding it").clone()
    }
}

/// Writes what each shots step of <steps> used, as the steps of run
/// <run_id>, by their position.
pub fn record(tx: &Transaction, run_id: i64, steps: &[StepRecord]) -> Result<()> {
    let mut insert = tx
        .prepare(
            "INSERT INTO app_build_step_shots (run_id, position, environment, base_run, reused, captured) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .sql()?;
    for (position, step) in steps.iter().enumerate() {
        let Some(used) = &step.shots else {
            continue;
        };
        let count = |count: u64| {
            i64::try_from(count).map_err(|_| {
                fail::Fail::Message(format!("{count} screenshots are too many to store"))
            })
        };
        let pictures = used
            .pictures
            .map(|p| Ok::<_, fail::Fail>((count(p.reused)?, count(p.captured)?)))
            .transpose()?;
        insert
            .execute(params![
                run_id,
                position as i64,
                used.environment,
                used.base_run.word(),
                pictures.map(|(reused, _)| reused),
                pictures.map(|(_, captured)| captured),
            ])
            .sql()?;
        if let BaseRun::Built(cause) = used.base_run {
            crate::app_build_base_misses::record(tx, run_id, position as i64, cause)?;
        }
    }
    Ok(())
}

/// A stored row: position, environment, base run, the cause of a miss,
/// reused and captured.
#[cfg(test)]
type StoredUse = (
    u32,
    String,
    String,
    Option<String>,
    Option<i64>,
    Option<i64>,
);

/// What each shots step of run <run_id> used, by its position, when builds
/// kept it.
#[cfg(test)]
pub fn read(db: &Connection, run_id: i64) -> Result<HashMap<u32, ShotsUse>> {
    let rows: Vec<StoredUse> = db
        .prepare(
            "SELECT s.position, s.environment, s.base_run, m.cause, s.reused, s.captured
             FROM app_build_step_shots s
             LEFT JOIN app_build_base_misses m ON m.run_id = s.run_id AND m.position = s.position
             WHERE s.run_id = ?1",
        )
        .sql()?
        .query_map([run_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    rows.into_iter()
        .map(
            |(position, environment, base_run, miss, reused, captured)| {
                Ok((
                    position,
                    ShotsUse::stored(environment, &base_run, miss.as_deref(), reused, captured)?,
                ))
            },
        )
        .collect()
}

#[cfg(test)]
#[path = "app_build_step_shots_tests.rs"]
mod tests;
