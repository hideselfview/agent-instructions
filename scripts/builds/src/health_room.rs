//! The verdict of the load and memory flowchart that every health check runs:
//! look at each build Mac's load average and available memory, then decide
//! whether builds can run more there. It also checks each Mac against the
//! target that its CPU stays busy while work waits and no step waits on a
//! cold boot. `health_hosts` reads the Macs.

use crate::health::Advice;
use crate::health_hosts::{CPU_TARGET, Facts, Reading};
use crate::lists::derive::{ItemState, item_state};
use crate::lists::store::Loaded;

/// How many items a line names.
const SHOWN: usize = 3;

/// The work that could fill a Mac that has room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// The items ready with no agent, as `#N`, with the project when the
    /// reading holds more than one, in queue order.
    pub ready: Vec<String>,
    /// The app builds waiting in the lanes' queues.
    pub waiting_builds: usize,
    /// The items that wait in the backlog for the person to start.
    pub backlog: usize,
}

impl Work {
    /// The work of the projects in <loaded> and the <waiting> builds in the
    /// lanes' queues.
    pub fn read(loaded: &std::result::Result<Vec<Loaded>, String>, waiting: usize) -> Work {
        let all: Vec<_> = loaded
            .iter()
            .flatten()
            .filter_map(|loaded| loaded.lists.as_ref().ok())
            .collect();
        let mut work = Work {
            waiting_builds: waiting,
            ..Work::default()
        };
        for lists in &all {
            for item in &lists.items {
                match item_state(lists, item) {
                    ItemState::Ready => work.ready.push(if all.len() > 1 {
                        format!("{} {}", lists.project, item.id)
                    } else {
                        item.id.to_string()
                    }),
                    ItemState::Backlog => work.backlog += 1,
                    _ => {}
                }
            }
        }
        work
    }

    /// Whether any item is ready or any build waits.
    fn exists(&self) -> bool {
        !self.ready.is_empty() || self.waiting_builds > 0
    }

    /// "3 ready items (#4, #5, #6) and 1 waiting build".
    fn words(&self) -> String {
        let mut shown: Vec<&str> = self.ready.iter().take(SHOWN).map(String::as_str).collect();
        if self.ready.len() > SHOWN {
            shown.push("...");
        }
        let items = if shown.is_empty() {
            "no ready items".to_string()
        } else {
            format!(
                "{} ({})",
                crate::text::counted(self.ready.len(), "ready item", "ready items"),
                shown.join(", ")
            )
        };
        format!(
            "{items} and {}",
            crate::text::counted(self.waiting_builds, "waiting build", "waiting builds")
        )
    }
}

fn answered(readings: &[Reading]) -> impl Iterator<Item = &Facts> {
    readings.iter().filter_map(|reading| match reading {
        Reading::Answered(facts) => Some(facts),
        Reading::Silent { .. } => None,
    })
}

/// The Macs' room in words: "has 4.2 cores and 27.2 GiB free".
fn room_words(facts: &Facts) -> String {
    format!(
        "{} has room ({:.1} cores, {:.1} GiB free)",
        facts.name,
        facts.room_cores(),
        facts.free_gib()
    )
}

/// The one line that says which Mac has room and what could fill it, or
/// that no Mac has room.
pub fn verdict(readings: &[Reading], work: &Work) -> String {
    let rooms: Vec<String> = answered(readings)
        .filter(|facts| facts.has_room())
        .map(room_words)
        .collect();
    if rooms.is_empty() {
        "room: no Mac has room".to_string()
    } else {
        format!("room: {}; could take {}", rooms.join(", "), work.words())
    }
}

/// The needs-action lines of <readings>: a Mac with room beside ready work,
/// or beside an empty queue, and each miss of the CPU target or the boot
/// target while work is ready or builds wait.
pub fn findings(readings: &[Reading], work: &Work) -> Vec<Advice> {
    let mut out = Vec::new();
    for facts in answered(readings) {
        if facts.has_room() {
            out.push(Advice::said(if work.exists() {
                format!(
                    "{}: start ready work there; {} could fill it",
                    room_words(facts),
                    work.words()
                )
            } else {
                format!(
                    "{}: the queue is empty and the backlog holds {} for you to start",
                    room_words(facts),
                    crate::text::counted(work.backlog, "item", "items")
                )
            }));
        }
        if !work.exists() {
            continue;
        }
        if let Some((percent, samples)) = facts.cpu
            && percent < CPU_TARGET
        {
            out.push(Advice::said(format!(
                "{}: CPU use {percent}% over the last 15 minutes ({samples} samples), under the {CPU_TARGET}% target, while {} wait",
                facts.name,
                work.words()
            )));
        }
        if facts.boot_waits > 0 {
            out.push(Advice::said(format!(
                "{}: {} waited on a simulator boot in the last 15 minutes, while {} wait",
                facts.name,
                crate::text::counted(facts.boot_waits, "step", "steps"),
                work.words()
            )));
        }
    }
    out
}

#[cfg(test)]
#[path = "health_room_tests.rs"]
mod tests;
