//! The boxes' state, which the run job writes whole to
//! `cloud-worker.json` in the NativeLink service's folder, and `builds host
//! list` shows.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::fail::{Context, Result};
use crate::nativelink_workers::Worker;

/// The instance of a box that runs or starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    #[serde(rename = "type")]
    pub kind: String,
    pub instance: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum BoxState {
    Off,
    Starting(Live),
    Running(Live),
    Stopping,
    Unavailable { why: String },
}

impl BoxState {
    pub fn word(&self) -> &'static str {
        match self {
            BoxState::Off => "off",
            BoxState::Starting(_) => "starting",
            BoxState::Running(_) => "running",
            BoxState::Stopping => "stopping",
            BoxState::Unavailable { .. } => "unavailable",
        }
    }

    /// The word, with why after it when the box is unavailable.
    pub fn words(&self) -> String {
        match self {
            BoxState::Unavailable { why } => format!("{} ({why})", self.word()),
            _ => self.word().to_string(),
        }
    }

    /// The instance, while the box runs or starts.
    pub fn live(&self) -> Option<&Live> {
        match self {
            BoxState::Starting(live) | BoxState::Running(live) => Some(live),
            BoxState::Off | BoxState::Stopping | BoxState::Unavailable { .. } => None,
        }
    }
}

/// What a tick found of one box.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub number: usize,
    #[serde(flatten)]
    pub state: BoxState,
}

/// One box in the file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxLine {
    #[serde(flatten)]
    pub report: Report,
    /// When the state last changed, in seconds since 1970.
    pub changed: i64,
}

/// The file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// When the job last saw the boxes, in seconds since 1970.
    pub updated: i64,
    /// Why no box can run at all, when the job knows no box's state.
    pub unavailable: Option<String>,
    /// What failed at the job's last look.
    pub failed: Vec<String>,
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
                        .find(|line| line.report.number == report.number)
                });
                if let (Some(before), Some(was), Some(live)) = (before, was, report.state.live())
                    && was
                        .report
                        .state
                        .live()
                        .is_some_and(|ran| ran.instance == live.instance)
                {
                    hours += (seen.now - before.updated) as f64 / 3600.0;
                }
                let changed = was
                    .filter(|was| was.report.state == report.state)
                    .map_or(seen.now, |was| was.changed);
                BoxLine {
                    report: report.clone(),
                    changed,
                }
            })
            .collect();
        State {
            updated: seen.now,
            unavailable: seen.unavailable.map(str::to_string),
            failed: Vec::new(),
            boxes,
            month: seen.month.to_string(),
            hours,
            spot_price: seen
                .spot_price
                .or_else(|| before.and_then(|before| before.spot_price.clone())),
        }
    }

    /// The file's last contents with <why>, what kept a look from seeing the
    /// boxes.
    pub fn after_failure(file: &Path, why: String) -> Result<State> {
        let mut state = State::read(file)?.unwrap_or_default();
        state.failed = vec![why];
        Ok(state)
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

    /// The lines of `builds host list`: what failed at the job's last look,
    /// then each box's state, why when unavailable, its type while it runs
    /// and the slots in use that <workers>, the scheduler's, report; None when
    /// the scheduler does not answer.
    pub fn lines(&self, workers: Option<&[Worker]>) -> Vec<String> {
        let failed = self
            .failed
            .iter()
            .map(|why| format!("cloud boxes: the job's last look failed: {why}"));
        let mut lines: Vec<String> = failed.collect();
        if let Some(why) = &self.unavailable {
            lines.push(format!("cloud boxes: unavailable ({why})"));
        }
        for line in &self.boxes {
            let Report { number, state } = &line.report;
            let name = crate::cloud_worker::worker_name(*number);
            let mut said = format!("{name}: {}", state.words());
            if let Some(live) = state.live() {
                said.push_str(&format!(", {}", live.kind));
                match workers {
                    None => said.push_str(", slots unknown"),
                    Some(workers) => {
                        if let Some(worker) = workers.iter().find(|worker| worker.is_of(&name)) {
                            said.push_str(&format!(
                                ", {} of {} slots running",
                                worker.running_actions, worker.max_inflight_tasks
                            ));
                        }
                    }
                }
            }
            lines.push(said);
        }
        lines
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
