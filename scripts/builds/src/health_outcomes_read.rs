//! Reads what `health_outcomes` measures: each project's lists, the worktrees
//! of its running items, each lane's queue and builds, and the history in the
//! stores' records of hook runs and app builds (the records `builds waits`
//! groups). Nothing here is written down: each run reads the records again.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::fail::{Context, Result};
use crate::health::Health;
use crate::health_outcomes::{
    BuildRun, Flow, InFlight, Lane, Measure, Usual, Worktree, flow_measures, in_flight_measures,
    lane_measures, usual_gap,
};
use crate::lists::derive::{FLOW_DAYS, item_times};
use crate::lists::store::{Loaded, Store};
use crate::places::Places;

const DAY: i64 = 86_400;

/// One titled group of measures: a project's, or the app lanes'.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Section {
    pub title: String,
    pub measures: Vec<Measure>,
}

/// What `builds health` prints first, and `--json` carries as `outcomes`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Outcomes {
    /// Each far measure, with the section it belongs to.
    pub far: Vec<String>,
    pub sections: Vec<Section>,
    /// Each host's cores in use of its total, or why health cannot say.
    pub hosts: Vec<String>,
}

impl Outcomes {
    /// <sections> with their far measures collected first.
    pub fn new(sections: Vec<Section>, hosts: Vec<String>) -> Outcomes {
        let far = sections
            .iter()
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
            sections,
            hosts,
        }
    }

    /// The lines of the report: the far measures, then each section's.
    pub fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.far.is_empty() {
            out.push("far from usual: nothing".to_string());
        } else {
            out.push("far from usual:".to_string());
            out.extend(self.far.iter().map(|line| format!("    {line}")));
        }
        for section in &self.sections {
            out.push(format!("{}:", section.title));
            out.extend(section.measures.iter().map(|m| format!("    {}", m.text)));
        }
        if !self.hosts.is_empty() {
            out.push("hosts:".to_string());
            out.extend(self.hosts.iter().map(|host| format!("    {host}")));
        }
        out
    }
}

/// The hook runs of <store> since <since>, as (worktree, start).
fn hook_runs(store: &Store, since: i64) -> Result<Vec<(String, i64)>> {
    let Some(conn) = crate::db::open_reader(&store.database())? else {
        return Ok(Vec::new());
    };
    let what = || format!("reading the hook runs of {}", store.project);
    let mut statement = conn
        .prepare("SELECT worktree, started_at FROM hook_runs WHERE started_at >= ?1")
        .context(what)?;
    let rows = statement
        .query_map([since], |row| Ok((row.get(0)?, row.get(1)?)))
        .context(what)?;
    rows.map(|row| row.context(what)).collect()
}

/// The runs of the app lane <lane> of <repo> since <since>, in every store
/// that holds the repo.
fn lane_runs(places: &Places, repo: &str, lane: &str, since: i64) -> Result<Vec<BuildRun>> {
    let mut runs = Vec::new();
    for path in crate::lists::store::databases_holding(places, repo)? {
        let Some(conn) = crate::db::open_reader(&path)? else {
            continue;
        };
        let what = || format!("reading the app builds in {}", path.display());
        let mut statement = conn
            .prepare(
                "SELECT r.started_at, r.wait_ms / 1000,
                        COALESCE((SELECT SUM(s.wall_ms) FROM app_build_steps s
                                  WHERE s.run_id = r.id), 0) / 1000
                 FROM app_build_runs r
                 WHERE r.repo = ?1 AND r.lane = ?2 AND r.started_at >= ?3",
            )
            .context(what)?;
        let rows = statement
            .query_map(rusqlite::params![repo, lane, since], |row| {
                Ok(BuildRun {
                    started_at: row.get(0)?,
                    waited: row.get(1)?,
                    ran: row.get(2)?,
                })
            })
            .context(what)?;
        for row in rows {
            runs.push(row.context(what)?);
        }
    }
    Ok(runs)
}

/// The items of <loaded> in flight at <now>, with the worktrees <health>
/// read for them.
fn in_flight(lists: &crate::lists::Lists, health: &Health, now: i64) -> Result<Vec<InFlight>> {
    let mut flying = Vec::new();
    for item in lists.items.iter().filter(|item| !item.running.is_empty()) {
        let Some(times) = item_times(lists, item, None)? else {
            continue;
        };
        let worktrees = item
            .running
            .iter()
            .filter_map(|running| health.worktree(&running.worktree))
            .map(|tree| {
                let ahead = tree.git.as_ref().ok().map(|git| &git.ahead[..]);
                Worktree {
                    label: tree.checkout.clone(),
                    moved_at: tree.moved_at.min(now),
                    last_commit: ahead.and_then(|ahead| ahead.first()).map(|c| c.time),
                    waiting: ahead.map_or(0, |ahead| ahead.len() as i64),
                }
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
            let since = now - FLOW_DAYS as i64 * DAY;
            Ok(Lane {
                name: format!("{repo} {lane}"),
                waiting,
                running,
                usual: Usual::of(&lane_runs(places, &repo, &lane, since)?),
            })
        })
        .collect()
}

/// The outcome measures of every project whose lists loaded, and of the app
/// lanes, at <now>.
pub fn read(
    places: &Places,
    loaded: &std::result::Result<Vec<Loaded>, String>,
    stores: &[Store],
    health: &Health,
    hosts: Vec<String>,
    now: i64,
) -> Result<Outcomes> {
    let since = now - FLOW_DAYS as i64 * DAY;
    let mut sections = Vec::new();
    for loaded in loaded.iter().flatten() {
        let Ok(lists) = &loaded.lists else {
            continue;
        };
        let flow = Flow::read(lists, now)?;
        let runs = stores
            .iter()
            .filter(|store| store.project == loaded.project)
            .map(|store| hook_runs(store, since))
            .collect::<Result<Vec<_>>>()?
            .concat();
        let mut measures = flow_measures(&flow, now);
        measures.extend(in_flight_measures(
            &in_flight(lists, health, now)?,
            &flow,
            usual_gap(&runs),
            now,
        ));
        sections.push(Section {
            title: loaded.project.clone(),
            measures,
        });
    }
    sections.push(Section {
        title: "app lanes".to_string(),
        measures: lane_measures(&lanes(places, health, now)?),
    });
    Ok(Outcomes::new(sections, hosts))
}

#[cfg(test)]
#[path = "health_outcomes_read_tests.rs"]
mod tests;
