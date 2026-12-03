//! Reads the views of `builds health` (`Outcomes`): the measures far from
//! usual, what is happening now, what changed since the caller's last run and
//! the rates. The facts come from each project's lists and from the records
//! that builds keeps in its store; each record's module reads its own rows
//! (card_state.rs, land_run.rs, app_timing.rs and the others), and nothing
//! here is written down: each run reads the records again.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::fail::Result;
use crate::health::Health;
use crate::health_outcomes::{
    BuildRun, Commits, Flow, InFlight, Lane, Measure, Usual, Usuals, Worktree, flow_measures,
    history_start, in_flight_measures, lane_measures, median, memory_measures, review_measures,
    stack_measure, usual_gap,
};
use crate::health_rates::{
    Clock, Stretch, count_measure, median_measure, share_measure, state_measure, time_measure,
    usual_stretch,
};
use crate::health_since::{Happened, since_measures};
use crate::lists::derive::item_times;
use crate::lists::store::{Loaded, Store};
use crate::lists::{How, Lists, Record};
use crate::places::Places;
use crate::text::DAY;

/// One titled group of measures: a project's, or the app lanes'.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub title: String,
    pub measures: Vec<Measure>,
}

/// The views `builds health` prints and the dashboard draws, in this order:
/// each measure far from its usual value, what is happening now, what
/// changed since the caller's last run, and the rates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcomes {
    /// Each far measure, with the section it belongs to.
    pub far: Vec<String>,
    pub now: Vec<Section>,
    /// When the window of `since` began, seconds since 1970.
    pub since_from: i64,
    pub since: Vec<Section>,
    pub rates: Vec<Section>,
}

impl Outcomes {
    /// The views of <now>, <since> and <rates>, with their far measures
    /// collected first.
    pub fn new(
        now: Vec<Section>,
        since_from: i64,
        since: Vec<Section>,
        rates: Vec<Section>,
    ) -> Outcomes {
        let far = now
            .iter()
            .chain(&rates)
            .flat_map(|section| {
                section
                    .measures
                    .iter()
                    .filter(|m| m.far)
                    .map(|measure| format!("{}: {}", section.title, measure.text.trim_start()))
            })
            .collect();
        Outcomes {
            far,
            now,
            since_from,
            since,
            rates,
        }
    }

    /// The lines of the report: the four views in their fixed order.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.far.is_empty() {
            out.push("far from usual: nothing".to_string());
        } else {
            out.push("far from usual:".to_string());
            out.extend(self.far.iter().map(|line| format!("    {line}")));
        }
        for (view, sections) in [
            ("now", &self.now),
            ("since the last check", &self.since),
            ("rates", &self.rates),
        ] {
            out.push(format!("{view}:"));
            for section in sections {
                out.push(format!("  {}:", section.title));
                out.extend(section.measures.iter().map(|m| format!("    {}", m.text)));
            }
        }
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

/// The words for the agent that works on item <id>: whether it runs and how
/// full its context is.
fn agent_words(agents: &[crate::agent_record::Agent], running: &[String], id: u32) -> String {
    match agents.iter().rev().find(|agent| agent.items.contains(&id)) {
        None => "no agent recorded".to_string(),
        Some(agent) => format!(
            "agent {} ({})",
            if running.contains(&agent.session) {
                "running"
            } else {
                "ended"
            },
            crate::agent_list::context_words(agent.context)
        ),
    }
}

/// The items of <project> in flight at <now>, with the worktrees <health>
/// read for them.
fn in_flight(project: &Project, health: &Health, running: &[String]) -> Result<Vec<InFlight>> {
    let agents = crate::agent_record::read_all(&project.conn)?;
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
            agent: agent_words(&agents, running, item.id.0),
            state: crate::card_state::current_of(&project.conn, item.id)?,
            worktrees,
        });
    }
    Ok(flying)
}

/// The stretches the cards spent in each state since <from>, as (state,
/// start, end); a worktree's last row ends at <now>. The second list leaves
/// out each worktree's last row, which has not ended.
fn stretches(project: &Project, from: i64, now: i64) -> Result<(Vec<Stretch>, Vec<Stretch>)> {
    let rows = crate::card_state::rows_since(&project.conn, from)?;
    let (mut all, mut ended) = (Vec::new(), Vec::new());
    for (at, row) in rows.iter().enumerate() {
        let next = rows
            .get(at + 1)
            .filter(|next| next.0 == row.0)
            .map(|next| next.1);
        all.push((row.2.clone(), row.1, next.unwrap_or(now)));
        if let Some(next) = next {
            ended.push((row.2.clone(), row.1, next));
        }
    }
    Ok((all, ended))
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
    let mut by_lane: BTreeMap<(String, String), (Vec<i64>, Vec<i64>)> = BTreeMap::new();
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
                .push(holder.minutes * 60);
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
    let (mut started, mut ended_count, mut ended_without_landing) = (0, 0, Vec::new());
    for agent in crate::agent_record::read_all(db)? {
        started += usize::from(agent.started_at >= from);
        let last = crate::agent_record::processes(db, &agent.session)?
            .last()
            .and_then(|row| row.ended);
        let ended = !running.contains(&agent.session) && last.is_some_and(|(at, _)| at >= from);
        ended_count += usize::from(ended);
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
        landings: crate::land_run::runs_since(db, from)?,
        review_runs: crate::review::record::review_runs_since(db, from)?.len(),
        findings: crate::review::record::findings_since(db, from)?,
        app_builds: crate::app_timing::runs_since(db, from, &project.path)?,
        cargo_runs: crate::cargo_run_outcome::runs_since(db, from)?,
        agents_started: started,
        agents_ended: ended_count,
        ended_without_landing,
        stopped: crate::lists::running::stopped_since(db, from)?
            .into_iter()
            .map(|(id, _)| format!("#{id}"))
            .collect(),
        added: crate::lists::item_event::added_since(db, from)?
            .into_iter()
            .map(|id| format!("#{id}"))
            .collect(),
    })
}

/// The rates of <project> at <clock>.
fn rates(project: &Project, flow: &Flow, all: &[Stretch], clock: Clock) -> Result<Vec<Measure>> {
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
                Some((
                    finding.settled_at?,
                    finding.settled.as_deref() == Some("confirmed"),
                ))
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
    out.push(state_measure(all, clock));
    out.push(median_measure(
        "host load for each core",
        &crate::host_sample::loads_since(db, from)?,
        clock,
        &|thousandths| format!("{:.2}", thousandths as f64 / 1000.0),
        &|now, usual| usual.is_some_and(|usual| now >= usual * 2 && now - usual >= 1000),
    ));
    Ok(out)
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
    let midnight = crate::text::local_start_of(&crate::text::local_day(now)).unwrap_or(now - DAY);
    let clock = Clock {
        now,
        midnight,
        history_from: from,
    };
    let running: Vec<String> = crate::claude_sessions::running_now(&places.claude_sessions())
        .map(|sessions| {
            sessions
                .into_iter()
                .map(|session| session.session_id)
                .collect()
        })
        .unwrap_or_default();
    let (mut now_view, mut since_view, mut rates_view) = (Vec::new(), Vec::new(), Vec::new());
    let mut hosts = health
        .reserved_cores
        .iter()
        .map(|line| Measure {
            text: line.clone(),
            far: false,
        })
        .collect::<Vec<_>>();
    for loaded in loaded.iter().flatten() {
        let Ok(lists) = &loaded.lists else {
            continue;
        };
        let Some(store) = stores.iter().find(|store| store.project == loaded.project) else {
            continue;
        };
        let path = store.database();
        let Some(conn) = crate::db::open_reader(&path)? else {
            continue;
        };
        let project = Project {
            name: &loaded.project,
            lists,
            conn,
            path,
        };
        let flow = Flow::read(lists, now)?;
        let (all, ended) = stretches(&project, from, now)?;
        let usuals = Usuals {
            gap: usual_gap(&crate::hook_stats::run_starts(
                &project.conn,
                from,
                &project.path,
            )?),
            stay: usual_stretch(&ended),
        };
        let mut measures =
            in_flight_measures(&in_flight(&project, health, &running)?, &flow, &usuals, now);
        let waits = crate::review::judge_told::waits(&project.conn)?;
        let turnarounds = crate::review::record::turnarounds_since(&project.conn, from)?;
        measures.extend(review_measures(
            &waits.settle,
            &waits.answer,
            median(
                &turnarounds
                    .iter()
                    .map(|(_, secs)| *secs)
                    .collect::<Vec<_>>(),
            ),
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
        now_view.push(Section {
            title: project.name.to_string(),
            measures,
        });
        since_view.push(Section {
            title: project.name.to_string(),
            measures: since_measures(&happened(&project, since_from, &running)?, since_from, now),
        });
        rates_view.push(Section {
            title: project.name.to_string(),
            measures: rates(&project, &flow, &all, clock)?,
        });
        hosts.extend(memory_measures(&crate::host_sample::latest(&project.conn)?));
    }
    now_view.push(Section {
        title: "app lanes".to_string(),
        measures: lane_measures(&lanes(places, health, now)?),
    });
    hosts.sort_by(|a, b| a.text.cmp(&b.text));
    hosts.dedup_by(|a, b| a.text == b.text);
    now_view.push(Section {
        title: "hosts".to_string(),
        measures: hosts,
    });
    Ok(Outcomes::new(now_view, since_from, since_view, rates_view))
}

#[cfg(test)]
#[path = "health_outcomes_read_tests.rs"]
mod tests;
