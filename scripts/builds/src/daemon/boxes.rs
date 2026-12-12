//! The cloud boxes' rows of the dashboard's hosts table, from what
//! `cloud_worker::load` read: each box's state, or its readings with the last
//! ten minutes of them for its chart and its load line.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::cloud_worker::load::{BoxLoad, Reading};
use crate::cloud_worker::state::{BoxState, State};
use crate::cloud_worker::worker_name;
use crate::daemon::actions::Slots;

/// The row's name when builds knows no box.
const ALL_BOXES: &str = "cloud";

/// How long a box's samples are kept, in seconds.
const KEPT_SECONDS: i64 = 600;

/// One row of the hosts table for a cloud box.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxRow {
    /// The box's name, `cloud-<n>`, or `cloud` for the one row when builds
    /// knows no box.
    pub name: String,
    pub shows: BoxShows,
}

/// What a box's row shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxShows {
    /// The words in place of the figures of a box that does not run.
    State(String),
    Running {
        read: BoxRead,
        /// The last ten minutes, the oldest first.
        history: Vec<BoxSample>,
    },
}

/// The last reading of a running box.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoxRead {
    Figures(BoxFigures),
    /// Why the box gave none.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxFigures {
    pub cores: u32,
    pub load: [f64; 3],
    pub cpu_percent: u32,
    pub memory_total_bytes: u64,
    pub memory_used_bytes: u64,
    /// The pages swapped per second over the last minute; None until there
    /// are two readings.
    pub swapping_per_second: Option<f64>,
    pub free_kib: u64,
}

/// One reading of a running box, for its chart and its load line.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoxSample {
    /// Seconds since 1970.
    pub at: i64,
    pub cores: u32,
    pub load_1: f64,
    pub cpu_percent: u32,
    /// The slots that ran actions; None when the scheduler's workers were not
    /// read or listed no worker of the box.
    pub busy: Option<u64>,
}

/// What the daemon keeps of each box from one reading to the next.
#[derive(Default)]
pub struct Boxes {
    history: HashMap<usize, VecDeque<BoxSample>>,
    swapped: HashMap<usize, VecDeque<(i64, u64)>>,
}

impl Boxes {
    /// The rows after <reading>, taken at <now>, or after why the boxes could
    /// not be read. <slots> is each host's slots by name; None while the
    /// scheduler's workers are not read.
    pub fn rows(
        &mut self,
        reading: Result<Reading, String>,
        now: i64,
        slots: Option<&BTreeMap<String, Slots>>,
    ) -> Vec<BoxRow> {
        let reading = match reading {
            Ok(reading) => reading,
            Err(why) => return all_boxes(format!("state unknown: {why}")),
        };
        let Some(state) = reading.state else {
            return all_boxes(unavailable("not set up"));
        };
        if state.boxes.is_empty() {
            return all_boxes(unavailable(no_box_why(&state)));
        }
        // A box that stopped starts afresh when it runs again.
        let runs = |number: &usize| {
            state.boxes.iter().any(|line| {
                line.report.number == *number && matches!(line.report.state, BoxState::Running(_))
            })
        };
        self.history.retain(|number, _| runs(number));
        self.swapped.retain(|number, _| runs(number));
        state
            .boxes
            .iter()
            .map(|line| {
                let number = line.report.number;
                let name = worker_name(number);
                let shows = match &line.report.state {
                    BoxState::Running(_) => {
                        let load = reading.loads.get(&number);
                        let busy = slots
                            .and_then(|slots| slots.get(&name))
                            .map(|slots| slots.running);
                        let read = match load {
                            Some(Ok(load)) => BoxRead::Figures(self.keep(number, now, load, busy)),
                            Some(Err(why)) => BoxRead::Failed(why.clone()),
                            None => BoxRead::Failed(format!("builds read nothing of {name}")),
                        };
                        BoxShows::Running {
                            read,
                            history: self.history(number, now),
                        }
                    }
                    other => BoxShows::State(other.words()),
                };
                BoxRow { name, shows }
            })
            .collect()
    }

    fn keep(&mut self, number: usize, now: i64, load: &BoxLoad, busy: Option<u64>) -> BoxFigures {
        self.history
            .entry(number)
            .or_default()
            .push_back(BoxSample {
                at: now,
                cores: load.cores,
                load_1: load.load[0],
                cpu_percent: load.cpu_percent,
                busy,
            });
        let swapped = self.swapped.entry(number).or_default();
        BoxFigures {
            cores: load.cores,
            load: load.load,
            cpu_percent: load.cpu_percent,
            memory_total_bytes: load.memory_total_bytes,
            memory_used_bytes: load.memory_used_bytes,
            swapping_per_second: super::hosts::swap_rate(swapped, now, load.swapped_pages),
            free_kib: load.free_kib,
        }
    }

    /// Box <number>'s samples of the ten minutes before <now>.
    fn history(&mut self, number: usize, now: i64) -> Vec<BoxSample> {
        let Some(kept) = self.history.get_mut(&number) else {
            return Vec::new();
        };
        while kept
            .front()
            .is_some_and(|sample| sample.at < now - KEPT_SECONDS)
        {
            kept.pop_front();
        }
        kept.iter().copied().collect()
    }
}

fn all_boxes(words: String) -> Vec<BoxRow> {
    vec![BoxRow {
        name: ALL_BOXES.to_string(),
        shows: BoxShows::State(words),
    }]
}

fn unavailable(why: &str) -> String {
    BoxState::Unavailable {
        why: why.to_string(),
    }
    .words()
}

/// Why a state file lists no box: what the job says keeps every box from
/// running, else what failed at its last look.
fn no_box_why(state: &State) -> &str {
    state
        .unavailable
        .as_deref()
        .or_else(|| state.failed.first().map(String::as_str))
        .unwrap_or("not set up")
}

#[cfg(test)]
#[path = "boxes_tests.rs"]
mod tests;
