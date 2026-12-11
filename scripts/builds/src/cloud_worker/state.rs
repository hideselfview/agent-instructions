//! The boxes' state, which the run job writes whole to
//! `cloud-worker.json` in the NativeLink service's folder, and `builds host
//! list` shows.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fail::{Context, Result};
use crate::nativelink_workers::Worker;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BoxState {
    Off,
    Starting,
    Running,
    Stopping,
    Unavailable,
}

impl BoxState {
    pub fn word(self) -> &'static str {
        match self {
            BoxState::Off => "off",
            BoxState::Starting => "starting",
            BoxState::Running => "running",
            BoxState::Stopping => "stopping",
            BoxState::Unavailable => "unavailable",
        }
    }
}

/// What a tick found of one box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub number: usize,
    pub state: BoxState,
    /// Why an unavailable box is unavailable.
    pub why: Option<String>,
    /// The type and id of its instance while it runs or starts.
    pub live: Option<(String, String)>,
}

impl Report {
    pub fn idle(number: usize, state: BoxState) -> Report {
        Report {
            number,
            state,
            why: None,
            live: None,
        }
    }

    pub fn unavailable(number: usize, why: &str) -> Report {
        Report {
            why: Some(why.to_string()),
            ..Report::idle(number, BoxState::Unavailable)
        }
    }

    pub fn live(number: usize, state: BoxState, kind: &str, instance: &str) -> Report {
        Report {
            live: Some((kind.to_string(), instance.to_string())),
            ..Report::idle(number, state)
        }
    }
}

/// One box in the file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxLine {
    pub number: usize,
    pub state: BoxState,
    pub why: Option<String>,
    /// The instance's type and id, while the box runs or starts.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub instance: Option<String>,
    /// When the state or why last changed, in seconds since 1970.
    pub changed: i64,
}

/// The file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// When the job wrote it, in seconds since 1970.
    pub updated: i64,
    /// Why no box can run at all, when the job knows no box's state.
    pub unavailable: Option<String>,
    pub boxes: Vec<BoxLine>,
    /// The month of `hours`, `YYYY-MM`.
    pub month: String,
    /// The hours the boxes' instances ran in that month, all together.
    pub hours: f64,
    /// The last spot price of a running box's type, in dollars an hour.
    pub spot_price: Option<String>,
}

/// What one tick learned, for the next state.
pub struct Seen<'a> {
    pub now: i64,
    /// The month at `now`, `YYYY-MM`.
    pub month: &'a str,
    pub unavailable: Option<&'a str>,
    pub boxes: &'a [Report],
    /// The price read this tick, when one was.
    pub spot_price: Option<String>,
}

impl State {
    /// The state after <seen>, following <before>, the file's last contents.
    /// Each instance that ran at both adds the time between to the month's
    /// hours.
    pub fn after(before: Option<&State>, seen: Seen) -> State {
        let same_month = before.filter(|before| before.month == seen.month);
        let mut hours = same_month.map_or(0.0, |before| before.hours);
        let boxes = seen
            .boxes
            .iter()
            .map(|report| {
                let was = before.and_then(|before| {
                    before
                        .boxes
                        .iter()
                        .find(|line| line.number == report.number)
                });
                let (kind, instance) = report.live.clone().unzip();
                if let (Some(before), Some(was)) = (before, was)
                    && instance.is_some()
                    && was.instance == instance
                {
                    hours += (seen.now - before.updated) as f64 / 3600.0;
                }
                let changed = was
                    .filter(|was| was.state == report.state && was.why == report.why)
                    .map_or(seen.now, |was| was.changed);
                BoxLine {
                    number: report.number,
                    state: report.state,
                    why: report.why.clone(),
                    kind,
                    instance,
                    changed,
                }
            })
            .collect();
        State {
            updated: seen.now,
            unavailable: seen.unavailable.map(str::to_string),
            boxes,
            month: seen.month.to_string(),
            hours,
            spot_price: seen
                .spot_price
                .or_else(|| before.and_then(|before| before.spot_price.clone())),
        }
    }

    pub fn parse(json: &str, file: &Path) -> Result<State> {
        serde_json::from_str(json).context(|| format!("reading {}", file.display()))
    }

    /// The state the file <file> holds; None before the job first wrote it.
    pub fn read(file: &Path) -> Result<Option<State>> {
        crate::whole_file::read_if_present(file, |file| std::fs::read_to_string(file))?
            .map(|json| State::parse(&json, file))
            .transpose()
    }

    /// Writes the file whole.
    pub fn write(&self, file: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)
            .context(|| "writing the boxes' state".to_string())?;
        crate::whole_file::write(file, json + "\n")
    }

    /// The lines of `builds host list`: each box's state, why when
    /// unavailable, its type while it runs and the slots in use that
    /// <workers>, the scheduler's, report.
    pub fn lines(&self, workers: &[Worker]) -> Vec<String> {
        if let Some(why) = &self.unavailable {
            return vec![format!("cloud boxes: unavailable ({why})")];
        }
        self.boxes
            .iter()
            .map(|line| {
                let name = crate::cloud_worker::worker_name(line.number);
                let mut said = format!("{name}: {}", line.state.word());
                if let Some(why) = &line.why {
                    said.push_str(&format!(" ({why})"));
                }
                if let Some(kind) = &line.kind {
                    said.push_str(&format!(", {kind}"));
                }
                if let Some(worker) = workers.iter().find(|worker| worker.is_of(&name)) {
                    said.push_str(&format!(
                        ", {} of {} slots running",
                        worker.running_actions, worker.max_inflight_tasks
                    ));
                }
                said
            })
            .collect()
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
