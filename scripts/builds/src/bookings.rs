//! The cores and memory that each job and each warm thing books on its host
//! (reservations.rs), from what builds measured them to use: each app build
//! step's record (app_build_step_usage.sql), in every project's store.
//!
//! A step of an app build books the cores that the live rule's percentile
//! (reservations.rs `Rule::booking_percentile`) of the last `RECENT`
//! measured runs of its repo's steps that did its work kept busy at most
//! (`busy`), and a step whose work has no measured run books
//! its `.app-build` line's number. A `builds cargo` run books the same of the
//! last `RECENT` measured runs of its repo's cargo runs of its kind
//! (`cargo_busy`), and a run whose kind has none books its line's number; a
//! run with a `--cores` flag books the flag's.
//!
//! A step of an app build books the most memory its own processes used in
//! the last `RECENT` measured runs of its repo's steps that did its work
//! (app_timing.sql, `work`): the step's peak
//! less the peaks of the simulator device and the Gradle daemons it used,
//! which book theirs as warm things. On each host a simulator device books
//! the most a device used while a step ran in it, and the Gradle and Kotlin
//! daemons book the most they used together while a step ran. Each reads the
//! last `RECENT` measured steps on the host that used the thing. A device
//! that no step runs in books what its processes use now, which a job reads
//! each time it looks for room (reservations.rs `HostNow::idle_memory`).
//!
//! A job builds has no record of books the size measured by hand on
//! 2026-12-03 (`Default`): a Rust test build peaked at 4.2 GB, an iOS compile
//! at 2 GB, one booted iOS 27 simulator device at about 10 GB while it runs,
//! and a Gradle daemon at about 3 GB. A `builds cargo` run books its memory
//! that size always.

use std::path::PathBuf;

use crate::fail::Result;
use crate::places::Places;
use crate::reservations::Job;

const MIB: u64 = 1 << 20;

/// How many of the latest measured runs a booking reads.
pub const RECENT: usize = 20;

/// The memory a job of <job> books when builds has no record of it.
pub fn by_hand(job: Job) -> u64 {
    match job {
        Job::Cargo => 4_200 * MIB,
        Job::Xcodebuild | Job::Gradle | Job::Simulator => 2_000 * MIB,
        // A `builds run` job books what its caller or its measured runs say
        // (`run_use`), never a size measured by hand.
        Job::Run => unreachable!("no size measured by hand exists for a `builds run` job"),
        // It keeps the memory its reservation booked.
        Job::Resumes => 0,
    }
}

/// The memory each warm thing of a host books.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Warm {
    /// A simulator device a job runs in.
    pub device_running: u64,
    /// The Gradle daemons of builds, while they run.
    pub gradle: u64,
}

impl Default for Warm {
    /// The sizes measured by hand.
    fn default() -> Warm {
        Warm {
            device_running: 10_000 * MIB,
            gradle: 3_000 * MIB,
        }
    }
}

/// The databases of every project's store that exist.
pub fn stores(places: &Places) -> Result<Vec<PathBuf>> {
    Ok(crate::lists::store::database_paths(places)?
        .into_iter()
        .filter(|path| path.is_file())
        .collect())
}

/// The rows that <query> returns from each of <stores>, with <params>, each
/// with its time first; the latest `RECENT` of all.
fn latest<T>(
    stores: &[PathBuf],
    query: &str,
    params: &[&dyn rusqlite::ToSql],
    row: impl Fn(&rusqlite::Row) -> rusqlite::Result<(i64, T)>,
) -> Result<Vec<T>> {
    use crate::db::Sql;
    let mut found: Vec<(i64, T)> = Vec::new();
    for path in stores {
        let Some(db) = crate::db::open_reader(path)? else {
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
    found.truncate(RECENT);
    Ok(found.into_iter().map(|(_, value)| value).collect())
}

/// The memory a step of <repo> that does <work> books as a job of <job>: the
/// most the own processes of such steps used in their latest measured runs,
/// or `by_hand` when they have none.
pub fn step(places: &Places, repo: &str, work: &str, job: Job) -> Result<u64> {
    let own = latest(
        &stores(places)?,
        &format!(
            "SELECT r.started_at, u.peak_bytes, u.device_peak_bytes, u.gradle_peak_bytes
             FROM app_build_step_usage u
             JOIN app_build_step_work w ON w.run_id = u.run_id AND w.position = u.position
             JOIN app_build_runs r ON r.id = u.run_id
             WHERE r.repo = ?1 AND w.work = ?2
             ORDER BY r.started_at DESC LIMIT {RECENT}"
        ),
        &[&repo, &work],
        |row| {
            Ok((
                row.get(0)?,
                own_memory(row.get(1)?, row.get(2)?, row.get(3)?),
            ))
        },
    )?;
    Ok(step_memory(own, job))
}

/// The memory a step's own processes used at most in a run whose processes,
/// its simulator device's and the Gradle daemons' among them, used <peak> at
/// most, of which its device used <device> and the daemons <gradle>.
pub fn own_memory(peak: i64, device: Option<i64>, gradle: Option<i64>) -> u64 {
    (peak - device.unwrap_or(0) - gradle.unwrap_or(0)).max(0) as u64
}

/// The memory a step of <job> books from what its own processes used in its
/// latest measured runs (<own>): the most of them, or `by_hand` when it has
/// none.
pub fn step_memory(own: impl IntoIterator<Item = u64>, job: Job) -> u64 {
    own.into_iter().max().unwrap_or_else(|| by_hand(job))
}

/// The cores the steps of a repo that did one work kept busy in their latest
/// measured runs, each run's CPU time over its time, rounded up. The CPU
/// time counts every process of the step, its app under test and its
/// simulator device included (app_build_step_usage.sql).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Busy {
    /// The work, as its steps record it: `step macos-tests`.
    pub work: String,
    /// The cores that the rule's percentile of the runs kept busy at most
    /// (reservations.rs `Rule::booking_percentile`), which a step of the
    /// work books: a step books what most of its work's runs kept busy, and
    /// takes the cores a host would leave idle for its busiest runs
    /// (reservations.rs `start_cores`).
    pub high: u32,
    /// The most cores a run kept busy.
    pub most: u32,
    /// How many measured runs these figures read.
    pub runs: usize,
}

/// The cores the steps of <repo> that did <work> kept busy in their latest
/// measured runs (`Busy`). None when no such step has a measured run.
pub fn busy(places: &Places, repo: &str, work: &str, percentile: usize) -> Result<Option<Busy>> {
    let kept = latest(
        &stores(places)?,
        &format!(
            "SELECT r.started_at, u.cpu_ms, s.wall_ms
             FROM app_build_step_usage u
             JOIN app_build_steps s ON s.run_id = u.run_id AND s.position = u.position
             JOIN app_build_step_work w ON w.run_id = u.run_id AND w.position = u.position
             JOIN app_build_runs r ON r.id = u.run_id
             WHERE r.repo = ?1 AND w.work = ?2 AND s.wall_ms > 0
             ORDER BY r.started_at DESC LIMIT {RECENT}"
        ),
        &[&repo, &work],
        busy_row,
    )?;
    Ok(Busy::of(work, kept, percentile))
}

/// The cores the `builds cargo` runs of <repo> of kind <kind> (`cargo test`,
/// the kind of their `cores` line) kept busy in their latest measured runs
/// (`Busy`), each over the time cargo ran on its host
/// (cargo_run_usage.sql). None when no such run has a measured use.
pub fn cargo_busy(
    places: &Places,
    repo: &str,
    kind: &str,
    percentile: usize,
) -> Result<Option<Busy>> {
    let kept = latest(
        &stores(places)?,
        &format!(
            "SELECT r.started_at, u.cpu_ms, u.wall_ms
             FROM builds_cargo_run_usage u
             JOIN builds_cargo_runs r ON r.id = u.run_id
             WHERE u.repo = ?1 AND u.kind = ?2 AND u.wall_ms > 0
             ORDER BY r.started_at DESC LIMIT {RECENT}"
        ),
        &[&repo, &kind],
        busy_row,
    )?;
    Ok(Busy::of(kind, kept, percentile))
}

/// What the latest measured `builds run` jobs of one name used
/// (adhoc_run.rs, run_usage.sql).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunUse {
    /// The cores they kept busy.
    pub busy: Busy,
    /// The most memory any of them had at once.
    pub peak_bytes: u64,
}

/// What the latest `RECENT` measured `builds run` jobs named <name> used.
/// None when no such job has a measured use.
pub fn run_use(places: &Places, name: &str, percentile: usize) -> Result<Option<RunUse>> {
    let kept = latest(
        &stores(places)?,
        &format!(
            "SELECT started_at, cpu_ms, wall_ms, peak_bytes
             FROM builds_run_usage
             WHERE name = ?1 AND wall_ms > 0
             ORDER BY started_at DESC LIMIT {RECENT}"
        ),
        &[&name],
        |row| {
            Ok((
                row.get(0)?,
                (
                    kept_busy(row.get(1)?, row.get(2)?),
                    row.get::<_, i64>(3)? as u64,
                ),
            ))
        },
    )?;
    let peak_bytes = kept.iter().map(|(_, peak)| *peak).max();
    let cores = kept.into_iter().map(|(cores, _)| cores).collect();
    Ok(Busy::of(name, cores, percentile)
        .zip(peak_bytes)
        .map(|(busy, peak_bytes)| RunUse { busy, peak_bytes }))
}

/// The time and the cores kept busy of a row that selects its time, its CPU
/// time and its wall time, the wall time above 0: the CPU time over the wall
/// time, rounded up.
fn busy_row(row: &rusqlite::Row) -> rusqlite::Result<(i64, u32)> {
    Ok((row.get(0)?, kept_busy(row.get(1)?, row.get(2)?)))
}

/// The cores a run that used <cpu_ms> of CPU time over <wall_ms>, above 0,
/// kept busy: the one over the other, rounded up.
pub fn kept_busy(cpu_ms: i64, wall_ms: i64) -> u32 {
    (cpu_ms as u64).div_ceil(wall_ms as u64) as u32
}

impl Busy {
    /// What <kept>, the cores each measured run of <work> kept busy, say,
    /// with the share <percentile> of them as its booking; None for no run.
    pub fn of(work: &str, mut kept: Vec<u32>, percentile: usize) -> Option<Busy> {
        kept.sort_unstable();
        let (Some(&most), runs) = (kept.last(), kept.len()) else {
            return None;
        };
        Some(Busy {
            work: work.to_string(),
            high: crate::percentile::percentile(&kept, percentile),
            most,
            runs,
        })
    }
}

/// The memory each warm thing of <host> books: the most each used in the
/// latest measured steps of <stores> on the host that used it, or its
/// `Default` size when no step measured it there.
pub fn warm(stores: &[PathBuf], host: &str) -> Result<Warm> {
    let read = |column: &str| -> Result<Option<u64>> {
        let sizes = latest(
            stores,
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
        gradle: read("gradle_peak_bytes")?.unwrap_or(hand.gradle),
    })
}

#[cfg(test)]
#[path = "bookings_tests.rs"]
mod tests;
