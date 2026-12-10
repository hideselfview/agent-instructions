//! When the project's judge cannot work: it took a message and then settled
//! and answered nothing for much longer than a review's findings usually
//! take, as a session does that stopped at a usage-limit prompt or at any
//! other prompt that waits on the person. Its process still runs and its
//! inbox still takes messages, so only the findings that stay unsettled show
//! it. builds counts such a judge as none (`judge::reach`) and starts another,
//! which replaces it when it runs `builds judge listen`.
//!
//! The wait is counted from the latest of: the first message that told the
//! judge's session of a matter that still waits, the session's last `judge
//! listen`, and its last verdict. A judge that works through a long queue
//! gives a verdict now and then, so each one starts the wait again. builds
//! records each verdict by the session that gave it (judge_stall.sql).

use rusqlite::{Connection, OptionalExtension, params};

use crate::ack::agent::Caller;
use crate::db::Sql;
use crate::fail::Result;
use crate::listener::{self, Role};
use crate::review::judge::Judge;
use crate::review::judge_told;

/// A judge cannot work once it has given no verdict for this many times the
/// usual review turnaround.
const TURNAROUNDS: i64 = 10;

/// The shortest wait after which a judge cannot work: the usual turnaround is
/// a minute or two, and one finding can take the judge much longer than that
/// to read. builds calls other work stuck after the same time.
const SHORTEST: i64 = 30 * 60;

/// How long the project's judge has given no verdict, when that shows it
/// cannot work.
pub struct Stall {
    /// The judge's name.
    pub by: String,
    /// Seconds it has given no verdict on what it was told.
    waited: i64,
    /// The median seconds from a review run to its last settle.
    usual: Option<i64>,
}

impl Stall {
    /// Why builds counts the judge as unable to work, after the judge's name.
    pub fn cause(&self) -> String {
        format!(
            "builds told it of findings that still wait, and it has settled and answered nothing for {} (usual review turnaround: {})",
            crate::text::duration(self.waited),
            usual_time(self.usual)
        )
    }
}

/// A usual time in words.
fn usual_time(usual: Option<i64>) -> String {
    usual.map_or("none recorded yet".to_string(), crate::text::duration)
}

/// The usual review turnaround of <db>'s project at <now>: the median seconds
/// from a review run to its last settle over the last `FLOW_DAYS` days; None
/// when it records none.
fn usual_turnaround(db: &Connection, now: i64) -> Result<Option<i64>> {
    let since = now - crate::lists::derive::FLOW_DAYS as i64 * crate::text::DAY;
    let mut times: Vec<u64> = crate::review::record::turnarounds_since(db, since)?
        .iter()
        .map(|(_, secs)| u64::try_from(*secs).expect("a turnaround is not negative"))
        .collect();
    if times.is_empty() {
        return Ok(None);
    }
    Ok(Some(crate::percentile::median_of(&mut times) as i64))
}

/// The stall of <judge>, the project's registered judge, at <now>; None while
/// it can work.
pub fn stall(db: &Connection, judge: &Judge, now: i64) -> Result<Option<Stall>> {
    let Some(told) = judge_told::first_told(db, &judge.session)? else {
        return Ok(None);
    };
    let listened = listener::registered_at(db, Role::Judge)?;
    let verdict = last_verdict_at(db, &judge.session)?;
    let since = [listened, verdict]
        .into_iter()
        .flatten()
        .fold(told, i64::max);
    let usual = usual_turnaround(db, now)?;
    let limit = usual.map_or(SHORTEST, |usual| (usual * TURNAROUNDS).max(SHORTEST));
    Ok((now - since >= limit).then(|| Stall {
        by: judge.by.clone(),
        waited: now - since,
        usual,
    }))
}

/// Records that <caller>, the judge, gave a verdict at <at>, in the
/// transaction of the verdict. The person (no caller) is no judge.
pub fn record_verdict(db: &Connection, caller: Option<&Caller>, at: i64) -> Result<()> {
    let Some(caller) = caller else {
        return Ok(());
    };
    db.execute(
        "INSERT INTO review_judge_verdict (session, at) VALUES (?1, ?2) ON CONFLICT (session) DO UPDATE SET at = ?2",
        params![caller.session, at],
    )
    .sql()?;
    Ok(())
}

/// When session <session> last gave a verdict as the judge.
fn last_verdict_at(db: &Connection, session: &str) -> Result<Option<i64>> {
    db.query_row(
        "SELECT at FROM review_judge_verdict WHERE session = ?1",
        [session],
        |row| row.get(0),
    )
    .optional()
    .sql()
}
