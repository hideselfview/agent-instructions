//! `builds replay`: replays the jobs that every project's store recorded over
//! a span through builds' own admission (reservations.rs `decide`) on
//! simulated hosts (replay/sim.rs), under the live rule or another, and
//! prints for each host its CPU use while work waited, the time jobs waited,
//! how much slower crowding made them, and when its last job ended, beside
//! the same figures of the record where the record has them. A change to how
//! builds admits jobs is judged against the Macs' real history this way
//! before it lands.
//!
//! The simulated hosts are today's (host.rs): their cores, their memory and
//! what macOS and the person's apps use of it as read now, and what an idle
//! simulator device books there now. Each host's work outside builds' jobs
//! at each CPU sample is the share of its cores in use then less what the
//! recorded jobs that ran there then kept busy (`background`).
//!
//! The replay reads copies of the stores that it makes and deletes
//! (replay/copies.rs), and takes no use of the install, so it writes none of
//! the live install's files.
//!
//! The replay compares itself with the record (`Calibration`): each host's
//! CPU use in each quarter hour, and the waits of the jobs whose record
//! says how long they waited. Until those agree, its figures for any other
//! rule say little.

mod copies;
mod record;
mod sim;

use std::collections::{BTreeMap, HashMap};

use crate::fail;
use crate::fail::Result;
use crate::reservations::{Rule, WaitReason, Waited};

use record::Recorded;
use sim::{Host, Replay};

/// The rule that <text> names: `live`, builds' rule today, or one or more of
/// these changes to it joined with `+` (`p70+no-line`): `p<N>`, each job books
/// the Nth percentile of its kind's measured runs, N from 50 to 90; `line`,
/// a job keeps off a host that a job ahead of it waits for, and `no-line`,
/// none does; `short`, a job whose tools take a core count starts on 2 or
/// more of the free cores of a host, up to its booking, and `whole`, every
/// job waits for all the cores it books; `share`, a job goes to the host with the largest
/// share of its cores free; `memfit`, a job goes to the host where, after it
/// books, the largest share of the host's bookable memory is left, the first
/// step of an app build counting the largest booking of any of its steps and
/// the build's later steps running where it ran, and `memfit-builds` does that
/// for app builds alone; `apps-local`, every app build runs on this Mac alone;
/// `cargo-m1`, a cargo run goes to a host other than this Mac whenever one has
/// room for it, whichever host is warm, except the person's run, which goes
/// where it starts at once as under live; `tracks-cpu`, a running job's
/// reservation follows the cores it keeps busy.
fn rule_named(text: &str) -> Result<Rule> {
    if text == "live" {
        return Ok(Rule::LIVE);
    }
    let mut rule = Rule::LIVE;
    let words: Vec<&str> = text.split('+').collect();
    if words.contains(&"apps-local") && words.iter().any(|word| word.starts_with("memfit")) {
        fail!(
            "--rule: apps-local runs every app build on this Mac, and memfit places app builds on a host: they do not join"
        );
    }
    for word in words {
        match word {
            "line" => rule.line_keeps_hosts = true,
            "no-line" => rule.line_keeps_hosts = false,
            "short" => rule.starts_short_from = Some(2),
            "whole" => rule.starts_short_from = None,
            "share" => rule.placement = crate::reservations::Placement::MostFreeShare,
            "memfit-builds" => {
                rule.placement = crate::reservations::Placement::BuildsMostMemoryLeft
            }
            "memfit" => rule.placement = crate::reservations::Placement::MostMemoryLeft,
            "tracks-cpu" => rule.tracks_cpu = true,
            "apps-local" => rule.apps_on_this_mac = true,
            "cargo-m1" => rule.cargo_off_this_mac = true,
            _ => match word.strip_prefix('p').map(str::parse::<usize>) {
                Some(Ok(percentile)) if (50..=90).contains(&percentile) => {
                    rule.booking_percentile = percentile;
                }
                _ => fail!(
                    "--rule takes live, or changes to it joined with +: p50 to p90, line, no-line, short, whole, share, memfit, memfit-builds, tracks-cpu, apps-local, cargo-m1; not {word:?}"
                ),
            },
        }
    }
    Ok(rule)
}

/// The time a flag gives as local `YYYY-MM-DD HH:MM`, seconds since 1970.
fn time_of(flag: &str, text: &str) -> Result<i64> {
    match crate::text::local_minute_epoch(text) {
        Some(epoch) => Ok(epoch),
        None => fail!("--{flag} takes a local time as \"YYYY-MM-DD HH:MM\", not {text:?}"),
    }
}

/// `builds replay --since TIME --until TIME [--rule RULE]`.
pub fn cmd_replay(
    places: &crate::places::Places,
    system: &crate::system::System,
    args: &crate::args::Args,
) -> Result<()> {
    let since = time_of("since", args.require("since")?)?;
    let until = time_of("until", args.require("until")?)?;
    if until <= since {
        fail!("--until comes before --since");
    }
    let words = match args.values("rule") {
        words if words.is_empty() => vec!["live"],
        words => words,
    };
    let rules = words
        .into_iter()
        .map(|word| Ok((word, rule_named(word)?)))
        .collect::<Result<Vec<_>>>()?;
    let ssh = system.ssh(&places.root);
    let known = crate::host::all(places)?;
    let names: Vec<String> = known.iter().map(|host| host.name.clone()).collect();
    let copies = copies::Copies::take(places)?;
    let record = record::read(places, &copies.stores, (since, until), &names)?;
    let mut hosts = Vec::new();
    for host in &known {
        let memory =
            crate::reservations::HostMemory::of_stores(places, &ssh, host, &copies.stores)?;
        let display = crate::cargo_place::display_of(places, &ssh, host)?;
        let devices = &memory.measured.devices;
        let idle_device = match devices.len() {
            0 => memory.warm.device_running,
            count => devices.values().sum::<u64>() / count as u64,
        };
        hosts.push(Host {
            capacity: crate::reservations::Capacity {
                host: host.name.clone(),
                cores: host.cores,
            },
            background: background(&record, &host.name, host.cores),
            memory,
            idle_device,
            shows_windows: [false, true]
                .into_iter()
                .filter(|draws| crate::cargo_place::shows_on(host, display.as_ref(), *draws))
                .collect(),
        });
    }
    let cores: HashMap<String, u32> = known
        .iter()
        .map(|host| (host.name.clone(), host.cores))
        .collect();
    let mut sections = vec![hosts_read(&hosts)];
    let mut rows = Vec::new();
    for (said, rule) in rules {
        let (jobs, unbooked) = record::jobs(&record, rule, &cores)?;
        let replay = sim::run(&hosts, &jobs, rule)?;
        sections.push(report(&record, &hosts, &replay, (said, unbooked)));
        rows.push(summary_row(&record, &hosts, &replay, said));
    }
    sections.push(summary(&hosts, &rows));
    crate::output::answer(sections.join("\n\n"));
    Ok(())
}

/// The cores that each of <host>'s CPU samples in <record> show in use
/// beyond what the recorded jobs that ran there then kept busy, from each
/// sample's time on (milliseconds since 1970), for a host of <cores>.
fn background(record: &record::Record, host: &str, cores: u32) -> Vec<(i64, f64)> {
    let ran: Vec<&Recorded> = record.jobs.iter().filter(|job| job.host == host).collect();
    record
        .cpu
        .get(host)
        .into_iter()
        .flatten()
        .map(|(at, percent)| {
            let at_ms = at * 1000;
            let jobs: f64 = ran
                .iter()
                .filter(|job| job.ran_from_ms() <= at_ms && at_ms < job.ended_ms)
                .map(|job| busy_at(job, at_ms))
                .sum();
            let used = f64::from(*percent) * f64::from(cores) / 100.0;
            (at_ms, (used - jobs).max(0.0))
        })
        .collect()
}

/// The cores <job> kept busy at <at_ms>, within its run: the rate of its
/// interval then, or its average.
fn busy_at(job: &Recorded, at_ms: i64) -> f64 {
    let from = job.ran_from_ms();
    if let Some(intervals) = &job.cpu {
        let into = (at_ms - from).max(0) as u64;
        let mut start = 0;
        for interval in intervals {
            if into < interval.at_ms {
                let length = interval.at_ms.saturating_sub(start).max(1);
                return interval.cpu_ms as f64 / length as f64;
            }
            start = interval.at_ms;
        }
    }
    job.cpu_ms as f64 / job.wall_ms.max(1) as f64
}

/// A quarter hour, in milliseconds.
const QUARTER_MS: i64 = 15 * 60 * 1000;

/// Hours of <ms>, as `3.1 h`.
fn hours(ms: f64) -> String {
    format!("{:.1} h", ms / 3_600_000.0)
}

/// Hours that the replay and the record give for one set of jobs, and how
/// many jobs the set has.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Beside {
    jobs: usize,
    replay_ms: f64,
    record_ms: f64,
}

impl Beside {
    fn of(pairs: impl Iterator<Item = (i64, i64)>) -> Beside {
        pairs.fold(Beside::default(), |sum, (replay, record)| Beside {
            jobs: sum.jobs + 1,
            replay_ms: sum.replay_ms + replay as f64,
            record_ms: sum.record_ms + record as f64,
        })
    }
}

/// What the replay and the record say of one host.
#[derive(Debug, PartialEq)]
struct HostFigures {
    /// The replay's CPU use while work waited for the host, in percent of
    /// its cores, and the record's while the jobs whose record says how long
    /// they waited waited for it.
    waited_cpu: Option<f64>,
    record_waited_cpu: Option<f64>,
    /// The waits of the jobs that the replay ran there.
    waits_ms: f64,
    /// The waits of the jobs that ran there in the record and whose record
    /// says how long they waited.
    known: Beside,
    /// The time from each step's ask to its start, for the steps that ran
    /// there in the record and whose record says no wait: what the record
    /// shows counts builds' work between steps too.
    steps: Beside,
    /// The time the CPU work of the jobs that the replay ran there took, over
    /// the time it would have taken with the host to themselves.
    slowdown: Option<f64>,
    /// What the jobs the replay ran on the host did; None when it ran none.
    ran: Option<RanHere>,
    record_last_end_ms: Option<i64>,
    /// The longest wait of a job that ran on the host in the replay.
    /// How many idle simulator devices the line shut down there for a
    /// waiting job's memory.
    shutdowns: u32,
    /// How far the replay's CPU use in each quarter hour is from the
    /// record's, on average, in points of percent, and over how many
    /// quarters.
    quarter_error: Option<(f64, usize)>,
    /// The time jobs waited for the host in the replay, by reason.
    reasons: BTreeMap<WaitReason, f64>,
    /// The time the jobs whose record keeps their waits waited for the host
    /// by reason, in the replay and in the record (`Reasons`); None when no
    /// job's record keeps them.
    recorded_reasons: Option<Reasons>,
}

/// What the jobs that ran on a host in the replay did.
#[derive(Debug, PartialEq)]
struct RanHere {
    /// The longest wait of one of them.
    longest_wait_ms: i64,
    /// When the last of them ended.
    last_end_ms: i64,
}

/// The time <jobs> jobs waited for a host, by reason, in the replay and in
/// the record.
#[derive(Debug, PartialEq)]
struct Reasons {
    jobs: usize,
    replay: BTreeMap<WaitReason, f64>,
    record: BTreeMap<WaitReason, f64>,
}

/// The time <waits> give <host>, by reason.
fn by_reason<'w>(waits: impl Iterator<Item = &'w Waited>, host: &str) -> BTreeMap<WaitReason, f64> {
    let mut sums = BTreeMap::new();
    for waited in waits.filter(|waited| waited.host == host) {
        *sums.entry(waited.reason).or_default() += waited.ms as f64;
    }
    sums
}

/// The figures of <host> in <replay> of <record>.
fn figures(record: &record::Record, host: &Host, replay: &Replay) -> HostFigures {
    let name = &host.capacity.host;
    let cores = f64::from(host.capacity.cores);
    let run = &replay.hosts[name];
    let both: Vec<(&Recorded, &sim::Ran)> = record.jobs.iter().zip(&replay.jobs).collect();
    let here: Vec<&sim::Ran> = replay.jobs.iter().filter(|ran| ran.host == *name).collect();
    let was_here: Vec<&(&Recorded, &sim::Ran)> =
        both.iter().filter(|(job, _)| job.host == *name).collect();
    let (busy, alone) = here.iter().fold((0.0, 0.0), |(busy, alone), ran| {
        (busy + ran.busy_ms, alone + ran.alone_ms)
    });
    let percent =
        |(sum, ticks): (f64, u32)| (ticks > 0).then(|| sum / f64::from(ticks) / cores * 100.0);
    let samples: &[(i64, u32)] = match record.cpu.get(name) {
        Some(samples) => samples,
        None => &[],
    };
    // The record's waits: when each job whose record says how long it
    // waited, and that may run on the host, waited.
    let waited: Vec<(i64, i64)> = record
        .jobs
        .iter()
        .filter(|job| job.hosts.contains(name))
        .filter_map(|job| Some((job.asked_ms, job.asked_ms + job.waited_ms?)))
        .filter(|(from, to)| to > from)
        .collect();
    let in_wait: Vec<f64> = samples
        .iter()
        .filter(|(at, _)| {
            waited
                .iter()
                .any(|(from, to)| *from <= at * 1000 && at * 1000 < *to)
        })
        .map(|(_, percent)| f64::from(*percent))
        .collect();
    let mut by_quarter: BTreeMap<i64, (f64, u32)> = BTreeMap::new();
    for (at, percent) in samples {
        let at_ms = at * 1000;
        let sum = by_quarter
            .entry(at_ms - at_ms.rem_euclid(QUARTER_MS))
            .or_default();
        sum.0 += f64::from(*percent);
        sum.1 += 1;
    }
    let errors: Vec<f64> = by_quarter
        .iter()
        .filter_map(|(quarter, recorded)| {
            let replayed = percent(*run.quarters.get(quarter)?)?;
            Some((replayed - recorded.0 / f64::from(recorded.1)).abs())
        })
        .collect();
    let kept: Vec<(&Vec<Waited>, &sim::Ran)> = both
        .iter()
        .filter_map(|(job, ran)| Some((job.granted.as_ref()?.waits.as_ref()?, *ran)))
        .collect();
    HostFigures {
        reasons: by_reason(replay.jobs.iter().flat_map(|ran| &ran.waits), name),
        recorded_reasons: (!kept.is_empty()).then(|| Reasons {
            jobs: kept.len(),
            replay: by_reason(kept.iter().flat_map(|(_, ran)| &ran.waits), name),
            record: by_reason(kept.iter().flat_map(|(waits, _)| *waits), name),
        }),
        waited_cpu: percent(run.while_waited),
        record_waited_cpu: (!in_wait.is_empty())
            .then(|| in_wait.iter().sum::<f64>() / in_wait.len() as f64),
        waits_ms: here.iter().map(|ran| ran.waited_ms() as f64).sum(),
        known: Beside::of(
            was_here
                .iter()
                .filter_map(|(job, ran)| Some((ran.waited_ms(), job.waited_ms?))),
        ),
        steps: Beside::of(
            was_here
                .iter()
                .filter(|(job, _)| {
                    matches!(job.agent, record::Agent::Build { .. }) && job.waited_ms.is_none()
                })
                .map(|(job, ran)| (ran.waited_ms(), job.ran_from_ms() - job.asked_ms)),
        ),
        slowdown: (alone > 0.0).then(|| busy / alone),
        ran: here
            .iter()
            .map(|ran| ran.ended_ms)
            .max()
            .zip(here.iter().map(|ran| ran.waited_ms()).max())
            .map(|(last_end_ms, longest_wait_ms)| RanHere {
                longest_wait_ms,
                last_end_ms,
            }),
        shutdowns: run.shutdowns,
        record_last_end_ms: was_here.iter().map(|(job, _)| job.ended_ms).max(),
        quarter_error: (!errors.is_empty()).then(|| {
            (
                errors.iter().sum::<f64>() / errors.len() as f64,
                errors.len(),
            )
        }),
    }
}

/// <sums> as `cores 3.1 h, line 0.4 h`, in the order of `WaitReason::ALL`;
/// `none` when it has none.
fn reason_hours(sums: &BTreeMap<WaitReason, f64>) -> String {
    if sums.is_empty() {
        return "none".to_string();
    }
    sums.iter()
        .map(|(reason, ms)| format!("{} {}", reason.word(), hours(*ms)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One rule's figures in the table that ends a replay (`summary`): the
/// rule's words, every job's wait, the longest wait of one job, and for each
/// host its CPU use while work
/// waited for it, the slowdown from crowding and its last job's end.
fn summary_row(
    record: &record::Record,
    hosts: &[Host],
    replay: &Replay,
    said: &str,
) -> Vec<String> {
    let mut row = vec![
        said.to_string(),
        hours(replay.jobs.iter().map(|ran| ran.waited_ms() as f64).sum()),
        hours(
            replay
                .jobs
                .iter()
                .map(sim::Ran::waited_ms)
                .max()
                .unwrap_or(0) as f64,
        ),
    ];
    for host in hosts {
        let figures = figures(record, host, replay);
        row.push(
            figures
                .ran
                .as_ref()
                .map_or("-".to_string(), |ran| hours(ran.longest_wait_ms as f64)),
        );
        row.push(figures.shutdowns.to_string());
        row.push(
            figures
                .waited_cpu
                .map_or("-".to_string(), |cpu| format!("{cpu:.0}%")),
        );
        row.push(figures.slowdown.map_or("-".to_string(), |slowdown| {
            format!("{:.1}%", (slowdown - 1.0) * 100.0)
        }));
        row.push(figures.ran.as_ref().map_or("-".to_string(), |ran| {
            crate::text::local_minute(ran.last_end_ms / 1000)
        }));
    }
    row
}

/// The table that ends a replay: a row for each rule (`summary_row`) under a
/// head that names each column for <hosts>.
fn summary(hosts: &[Host], rows: &[Vec<String>]) -> String {
    let mut head = vec![
        "rule".to_string(),
        "all waits".to_string(),
        "longest wait".to_string(),
    ];
    for host in hosts {
        let name = &host.capacity.host;
        head.push(format!("{name} longest wait"));
        head.push(format!("{name} simulator shutdowns"));
        head.push(format!("{name} CPU while waited"));
        head.push(format!("{name} slowdown"));
        head.push(format!("{name} last end"));
    }
    std::iter::once(&head)
        .chain(rows)
        .map(|row| row.join(" | "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The line `builds replay` prints first: the <hosts> as it read them.
fn hosts_read(hosts: &[Host]) -> String {
    format!(
        "hosts as read now: {}",
        hosts
            .iter()
            .map(|host| format!(
                "{} has {} cores and {} that builds can book, and an idle simulator device books {}",
                host.capacity.host,
                host.capacity.cores,
                crate::text::human_bytes(host.memory.measured.bookable()),
                crate::text::human_bytes(host.idle_device)
            ))
            .collect::<Vec<_>>()
            .join("; ")
    )
}

/// The lines `builds replay` prints for <replay> of <record> on <hosts>,
/// under the rule <said> names (`rule_named`), with <unbooked> jobs that booked 1 core
/// for lack of a `cores` line and a measured run.
fn report(
    record: &record::Record,
    hosts: &[Host],
    replay: &Replay,
    (said, unbooked): (&str, usize),
) -> String {
    let time = |ms: i64| crate::text::local_minute(ms / 1000);
    let mut lines = vec![format!("{} jobs under the rule {said}:", record.jobs.len())];
    for host in hosts {
        let name = &host.capacity.host;
        let figures = figures(record, host, replay);
        let percent = |value: Option<f64>| {
            value.map_or("no figure".to_string(), |value| format!("{value:.0}%"))
        };
        let beside = |beside: Beside| {
            format!(
                "{} jobs: {} in the replay, {} in the record",
                beside.jobs,
                hours(beside.replay_ms),
                hours(beside.record_ms)
            )
        };
        lines.push(format!("{name}:"));
        lines.push(format!(
            "  CPU in use while work waited for it: {} (the record: {})",
            percent(figures.waited_cpu),
            percent(figures.record_waited_cpu)
        ));
        lines.push(format!(
            "  waits of the jobs it ran: {}",
            hours(figures.waits_ms)
        ));
        lines.push(format!(
            "  the longest wait of a job it ran: {}",
            figures
                .ran
                .as_ref()
                .map_or("no job".to_string(), |ran| hours(
                    ran.longest_wait_ms as f64
                ))
        ));
        lines.push(format!(
            "  idle simulator devices shut down there for a waiting job's memory: {}",
            figures.shutdowns
        ));
        lines.push(format!(
            "  waits for it by reason: {}",
            reason_hours(&figures.reasons)
        ));
        if let Some(reasons) = &figures.recorded_reasons {
            lines.push(format!(
                "  waits for it by reason of the {} jobs whose record keeps their waits: {} in the replay; {} in the record",
                reasons.jobs,
                reason_hours(&reasons.replay),
                reason_hours(&reasons.record)
            ));
        }
        lines.push(format!(
            "  waits of the jobs it ran in the record whose record says how long they waited, {}",
            beside(figures.known)
        ));
        lines.push(format!(
            "  time from ask to start of the steps it ran in the record whose wait the record lacks, {}, where builds' work between steps counts too",
            beside(figures.steps)
        ));
        lines.push(format!(
            "  crowding made the CPU work of its jobs take {}",
            figures
                .slowdown
                .map_or("no time".to_string(), |slowdown| format!(
                    "{:.0}% longer than alone",
                    (slowdown - 1.0) * 100.0
                ))
        ));
        lines.push(format!(
            "  its last job ended {} (the record: {})",
            figures
                .ran
                .as_ref()
                .map_or("never".to_string(), |ran| time(ran.last_end_ms)),
            figures.record_last_end_ms.map_or("never".to_string(), time),
        ));
        if let Some((error, quarters)) = figures.quarter_error {
            lines.push(format!(
                "  its CPU use per quarter hour is {error:.0} points from the record's on average, over {quarters} quarters"
            ));
        }
    }
    let known: Vec<(i64, i64)> = record
        .jobs
        .iter()
        .zip(&replay.jobs)
        .filter_map(|(job, ran)| Some((job.waited_ms?, ran.waited_ms())))
        .collect();
    let over = |waits: &mut dyn Iterator<Item = i64>| waits.filter(|ms| *ms > 60_000).count();
    lines.push(format!(
        "jobs whose record says how long they waited ({}): {} waited over a minute in the replay, {} in the record; they waited {} in the replay, {} in the record",
        known.len(),
        over(&mut known.iter().map(|(_, ran)| *ran)),
        over(&mut known.iter().map(|(recorded, _)| *recorded)),
        hours(known.iter().map(|(_, ran)| *ran as f64).sum()),
        hours(known.iter().map(|(recorded, _)| *recorded as f64).sum()),
    ));
    lines.push(format!(
        "all jobs: {} waited over a minute in the replay, {} in all",
        over(&mut replay.jobs.iter().map(sim::Ran::waited_ms)),
        hours(replay.jobs.iter().map(|ran| ran.waited_ms() as f64).sum())
    ));
    let mut left = Vec::new();
    if record.unmeasured_steps > 0 {
        left.push(format!(
            "{} that have no CPU figures, which the replay leaves out",
            crate::text::plural(record.unmeasured_steps, "step")
        ));
    }
    if unbooked > 0 {
        left.push(format!(
            "{} that today's .app-build lists no cores for, which book what their measured runs kept busy, or 1 core when none was measured",
            crate::text::plural(unbooked, "job")
        ));
    }
    if !left.is_empty() {
        lines.push(format!("note: {}", left.join("; ")));
    }
    lines.join("\n")
}

#[cfg(test)]
#[path = "replay_tests.rs"]
mod tests;
