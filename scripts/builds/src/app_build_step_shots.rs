//! What each shots step of an app build said of the saved base run and the
//! saved pictures it used (app_build_step_shots.sql): whether the run of the
//! merge base that the step compares with was already saved, and how many of
//! its screenshots came from the picture folder and how many it shot. shots_hits.rs reads the rates.
//!
//! No app build runs now: the readers stay until the tables go, and only tests
//! write the rows, as the readers' fixtures.

#[cfg(test)]
use std::collections::HashMap;

#[cfg(test)]
use rusqlite::Connection;
#[cfg(test)]
use rusqlite::{Transaction, params};

#[cfg(test)]
use crate::app_timing::StepRecord;
#[cfg(test)]
use crate::db::Sql;
#[cfg(test)]
use crate::fail;
#[cfg(test)]
use crate::fail::Result;
#[cfg(test)]
use crate::shots_cache::MissCause;

/// Whether the run of the merge base that a shots step compares with was
/// there for the build to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(test)]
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

#[cfg(test)]
impl BaseRun {
    #[cfg(test)]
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
#[cfg(test)]
pub struct Pictures {
    pub reused: u64,
    pub captured: u64,
}

#[cfg(test)]
impl Pictures {
    /// What a finished step took: <reused> screenshots from the picture
    /// folder, or, when it took none from it, all <scenes> it takes shot
    /// again. The checker takes either every selected shot from the folder
    /// or shoots every one, so the two never mix. None when <scenes> is None:
    /// the step's command counts no scenes.
    #[cfg(test)]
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
#[cfg(test)]
pub struct ShotsUse {
    /// The host software that drew the step's shots (shots_environment.rs).
    pub environment: String,
    pub base_run: BaseRun,
    pub pictures: Option<Pictures>,
}

#[cfg(test)]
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

/// Writes what each shots step of <steps> used, as the steps of run
/// <run_id>, by their position.
#[cfg(test)]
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
