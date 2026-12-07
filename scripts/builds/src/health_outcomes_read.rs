//! Reads the report of `builds health` about how work moves (`Outcomes`): the
//! measures far from usual, and one line for each project about now and one
//! about what changed since the caller's last run. The facts come from each
//! project's lists and from the records that builds keeps in its store; each
//! record's module reads its own rows (land_run.rs, app_timing.rs and the
//! others), and nothing here is written down: each run reads the records
//! again. Every measure is computed, and only the far ones are printed.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::card_state::Stretch;
use crate::claim::Note;
use crate::fail::Result;
use crate::health::Health;
use crate::health_outcomes::{
    BuildRun, Commits, Flow, InFlight, Lane, Measure, Running, Usual, Worktree, flow_measures,
    history_start, in_flight_measures, lane_measures, median, memory_measures, review_measures,
    stack_measure, usual_gap,
};
use crate::health_rates::{
    Clock, count_measure, hour_count, median_measure, share_measure, state_measure, time_measure,
};
use crate::health_since::{Happened, since_line};
use crate::lists::derive::item_times;
use crate::lists::store::{Loaded, Store};
use crate::lists::{How, Lists, Record};
use crate::places::Places;

/// One titled group of measures: a project's, or the app lanes'.
struct Section {
    title: String,
    measures: Vec<Measure>,
}

/// The line of a measure far from its usual value, with the section it
/// belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FarLine {
    /// What the line is about (`Measure::identity`), within its section.
    pub identity: String,
    pub text: String,
}

/// What `builds health` prints about how work moves, and the dashboard's
/// health reading carries: each measure far from its usual value, one line
/// for each project about now, and one for each project about what changed
/// since the caller's last run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcomes {
    /// Each far measure.
    pub far: Vec<FarLine>,
    /// One line for each project.
    pub now: Vec<String>,
    /// When the window of `since` began, seconds since 1970.
    pub since_from: i64,
    /// One line for each project.
    pub since: Vec<String>,
}

impl FarLine {
    /// The line as `builds health` prints it.
    pub fn line(&self) -> String {
        format!("far from usual: {}", self.text)
    }
}

impl Outcomes {
    /// The report of the far measures of <sections>, and the lines <now> and
    /// <since>.
    fn new(
        sections: &[Section],
        now: Vec<String>,
        since_from: i64,
        since: Vec<String>,
    ) -> Outcomes {
        let far = sections
            .iter()
            .flat_map(|section| {
                section
                    .measures
                    .iter()
                    .filter(|m| m.far)
                    .map(|measure| FarLine {
                        identity: format!("{}: {}", section.title, measure.identity),
                        text: format!("{}: {}", section.title, measure.text.trim_start()),
                    })
            })
            .collect();
        Outcomes {
            far,
            now,
            since_from,
            since,
        }
    }

    /// The lines of the report, in this order: each far measure, each
    /// project's line for now, and each project's line for since the last
    /// check. A report with no far measure prints no line for them.
    pub fn lines(&self) -> Vec<String> {
        let labeled = |label: &str, lines: &[String]| {
            lines
                .iter()
                .map(|line| format!("{label}: {line}"))
                .collect::<Vec<_>>()
        };
        let mut out: Vec<String> = self.far.iter().map(FarLine::line).collect();
        out.extend(labeled("now", &self.now));
        out.extend(labeled("since the last check", &self.since));
        out
    }
}

/// One project's store, open to read, with its lists.
struct Project<'a> {
    name: &'a str,
    lists: &'a Lists,
    conn: crate::db::Held,
    path: std::path::PathBuf,
}

/// The usual time a question waits for an answer: the median over the
/// questions answered since <from>.
fn usual_answer(lists: &Lists, from: i64) -> Option<i64> {
    median(
        &lists
            .closed
            .iter()
            .filter_map(|closed| match (&closed.record, &closed.how) {
                (Record::Question(question), How::Answered(_)) if closed.closed.at >= from => {
                    Some(closed.closed.at - question.opened.at)
                }
                _ => None,
            })
            .collect::<Vec<_>>(),
    )
}

/// The items of <project> in flight at <now>, with the worktrees <health>
/// read for them.
fn in_flight(project: &Project, health: &Health) -> Result<Vec<InFlight>> {
    let mut flying = Vec::new();
    for item in project
        .lists
        .items
        .iter()
        .filter(|item| !item.running.is_empty())
    {
        let Some(times) = item_times(project.lists, item, None)? else {
            continue;
        };
        let worktrees = item
            .running
            .iter()
            .filter_map(|running| health.worktree(&running.worktree))
            .map(|tree| Worktree {
                label: tree.checkout.clone(),
                held: match &tree.claim.note {
                    Some(Note::Held(why)) => Some(why.clone()),
                    _ => None,
                },
                moved_at: tree.moved_at,
                commits: tree
                    .git
                    .as_ref()
                    .map(|git| Commits {
                        last: git.ahead.first().map(|commit| commit.time),
                        waiting: git.ahead.len() as i64,
                    })
                    .map_err(Clone::clone),
            })
            .collect();
        flying.push(InFlight {
            id: item.id.to_string(),
            title: item.title.clone(),
            first: times.first,
            worktrees,
        });
    }
    Ok(flying)
}

/// The runs of the app lane <lane> of <repo> since <since>, in every store
/// that holds the repo.
fn lane_runs(places: &Places, repo: &str, lane: &str, since: i64) -> Result<Vec<BuildRun>> {
    let mut runs = Vec::new();
    for path in crate::lists::store::databases_holding(places, repo)? {
        let Some(conn) = crate::db::open_reader(&path)? else {
            continue;
        };
        runs.extend(
            crate::app_timing::lane_runs(&conn, repo, lane, since, &path)?
                .into_iter()
                .map(|(started_at, waited, ran)| BuildRun {
                    started_at,
                    waited,
                    ran,
                }),
        );
    }
    Ok(runs)
}

/// The lanes of <health>: each lane's queued builds and the builds that hold
/// its checkouts, with what is usual in the lane.
fn lanes(places: &Places, health: &Health, now: i64) -> Result<Vec<Lane>> {
    let mut by_lane: BTreeMap<(String, String), (Vec<i64>, Vec<Running>)> = BTreeMap::new();
    for queue in &health.queues {
        by_lane
            .entry((queue.repo.clone(), queue.lane.word().to_string()))
            .or_default()
            .0
            .extend(queue.queue.iter().map(|queued| queued.minutes * 60));
    }
    for lock in &health.locks {
        if let Some(holder) = &lock.holder {
            by_lane
                .entry((lock.repo.clone(), lock.lane.word().to_string()))
                .or_default()
                .1
                .push(Running {
                    build: format!("{} pid {}", lock.checkout, holder.pid),
                    seconds: holder.minutes * 60,
                });
        }
    }
    by_lane
        .into_iter()
        .map(|((repo, lane), (waiting, running))| {
            let since = history_start(now);
            Ok(Lane {
                name: format!("{repo} {lane}"),
                waiting,
                running,
                usual: Usual::of(&lane_runs(places, &repo, &lane, since)?),
            })
        })
        .collect()
}

/// What changed in <project> since <from>.
fn happened(project: &Project, from: i64, running: &[String]) -> Result<Happened> {
    let db = &project.conn;
    let mut ended_without_landing = Vec::new();
    for agent in crate::agent_record::read_all(db)? {
        let last = crate::agent_record::processes(db, &agent.session)?
            .last()
            .and_then(|row| row.ended);
        let ended = !running.contains(&agent.session) && last.is_some_and(|(at, _)| at >= from);
        let open: Vec<String> = agent
            .items
            .iter()
            .filter(|id| project.lists.items.iter().any(|item| item.id.0 == **id))
            .map(|id| format!("#{id}"))
            .collect();
        if ended && !open.is_empty() {
            ended_without_landing.push(format!("{} with {}", agent.session, open.join(" ")));
        }
    }
    Ok(Happened {
        landed: project
            .lists
            .closed
            .iter()
            .filter_map(|closed| match (&closed.record, &closed.how) {
                (Record::Item(item), How::Landed(_)) if closed.closed.at >= from => {
                    Some(item.id.to_string())
                }
                _ => None,
            })
            .collect(),
        failed_landings: crate::land_run::failed_since(db, from)?,
        app_builds: crate::app_timing::runs_since(db, from, &project.path)?,
        cargo_runs: crate::cargo_run_outcome::runs_since(db, from)?,
        ended_without_landing,
    })
}

/// The line about now for <project>: the items in flight, the app builds that
/// wait in the project's repos' lanes, the questions that wait on the person,
/// and the items landed this hour against the usual hour.
fn now_line(
    project: &Project,
    repos: &[String],
    flying: usize,
    health: &Health,
    flow: &Flow,
    clock: Clock,
) -> String {
    let waiting: usize = health
        .queues
        .iter()
        .filter(|queue| repos.contains(&queue.repo))
        .map(|queue| queue.queue.len())
        .sum();
    let (landed, usual) = hour_count(
        &flow.landed.iter().map(|(at, _)| *at).collect::<Vec<_>>(),
        clock,
    );
    format!(
        "{}: {} in flight, {} waiting, {} wait on you, {landed} landed this hour (usual {})",
        project.name,
        flying,
        crate::text::counted(waiting, "build", "builds"),
        crate::text::counted(project.lists.questions.len(), "question", "questions"),
        usual.map_or("none recorded yet".to_string(), |usual| usual.to_string())
    )
}

/// The rates of <project> at <clock>.
fn rates(
    project: &Project,
    flow: &Flow,
    stretches: &[Stretch],
    clock: Clock,
) -> Result<Vec<Measure>> {
    let db = &project.conn;
    let from = clock.history_from;
    let mut out = flow_measures(flow, clock.now);
    out.push(count_measure(
        "items landed",
        &flow.landed.iter().map(|(at, _)| *at).collect::<Vec<_>>(),
        clock,
    ));
    out.push(time_measure(
        "start to landing",
        &flow
            .landed
            .iter()
            .map(|(at, took)| (*at, *took))
            .collect::<Vec<_>>(),
        clock,
    ));
    out.push(time_measure(
        "review turnaround, from run to last settle",
        &crate::review::record::turnarounds_since(db, from)?,
        clock,
    ));
    out.push(median_measure(
        "review rounds for each landed branch",
        &crate::review::record::rounds_per_landing(db, from)?,
        clock,
        &|rounds| rounds.to_string(),
        &|now, usual| crate::health_outcomes::far_count(now, usual),
    ));
    let findings = crate::review::record::findings_since(db, from)?;
    out.push(share_measure(
        "findings confirmed of those settled",
        &findings
            .iter()
            .filter_map(|finding| {
                let (how, at) = finding.settled.as_ref()?;
                Some((*at, how == "confirmed"))
            })
            .collect::<Vec<_>>(),
        clock,
        false,
    ));
    let builds = crate::app_timing::runs_since(db, from, &project.path)?;
    out.push(count_measure(
        "app builds",
        &builds.iter().map(|run| run.started_at).collect::<Vec<_>>(),
        clock,
    ));
    out.push(share_measure(
        "app builds that failed",
        &builds
            .iter()
            .map(|run| (run.started_at, run.failed))
            .collect::<Vec<_>>(),
        clock,
        true,
    ));
    out.push(time_measure(
        "app build queue wait",
        &builds
            .iter()
            .map(|run| (run.started_at, run.waited))
            .collect::<Vec<_>>(),
        clock,
    ));
    out.push(share_measure(
        "test runs that failed",
        &crate::cargo_run_outcome::runs_since(db, from)?
            .iter()
            .map(|run| (run.started_at, run.failed))
            .collect::<Vec<_>>(),
        clock,
        true,
    ));
    out.push(share_measure(
        "commit hook runs that failed",
        &crate::hook_stats::passes_since(db, from, &project.path)?
            .into_iter()
            .map(|(at, passed)| (at, !passed))
            .collect::<Vec<_>>(),
        clock,
        true,
    ));
    out.push(state_measure(stretches, clock));
    Ok(out)
}

/// The load for each core of each host in <rows> (host, when, load in
/// thousandths) against that host's own usual, one measure for each host.
fn host_load_measures(rows: &[(String, i64, i64)], clock: Clock) -> Vec<Measure> {
    let mut names: Vec<&String> = rows.iter().map(|(host, _, _)| host).collect();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|host| {
            let own: Vec<(i64, i64)> = rows
                .iter()
                .filter(|(name, _, _)| name == host)
                .map(|(_, at, load)| (*at, *load))
                .collect();
            median_measure(
                &format!("{host}: load for each core"),
                &own,
                clock,
                &|thousandths| format!("{:.2}", thousandths as f64 / 1000.0),
                &|now, usual| usual.is_some_and(|usual| now >= usual * 2 && now - usual >= 1000),
            )
        })
        .collect()
}

/// The usual review turnaround of <db>'s project at <now>: the median seconds
/// from a review run to its last settle, over the history the usual values
/// come from; None when it records none.
pub fn usual_turnaround(db: &rusqlite::Connection, now: i64) -> Result<Option<i64>> {
    let turnarounds = crate::review::record::turnarounds_since(db, history_start(now))?;
    Ok(median(
        &turnarounds
            .iter()
            .map(|(_, secs)| *secs)
            .collect::<Vec<_>>(),
    ))
}

/// The views at <now>. <since_from> is when the caller's last run was, or
/// None for a caller with no earlier run, which gets the last hour.
pub fn read(
    places: &Places,
    loaded: &std::result::Result<Vec<Loaded>, String>,
    stores: &[Store],
    health: &Health,
    since_from: Option<i64>,
    now: i64,
) -> Result<Outcomes> {
    let from = history_start(now);
    let since_from = since_from.unwrap_or(now - 3600).max(from);
    let day = crate::text::local_day(now);
    let Some(midnight) = crate::text::local_start_of(&day) else {
        crate::fail!("today, {day}, has no local midnight");
    };
    let clock = Clock {
        now,
        midnight,
        history_from: from,
    };
    let running: Vec<String> = crate::claude_sessions::running_sessions(places)?
        .into_iter()
        .map(|session| session.session_id)
        .collect();
    let (mut sections, mut now_lines, mut since_lines) = (Vec::new(), Vec::new(), Vec::new());
    let mut hosts = Vec::new();
    // Each store keeps the host samples from its own start and may have missed
    // some writes, so the samples of every store are read and joined.
    let mut host_loads = std::collections::BTreeSet::new();
    for loaded in loaded.iter().flatten() {
        let Ok(lists) = &loaded.lists else {
            continue;
        };
        let Some(store) = stores.iter().find(|store| store.project == loaded.project) else {
            crate::fail!(
                "project {} loaded, but no store of it was found",
                loaded.project
            );
        };
        let path = store.database();
        let Some(conn) = crate::db::open_reader(&path)? else {
            crate::fail!(
                "project {} loaded, but {} does not exist",
                loaded.project,
                path.display()
            );
        };
        let project = Project {
            name: &loaded.project,
            lists,
            conn,
            path,
        };
        let flow = Flow::read(lists, now)?;
        let stretches = crate::card_state::stretches_since(&project.conn, from, now)?;
        let gap = usual_gap(&crate::hook_stats::run_starts(
            &project.conn,
            from,
            &project.path,
        )?);
        let flying = in_flight(&project, health)?;
        let mut measures = in_flight_measures(&flying, &flow, gap, now);
        let waits = crate::review::judge_told::waits(&project.conn)?;
        measures.extend(review_measures(
            &waits.settle,
            &waits.answer,
            usual_turnaround(&project.conn, now)?,
            now,
        ));
        measures.push(stack_measure(
            &lists
                .questions
                .iter()
                .map(|question| question.opened.at)
                .collect::<Vec<_>>(),
            usual_answer(lists, from),
            now,
        ));
        sections.push(Section {
            title: project.name.to_string(),
            measures,
        });
        sections.push(Section {
            title: project.name.to_string(),
            measures: rates(&project, &flow, &stretches, clock)?,
        });
        now_lines.push(now_line(
            &project,
            &store.repos()?,
            flying.len(),
            health,
            &flow,
            clock,
        ));
        since_lines.push(since_line(
            project.name,
            &happened(&project, since_from, &running)?,
        ));
        hosts.extend(memory_measures(&crate::host_sample::latest(&project.conn)?));
        host_loads.extend(crate::host_sample::host_loads_since(&project.conn, from)?);
    }
    sections.push(Section {
        title: "app lanes".to_string(),
        measures: lane_measures(&lanes(places, health, now)?),
    });
    hosts.extend(host_load_measures(
        &host_loads.into_iter().collect::<Vec<_>>(),
        clock,
    ));
    hosts.sort_by(|a, b| a.text.cmp(&b.text));
    hosts.dedup_by(|a, b| a.text == b.text);
    sections.push(Section {
        title: "hosts".to_string(),
        measures: hosts,
    });
    Ok(Outcomes::new(&sections, now_lines, since_from, since_lines))
}

#[cfg(test)]
#[path = "health_outcomes_read_tests.rs"]
mod tests;
