//! What a replay reads of the record (replay/mod.rs), from every project's
//! store: each `builds cargo` run that booked its own cores and each measured
//! step of an app build that began in the span (`Recorded`), each run of their
//! kinds measured before it (`Measured`), and each host's CPU samples. From
//! these it makes the jobs that the simulated hosts run under a rule
//! (`jobs`): what each books under the rule's percentile, as bookings.rs
//! books it from the runs measured before it asked, what it uses of its
//! host, where it may run, and when it asks.
//!
//! A job's hosts are those the spec places it on: a cargo run that may leave
//! this Mac (cargo_place.rs `may_leave`) goes to any host, another host
//! first, and any other stays here; a step runs on its checkout's host, but a
//! step in the simulator of a checkout on a host that keeps no simulator
//! devices runs here (host.rs `keeps_simulators`). A step's `cores` line, the
//! windows it opens and whether it takes pictures come from its repo's
//! `.app-build` on its main checkout today; the device it ran in, and the
//! Gradle daemons it used, from its record.
//!
//! When a job asked and how long it waited come from its grant
//! (reservations.rs `Granted`) when it has one. A cargo run recorded before builds kept
//! grants asked when it started and waited for the time cargo did not run
//! less cargo's own lock wait; a step recorded before then asked when the
//! step before it in its build ended, or when it began for the first step,
//! and its wait is unknown.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::cargo_place::CargoTool;
use crate::checkout::Checkout;

use crate::app_config::{Config, PickKind};
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::reservations::{
    Booking, GrantRow, Granted, Job, Priority, Rule, Things, Waited, WindowUse,
};
use crate::step_meter::CpuSample;

use super::sim::{self, Arrival, Stretch};

/// What a job's next job follows from: the agent's worktree for a cargo
/// run, the build for a step.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    Worktree(String),
    /// A step of the build <run> of <store>, which ran in the app checkout
    /// <checkout> ("<repo> <checkout>"); a checkout takes one build at a
    /// time (lock.rs).
    Build {
        store: usize,
        run: i64,
        checkout: String,
    },
}

/// One recorded job.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub what: String,
    pub agent: Agent,
    pub kind: Job,
    pub repo: String,
    /// The runs it pools with for its booking: its kind for a cargo run
    /// (`cargo test`), its work for a step (`step macos-tests`).
    pub pool: String,
    /// The booking of its `cores` line; None when its repo's `.app-build`
    /// lists none for it today.
    pub line: Option<Booking>,
    pub priority: Priority,
    pub things: Things,
    pub hosts: Vec<String>,
    /// Whether its repo's `.app-build` keeps the step on this Mac (a `here`
    /// line), which keeps its build's checkout off the other hosts.
    pub here: bool,
    pub warm: Option<String>,
    pub asked_ms: i64,
    /// How long it waited for its cores; None when the record cannot tell.
    pub waited_ms: Option<i64>,
    /// Where it ran.
    pub host: String,
    /// How long it held its cores before its run.
    pub before_ms: i64,
    pub ended_ms: i64,
    pub wall_ms: i64,
    pub cpu_ms: i64,
    /// The CPU time of each interval of its run; None when the record has
    /// none.
    pub cpu: Option<Vec<CpuSample>>,
    pub granted: Option<Granted>,
}

impl Recorded {
    /// When its run began: its end less its wall time.
    pub fn ran_from_ms(&self) -> i64 {
        self.ended_ms - self.wall_ms
    }
}

/// One measured run of a pool, as bookings.rs reads it: when its run began
/// (seconds since 1970), which orders the runs, when builds wrote it to the
/// store (milliseconds since 1970), from which on a booking reads it, the
/// cores it kept busy (None for a run of no wall time, which a booking's
/// cores skip), and, for a step, the most memory its own processes used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Measured {
    pub at: i64,
    pub written_ms: i64,
    pub busy: Option<u32>,
    pub own_memory: Option<u64>,
}

/// What a replay reads of the record.
#[derive(Clone, Debug, Default)]
pub struct Record {
    /// The jobs, in the order they asked.
    pub jobs: Vec<Recorded>,
    /// The measured runs of each repo's pool, oldest first.
    pub runs: HashMap<(String, String), Vec<Measured>>,
    /// Each host's CPU samples: when (seconds since 1970) and the percent of
    /// its cores in use.
    pub cpu: BTreeMap<String, Vec<(i64, u32)>>,
    /// The steps of the span whose meter printed no figures, which the
    /// replay leaves out.
    pub unmeasured_steps: usize,
}

/// The hosts a run of cargo's <subcommand> (`test`, `nextest run`) in
/// <checkout> may run on, as cargo_place.rs `may_leave` places it with no
/// argument or variable that keeps it here, which the record lacks: each of
/// <hosts>, another host first, or this Mac alone. Fails as `may_leave`
/// does.
fn cargo_hosts(subcommand: &str, checkout: &Checkout, hosts: &[String]) -> Result<Vec<String>> {
    let args: Vec<String> = subcommand.split_whitespace().map(str::to_string).collect();
    let tool = match args.first().map(String::as_str) {
        Some("nextest") => CargoTool::Nextest,
        Some("mutants") => CargoTool::Mutants,
        _ => CargoTool::Cargo,
    };
    let leaves =
        crate::cargo_place::may_leave(&args, tool, Some(checkout), &checkout.top, &|_| None)?;
    Ok(match leaves {
        Err(_) => vec![crate::host::LOCAL.to_string()],
        Ok(_) => {
            let mut ordered: Vec<String> = hosts.to_vec();
            ordered.sort_by_key(|host| host == crate::host::LOCAL);
            ordered
        }
    })
}

/// Reads the record of the span from <since> to <until> (seconds since
/// 1970) in <stores>, the databases of the projects' stores, for <hosts>, the
/// names of the hosts, with the repos and hosts of <places>.
pub fn read(
    places: &crate::places::Places,
    stores: &[PathBuf],
    (since, until): (i64, i64),
    hosts: &[String],
) -> Result<Record> {
    let mut record = Record::default();
    let mut configs: HashMap<String, Option<Config>> = HashMap::new();
    let mut samples: BTreeSet<(String, i64, u32)> = BTreeSet::new();
    let keeps: HashMap<String, bool> = hosts
        .iter()
        .map(|host| Ok((host.clone(), crate::host::keeps_simulators(places, host)?)))
        .collect::<Result<_>>()?;
    for (store, path) in stores.iter().enumerate() {
        let Some(db) = crate::db::open_reader(path)? else {
            continue;
        };
        read_cargo(
            (&db, path),
            (since, until),
            places,
            hosts,
            &mut configs,
            &mut record,
        )?;
        read_steps(
            (&db, path),
            store,
            (since, until),
            (places, &keeps),
            &mut configs,
            &mut record,
        )?;
        read_measured((&db, path), until, &mut record)?;
        let what = || format!("reading {}", path.display());
        let mut statement = db
            .prepare(
                "SELECT host, at, used_percent FROM host_cpu_sample WHERE at >= ?1 AND at < ?2",
            )
            .context(what)?;
        let rows = statement
            .query_map([since - 3600, until + 3600], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .context(what)?;
        for row in rows {
            samples.insert(row.context(what)?);
        }
    }
    for (host, at, percent) in samples {
        record.cpu.entry(host).or_default().push((at, percent));
    }
    for runs in record.runs.values_mut() {
        runs.sort_by_key(|run| run.at);
    }
    record.jobs.sort_by_key(|job| job.asked_ms);
    Ok(record)
}

/// The `.app-build` of <repo>'s main checkout under <places>, read once
/// into <configs>; None when the repo has none there.
fn config_of<'c>(
    places: &crate::places::Places,
    configs: &'c mut HashMap<String, Option<Config>>,
    repo: &str,
) -> Result<&'c Option<Config>> {
    if !configs.contains_key(repo) {
        let file = crate::main_checkout::main_checkout_path(&places.home, repo).join(".app-build");
        let config = match std::fs::read_to_string(&file) {
            Ok(text) => Some(crate::app_config::parse_config(&text)?),
            Err(error) if crate::fail::gone(&error) => None,
            Err(error) => crate::fail!("reading {}: {error}", file.display()),
        };
        configs.insert(repo.to_string(), config);
    }
    Ok(&configs[repo])
}

/// Reads the cargo runs of the span that booked their own cores.
fn read_cargo(
    (db, path): (&rusqlite::Connection, &Path),
    (since, until): (i64, i64),
    places: &crate::places::Places,
    hosts: &[String],
    configs: &mut HashMap<String, Option<Config>>,
    record: &mut Record,
) -> Result<()> {
    let what = || format!("reading {}", path.display());
    type Row = (
        (i64, String, i64, Option<String>, String, i64, Option<i64>),
        (String, String, i64, i64),
        Option<GrantRow>,
    );
    let rows: Vec<Row> = db
        .prepare(
            "SELECT r.id, r.worktree, r.started_at, r.subcommand, r.host, r.ms, r.lock_wait_ms,
                    u.repo, u.kind, u.cpu_ms, u.wall_ms,
                    g.asked_ms, g.granted_ms, g.tools, g.waits_kept
             FROM builds_cargo_runs r JOIN builds_cargo_run_usage u ON u.run_id = r.id
             LEFT JOIN builds_cargo_run_reservation g ON g.run_id = r.id
             WHERE r.started_at >= ?1 AND r.started_at < ?2",
        )
        .context(what)?
        .query_map([since, until], |row| {
            Ok((
                (
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ),
                (row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?),
                GrantRow::joined(row, 11)?,
            ))
        })
        .context(what)?
        .collect::<rusqlite::Result<_>>()
        .context(what)?;
    for (
        (id, worktree, started_at, subcommand, host, ms, lock_wait),
        (repo, kind, cpu_ms, wall_ms),
        granted,
    ) in rows
    {
        let granted = match granted {
            Some(grant) => Some(grant.with_waits(crate::cargo_run_wait::read(db, id)?)),
            None => None,
        };
        let subcommand =
            subcommand.unwrap_or_else(|| kind.trim_start_matches("cargo ").to_string());
        let main_path = crate::main_checkout::main_checkout_path(&places.home, &repo);
        // may_leave reads a checkout's top and main only; the record keeps
        // no git dir, and the worktree may be gone.
        let checkout = Checkout {
            top: PathBuf::from(&worktree),
            git_dir: main_path.join(".git"),
            main: main_path,
        };
        let main = checkout.is_main();
        // A run's `cores` line names cargo's subcommand, `nextest` for
        // `nextest run`.
        let name = subcommand.split_whitespace().next().unwrap_or(&subcommand);
        let line = config_of(places, configs, &repo)?
            .as_ref()
            .and_then(|config| {
                config
                    .jobs
                    .iter()
                    .find(|(kind, own, _)| kind == "cargo" && own == name)
                    .map(|(_, _, booking)| booking.clone())
            });
        let ended_ms = started_at * 1000 + ms;
        // A run with no grant waited for the time cargo did not run less
        // cargo's own wait for its locks, which a run that printed to a
        // terminal did not read: its wait is unknown.
        let (asked_ms, waited_ms, before_ms) = match (&granted, lock_wait) {
            (Some(granted), _) => (
                granted.grant.asked_ms,
                Some(granted.grant.granted_ms - granted.grant.asked_ms),
                (ended_ms - granted.grant.granted_ms - wall_ms).max(0),
            ),
            (None, Some(lock_wait)) => (
                started_at * 1000,
                Some((ms - wall_ms - lock_wait).max(0)),
                lock_wait,
            ),
            (None, None) => (started_at * 1000, None, 0),
        };
        let cpu = crate::cargo_run_cpu::read(db, id)?;
        record.jobs.push(Recorded {
            what: format!("builds cargo {subcommand} in {worktree}"),
            agent: Agent::Worktree(worktree.clone()),
            kind: Job::Cargo,
            repo,
            pool: kind,
            line,
            priority: if main {
                Priority::Person
            } else {
                Priority::Normal
            },
            things: Things::default(),
            hosts: cargo_hosts(&subcommand, &checkout, hosts)?,
            here: false,
            warm: Some(format!("{worktree} {subcommand}")),
            asked_ms,
            waited_ms,
            host,
            before_ms,
            ended_ms,
            wall_ms,
            cpu_ms,
            cpu: (!cpu.is_empty()).then_some(cpu),
            granted,
        });
    }
    Ok(())
}

/// What a step of <work> in <lane> asks its host for, from its repo's
/// `.app-build` (<config>): its `cores` line, and the windows it opens,
/// which a step of a test line that opens windows holds alone, and a run of
/// the shots line that draws holds alone or shares as the lane's capture
/// does; a shots run that reads its shots from the picture folder opens
/// none.
fn step_line(config: &Config, lane: Lane, work: &str) -> StepLine {
    use crate::host_lock::Access;
    if let Some(step) = config.steps.iter().find(|step| step.work == work) {
        return (
            Some(step.booking.clone()),
            step.window.map(|access| WindowUse {
                access,
                draws: Some(false),
            }),
            step.place == crate::lock::Where::Here,
        );
    }
    let reads_pictures = work.ends_with(" check");
    let base = work.trim_end_matches(" check").trim_end_matches(" capture");
    let Some(picker) = config.pickers.iter().find(|picker| picker.work() == base) else {
        return (None, None, false);
    };
    let window = match picker.kind {
        _ if !picker.opens_windows || reads_pictures => None,
        PickKind::Class => Some(WindowUse {
            access: Access::Exclusive,
            draws: Some(false),
        }),
        PickKind::Shots => Some(WindowUse {
            access: if config.shared_shot_display.contains(&lane) {
                Access::Shared
            } else {
                Access::Exclusive
            },
            draws: Some(true),
        }),
    };
    (Some(picker.booking.clone()), window, false)
}

/// What a step's `.app-build` says of it: its `cores` line, its window use,
/// and whether it keeps the step on this Mac.
type StepLine = (Option<Booking>, Option<WindowUse>, bool);

/// Reads the measured steps of the app builds that began in the span.
fn read_steps(
    (db, path): (&rusqlite::Connection, &Path),
    store: usize,
    (since, until): (i64, i64),
    (places, keeps): (&crate::places::Places, &HashMap<String, bool>),
    configs: &mut HashMap<String, Option<Config>>,
    record: &mut Record,
) -> Result<()> {
    let what = || format!("reading {}", path.display());
    record.unmeasured_steps += db
        .query_row(
            "SELECT COUNT(*) FROM app_build_steps s JOIN app_build_runs r ON r.id = s.run_id
             LEFT JOIN app_build_step_usage u ON u.run_id = s.run_id AND u.position = s.position
             WHERE r.started_at >= ?1 AND r.started_at < ?2 AND u.run_id IS NULL",
            [since, until],
            |row| row.get::<_, i64>(0),
        )
        .context(what)? as usize;
    type Row = (
        (i64, u32, String, i64, i64),
        (String, String, String),
        (String, i64, Option<String>, Option<i64>, String),
        Option<GrantRow>,
    );
    let rows: Vec<Row> = db
        .prepare(
            "SELECT s.run_id, s.position, s.name, s.started_at, s.wall_ms,
                    r.repo, r.lane, r.checkout,
                    u.host, u.cpu_ms, u.device, u.gradle_peak_bytes, w.work,
                    g.asked_ms, g.granted_ms, g.tools, g.waits_kept
             FROM app_build_steps s JOIN app_build_runs r ON r.id = s.run_id
             JOIN app_build_step_usage u ON u.run_id = s.run_id AND u.position = s.position
             JOIN app_build_step_work w ON w.run_id = s.run_id AND w.position = s.position
             LEFT JOIN app_build_step_reservation g ON g.run_id = s.run_id AND g.position = s.position
             WHERE r.started_at >= ?1 AND r.started_at < ?2
             ORDER BY s.run_id, s.position",
        )
        .context(what)?
        .query_map([since, until], |row| {
            Ok((
                (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?),
                (row.get(5)?, row.get(6)?, row.get(7)?),
                (row.get(8)?, row.get(9)?, row.get(10)?, row.get(11)?, row.get(12)?),
                GrantRow::joined(row, 13)?,
            ))
        })
        .context(what)?
        .collect::<rusqlite::Result<_>>()
        .context(what)?;
    let mut intervals: HashMap<i64, HashMap<u32, Vec<CpuSample>>> = HashMap::new();
    let mut waits: HashMap<i64, HashMap<u32, Vec<Waited>>> = HashMap::new();
    let mut ended_before: Option<(i64, i64)> = None;
    for (
        (run, position, name, started_at, wall_ms),
        (repo, lane, checkout),
        (host, cpu_ms, device, gradle, work),
        granted,
    ) in rows
    {
        if let std::collections::hash_map::Entry::Vacant(entry) = intervals.entry(run) {
            entry.insert(crate::app_build_step_cpu::read(db, run)?);
            waits.insert(run, crate::app_build_step_wait::read(db, run)?);
        }
        let granted = granted.map(|grant| {
            // A step whose waits builds kept and that has no rows waited for
            // nothing.
            let waited = waits
                .get_mut(&run)
                .and_then(|steps| steps.remove(&position))
                .unwrap_or_default();
            grant.with_waits(waited)
        });
        let config = config_of(places, configs, &repo)?;
        let lane = match config {
            Some(config) => Lane::parse_in_or_fail(&config.lanes, &lane)?,
            None => match Lane::named_for(&lane) {
                Some(lane) => lane,
                None => crate::fail!(
                    "app build run {run} of {repo} has app {lane:?}, which no .app-build of {repo} names"
                ),
            },
        };
        let (line, window, here) = match config {
            Some(config) => step_line(config, lane, &work),
            None => (None, None, false),
        };
        let simulator = device.is_some();
        let shots = work.starts_with("shots ");
        let kind = if simulator || shots {
            Job::Simulator
        } else {
            Job::of_lane(lane)
        };
        let checkout_host = crate::app_remote::host_of(&checkout).to_string();
        // A host the replay lacks fails the replay (sim.rs `run`).
        let runs_here = simulator && keeps.get(&checkout_host) == Some(&false);
        let ended_ms = started_at * 1000 + wall_ms;
        let before = ended_before.filter(|(before_run, _)| *before_run == run);
        let (asked_ms, waited_ms, before_ms) = match &granted {
            Some(granted) => (
                granted.grant.asked_ms,
                Some(granted.grant.granted_ms - granted.grant.asked_ms),
                (started_at * 1000 - granted.grant.granted_ms).max(0),
            ),
            None => (
                before.map_or(started_at * 1000, |(_, ended)| ended.min(started_at * 1000)),
                None,
                0,
            ),
        };
        ended_before = Some((run, ended_ms));
        record.jobs.push(Recorded {
            what: format!("{repo}'s {checkout}, step {name}"),
            agent: Agent::Build {
                store,
                run,
                checkout: format!("{repo} {checkout}"),
            },
            kind,
            repo,
            pool: work,
            line,
            priority: Priority::Normal,
            things: Things {
                simulator,
                gradle: gradle.is_some(),
                window,
            },
            hosts: vec![if runs_here {
                crate::host::LOCAL.to_string()
            } else {
                checkout_host
            }],
            here,
            warm: None,
            asked_ms,
            waited_ms,
            host,
            before_ms,
            ended_ms,
            wall_ms,
            cpu_ms,
            cpu: intervals
                .get_mut(&run)
                .and_then(|steps| steps.remove(&position)),
            granted,
        });
    }
    Ok(())
}

/// Reads every measured run of the store that began before <until>, for the
/// bookings of the span's jobs.
fn read_measured(
    (db, path): (&rusqlite::Connection, &Path),
    until: i64,
    record: &mut Record,
) -> Result<()> {
    let what = || format!("reading {}", path.display());
    // builds writes a cargo run when it ends.
    let cargo: Vec<(i64, i64, String, String, i64, i64)> = db
        .prepare(
            "SELECT r.started_at, r.started_at * 1000 + r.ms, u.repo, u.kind, u.cpu_ms, u.wall_ms
             FROM builds_cargo_run_usage u JOIN builds_cargo_runs r ON r.id = u.run_id
             WHERE r.started_at < ?1",
        )
        .context(what)?
        .query_map([until], |row| {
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
        .collect::<rusqlite::Result<_>>()
        .context(what)?;
    for (at, written_ms, repo, kind, cpu_ms, wall_ms) in cargo {
        record.runs.entry((repo, kind)).or_default().push(Measured {
            at,
            written_ms,
            busy: busy(cpu_ms, wall_ms),
            own_memory: None,
        });
    }
    // builds writes an app build's steps when the build ends, after its last
    // step.
    type StepRow = (
        i64,
        i64,
        String,
        String,
        i64,
        i64,
        i64,
        Option<i64>,
        Option<i64>,
    );
    let steps: Vec<StepRow> = db
        .prepare(
            "SELECT r.started_at,
                    (SELECT MAX(e.started_at * 1000 + e.wall_ms) FROM app_build_steps e WHERE e.run_id = r.id),
                    r.repo, w.work, u.cpu_ms, s.wall_ms, u.peak_bytes,
                    u.device_peak_bytes, u.gradle_peak_bytes
             FROM app_build_step_usage u
             JOIN app_build_steps s ON s.run_id = u.run_id AND s.position = u.position
             JOIN app_build_step_work w ON w.run_id = u.run_id AND w.position = u.position
             JOIN app_build_runs r ON r.id = u.run_id
             WHERE r.started_at < ?1",
        )
        .context(what)?
        .query_map([until], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        })
        .context(what)?
        .collect::<rusqlite::Result<_>>()
        .context(what)?;
    for (at, written_ms, repo, work, cpu_ms, wall_ms, peak, device, gradle) in steps {
        record.runs.entry((repo, work)).or_default().push(Measured {
            at,
            written_ms,
            busy: busy(cpu_ms, wall_ms),
            own_memory: Some(crate::bookings::own_memory(peak, device, gradle)),
        });
    }
    Ok(())
}

/// The cores a run kept busy (bookings.rs `kept_busy`); None for a run of no
/// wall time.
fn busy(cpu_ms: i64, wall_ms: i64) -> Option<u32> {
    (wall_ms > 0).then(|| crate::bookings::kept_busy(cpu_ms, wall_ms))
}

/// The jobs of <record> as the simulated hosts run them under <rule>, on
/// hosts of <cores>, each with the cores it books under the rule's
/// percentile, and how many of them have no `cores` line in today's
/// `.app-build`: those book the cores their measured runs kept busy, for
/// tools of as many, or 1 core when no run was measured.
pub fn jobs(
    record: &Record,
    rule: Rule,
    cores: &HashMap<String, u32>,
) -> Result<(Vec<sim::Job>, usize)> {
    let mut unlisted = 0;
    let arrivals = arrivals(&record.jobs);
    let mut jobs = Vec::new();
    for (job, arrival) in record.jobs.iter().zip(arrivals) {
        let before: Vec<&Measured> = record
            .runs
            .get(&(job.repo.clone(), job.pool.clone()))
            .into_iter()
            .flatten()
            .filter(|run| run.written_ms < job.asked_ms)
            .collect();
        // bookings.rs reads the latest runs of some wall time for the cores
        // and the latest runs of any for the memory.
        let timed: Vec<u32> = before.iter().filter_map(|run| run.busy).collect();
        let kept = &timed[timed.len().saturating_sub(crate::bookings::RECENT)..];
        let latest = &before[before.len().saturating_sub(crate::bookings::RECENT)..];
        let booking_at = |percentile: usize| {
            let busy = crate::bookings::Busy::of(&job.pool, kept.to_vec(), percentile);
            let booking = match (&busy, &job.line) {
                (Some(busy), _) => Booking::measured(busy),
                (None, Some(line)) => line.clone(),
                (None, None) => Booking {
                    cores: 1,
                    from: "no cores line and no measured run".to_string(),
                },
            };
            (booking, busy)
        };
        if job.line.is_none() {
            unlisted += 1;
        }
        let (booking, busy) = booking_at(rule.booking_percentile);
        let memory = match job.kind {
            Job::Cargo => crate::bookings::by_hand(Job::Cargo),
            kind => {
                crate::bookings::step_memory(latest.iter().filter_map(|run| run.own_memory), kind)
            }
        };
        // The cores its tools had in the record: its grant's, else what
        // today's rule gives them on the host it ran on.
        let tools_then = match &job.granted {
            Some(granted) => granted.grant.tools,
            None => {
                let (live, _) = booking_at(Rule::BASE.booking_percentile);
                let Some(host_cores) = cores.get(&job.host) else {
                    crate::fail!(
                        "{} ran on host {}, which the replay lacks",
                        job.what,
                        job.host
                    );
                };
                live.cores.min(*host_cores)
            }
        };
        jobs.push(sim::Job {
            what: job.what.clone(),
            kind: job.kind,
            priority: job.priority,
            busy_at_most: match job.kind {
                Job::Cargo => None,
                _ => busy.as_ref().map(|busy| busy.most),
            },
            booking,
            memory,
            things: job.things,
            hosts: if rule.apps_on_this_mac && matches!(job.agent, Agent::Build { .. }) {
                vec![crate::host::LOCAL.to_string()]
            } else {
                job.hosts.clone()
            },
            warm: job.warm.clone(),
            arrival,
            before_ms: job.before_ms,
            work: stretches(job),
            tools_then,
            // cargo_place.rs `choose` asks which host shows windows alone for
            // a run that may go to more than one host.
            leaves_window_host: job.kind == Job::Cargo && job.hosts.len() > 1,
            build: sim::BuildPart::Alone,
        });
    }
    if rule.placement.places_builds_by_memory() {
        place_builds(record, cores, &mut jobs)?;
    }
    Ok((jobs, unlisted))
}

/// Leaves the host of each app build to the rule: the build's first step may
/// go to any host that can run it (this Mac alone when a step of the build is
/// kept here, and a host that keeps simulator devices when the first step runs
/// in one, which the sim checks), another host before this Mac, with what each of the build's steps
/// asks for, and each later step follows it, running in a simulator device on
/// this Mac when its host keeps none. The build's steps are the jobs of its
/// run, which the record lists in the order they asked.
fn place_builds(
    record: &Record,
    cores: &HashMap<String, u32>,
    jobs: &mut [sim::Job],
) -> Result<()> {
    let mut named: Vec<&String> = cores.keys().collect();
    named.sort_by_key(|name| (name.as_str() == crate::host::LOCAL, name.as_str()));
    let mut builds: HashMap<&Agent, Vec<usize>> = HashMap::new();
    for (index, recorded) in record.jobs.iter().enumerate() {
        if matches!(recorded.agent, Agent::Build { .. }) {
            builds.entry(&recorded.agent).or_default().push(index);
        }
    }
    for steps in builds.values() {
        let at = steps[0];
        for &step in &steps[1..] {
            jobs[step].build = sim::BuildPart::Follows(at);
        }
        let here = steps.iter().any(|&step| record.jobs[step].here);
        jobs[at].hosts = named
            .iter()
            .filter(|name| !here || name.as_str() == crate::host::LOCAL)
            .map(|name| name.to_string())
            .collect();
        jobs[at].build = sim::BuildPart::First(
            steps
                .iter()
                .map(|&step| {
                    let job = &jobs[step];
                    crate::reservations::Need::of(
                        job.kind,
                        job.booking.cores,
                        job.memory,
                        job.things,
                    )
                })
                .collect(),
        );
    }
    Ok(())
}

/// When each of <jobs> asks: a recorded gap after the job of its agent
/// that ended last before it asked; else, for the first step of a build, the
/// same gap after the last step of the build that ran in its checkout before
/// it, since a checkout takes one build at a time; else at its recorded time.
fn arrivals(jobs: &[Recorded]) -> Vec<Arrival> {
    let mut by_agent: HashMap<&Agent, Vec<usize>> = HashMap::new();
    for (index, job) in jobs.iter().enumerate() {
        by_agent.entry(&job.agent).or_default().push(index);
    }
    let mut arrivals = vec![Arrival::At(0); jobs.len()];
    for indices in by_agent.values() {
        for &index in indices {
            let job = &jobs[index];
            let before = indices
                .iter()
                .filter(|&&other| other != index && jobs[other].ended_ms <= job.asked_ms)
                .max_by_key(|&&other| jobs[other].ended_ms);
            let before = before.copied().or_else(|| {
                let Agent::Build { checkout, .. } = &job.agent else {
                    return None;
                };
                jobs.iter()
                    .enumerate()
                    .filter(|(_, other)| {
                        matches!(&other.agent, Agent::Build { checkout: there, .. } if there == checkout)
                            && other.agent != job.agent
                            && other.ended_ms <= job.asked_ms
                    })
                    .max_by_key(|(_, other)| other.ended_ms)
                    .map(|(other, _)| other)
            });
            arrivals[index] = match before.as_ref() {
                Some(&other) => Arrival::After {
                    job: other,
                    gap_ms: job.asked_ms - jobs[other].ended_ms,
                },
                None => Arrival::At(job.asked_ms),
            };
        }
    }
    arrivals
}

/// The stretches of <job>'s run: one for each interval its record splits
/// its CPU time into, else one at its average rate.
fn stretches(job: &Recorded) -> Vec<Stretch> {
    match &job.cpu {
        Some(intervals) => {
            let mut from = 0;
            intervals
                .iter()
                .filter_map(|interval| {
                    let wall_ms = interval.at_ms.saturating_sub(from);
                    from = interval.at_ms;
                    (wall_ms > 0).then_some(Stretch {
                        cpu_ms: interval.cpu_ms as f64,
                        wall_ms: wall_ms as f64,
                    })
                })
                .collect()
        }
        None if job.wall_ms > 0 => vec![Stretch {
            cpu_ms: job.cpu_ms.max(0) as f64,
            wall_ms: job.wall_ms as f64,
        }],
        None => Vec::new(),
    }
}

#[cfg(test)]
#[path = "record_tests.rs"]
pub(super) mod tests;
