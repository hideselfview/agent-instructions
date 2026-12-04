//! The memory that each job and each warm thing books on its host
//! (reservations.rs), from what builds measured them to use: each app build
//! step's record (app_build_step_usage.sql), in every project's store.
//!
//! A step of an app build books the most memory its own processes used in
//! its last `RECENT` measured runs of its repo and lane: the step's peak
//! less the peaks of the simulator device and the Gradle daemons it used,
//! which book theirs as warm things. On each host a simulator device books
//! the most a device used while a step ran in it, and while no step runs in
//! it the most a booted device used before a step began; the Gradle and
//! Kotlin daemons book the most they used together while a step ran. Each reads the last `RECENT`
//! measured steps on the host that used the thing.
//!
//! A job builds has no record of books the size measured by hand on
//! 2026-12-03 (`Default`): a Rust test build peaked at 4.2 GB, an iOS compile
//! at 2 GB, one booted iOS 27 simulator device at about 10 GB while it runs
//! and 5 GB once macOS compresses it idle, and a Gradle daemon at about 3 GB.
//! A `builds cargo` run has no record, and books that size always.

use std::path::PathBuf;

use crate::fail::Result;
use crate::places::Places;
use crate::reservations::Job;

const MIB: u64 = 1 << 20;

/// How many of the latest measured steps a booking reads.
const RECENT: i64 = 20;

/// The memory a job of <job> books when builds has no record of it.
pub fn by_hand(job: Job) -> u64 {
    match job {
        Job::Cargo => 4_200 * MIB,
        Job::Xcodebuild | Job::Gradle | Job::Simulator => 2_000 * MIB,
    }
}

/// The memory each warm thing of a host books.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Warm {
    /// A simulator device a job runs in.
    pub device_running: u64,
    /// A booted simulator device no job runs in.
    pub device_idle: u64,
    /// The Gradle daemons of builds, while they run.
    pub gradle: u64,
}

impl Default for Warm {
    /// The sizes measured by hand.
    fn default() -> Warm {
        Warm {
            device_running: 10_000 * MIB,
            device_idle: 5_000 * MIB,
            gradle: 3_000 * MIB,
        }
    }
}

/// The databases of every project's store that exist.
fn stores(places: &Places) -> Result<Vec<PathBuf>> {
    Ok(crate::lists::store::database_paths(places)?
        .into_iter()
        .filter(|path| path.is_file())
        .collect())
}

/// The rows that <query> returns from every store, with <params>, each with
/// its time first; the latest `RECENT` of all.
fn latest<T>(
    places: &Places,
    query: &str,
    params: &[&dyn rusqlite::ToSql],
    row: impl Fn(&rusqlite::Row) -> rusqlite::Result<(i64, T)>,
) -> Result<Vec<T>> {
    use crate::db::Sql;
    let mut found: Vec<(i64, T)> = Vec::new();
    for path in stores(places)? {
        let Some(db) = crate::db::open_reader(&path)? else {
            continue;
        };
        let rows: Vec<(i64, T)> = db
            .prepare(query)
            .sql()?
            .query_map(params, &row)
            .sql()?
            .collect::<std::result::Result<_, _>>()
            .sql()?;
        found.extend(rows);
    }
    found.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    found.truncate(RECENT as usize);
    Ok(found.into_iter().map(|(_, value)| value).collect())
}

/// The memory the step <step> of <repo>'s <lane> lane books as a job of
/// <job>: the most its own processes used in its latest measured runs, or
/// `by_hand` when it has none.
pub fn step(places: &Places, repo: &str, lane: &str, step: &str, job: Job) -> Result<u64> {
    let own = latest(
        places,
        &format!(
            "SELECT r.started_at, u.peak_bytes, u.device_peak_bytes, u.gradle_peak_bytes
             FROM app_build_step_usage u
             JOIN app_build_steps s ON s.run_id = u.run_id AND s.position = u.position
             JOIN app_build_runs r ON r.id = u.run_id
             WHERE r.repo = ?1 AND r.lane = ?2 AND s.name = ?3
             ORDER BY r.started_at DESC LIMIT {RECENT}"
        ),
        &[&repo, &lane, &step],
        |row| {
            let peak: i64 = row.get(1)?;
            let device: Option<i64> = row.get(2)?;
            let gradle: Option<i64> = row.get(3)?;
            let own = peak - device.unwrap_or(0) - gradle.unwrap_or(0);
            Ok((row.get(0)?, own.max(0) as u64))
        },
    )?;
    Ok(own.into_iter().max().unwrap_or_else(|| by_hand(job)))
}

/// The most cores the step <step> of <repo>'s <lane> lane kept busy in its
/// latest measured runs: its CPU time over its time, rounded up. None when it
/// has no measured run.
pub fn busy_cores(places: &Places, repo: &str, lane: &str, step: &str) -> Result<Option<u32>> {
    let busy = latest(
        places,
        &format!(
            "SELECT r.started_at, u.cpu_ms, s.wall_ms
             FROM app_build_step_usage u
             JOIN app_build_steps s ON s.run_id = u.run_id AND s.position = u.position
             JOIN app_build_runs r ON r.id = u.run_id
             WHERE r.repo = ?1 AND r.lane = ?2 AND s.name = ?3 AND s.wall_ms > 0
             ORDER BY r.started_at DESC LIMIT {RECENT}"
        ),
        &[&repo, &lane, &step],
        |row| {
            let cpu: i64 = row.get(1)?;
            let wall: i64 = row.get(2)?;
            Ok((
                row.get(0)?,
                (cpu.max(0) as u64).div_ceil(wall as u64) as u32,
            ))
        },
    )?;
    Ok(busy.into_iter().max())
}

/// The memory each warm thing of <host> books: the most each used in the
/// latest measured steps on the host that used it, or its `Default` size
/// when no step measured it there.
pub fn warm(places: &Places, host: &str) -> Result<Warm> {
    let read = |column: &str| -> Result<Option<u64>> {
        let sizes = latest(
            places,
            &format!(
                "SELECT r.started_at, u.{column}
                 FROM app_build_step_usage u
                 JOIN app_build_runs r ON r.id = u.run_id
                 WHERE u.host = ?1 AND u.{column} IS NOT NULL
                 ORDER BY r.started_at DESC LIMIT {RECENT}"
            ),
            &[&host],
            |row| Ok((row.get(0)?, row.get::<_, i64>(1)?.max(0) as u64)),
        )?;
        Ok(sizes.into_iter().max())
    };
    let hand = Warm::default();
    Ok(Warm {
        device_running: read("device_peak_bytes")?.unwrap_or(hand.device_running),
        device_idle: read("device_idle_bytes")?.unwrap_or(hand.device_idle),
        gradle: read("gradle_peak_bytes")?.unwrap_or(hand.gradle),
    })
}

#[cfg(test)]
#[path = "bookings_tests.rs"]
mod tests;
