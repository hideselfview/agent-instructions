//! The verdict of the load and memory flowchart that every health check runs:
//! look at each build Mac's load average and available memory, then decide
//! whether builds can run more there. It also checks each Mac against the
//! target that its CPU stays busy while work waits and no step waits on a
//! cold boot. `health_hosts` reads the Macs.

use crate::health::{Advice, Finding, FindingKind, Health};
use crate::health_hosts::{CPU_TARGET, Facts, Reading};
use crate::lists::derive::{ItemState, item_state};
use crate::lists::store::Loaded;

/// How many items a line names.
const SHOWN: usize = 3;

/// The work that could fill a Mac that has room.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// The items ready with no agent, in queue order, named as the "ready
    /// with no agent" line names them.
    pub ready: Vec<String>,
    /// The app builds waiting in the lanes' queues.
    pub waiting_builds: usize,
    /// The items that wait in the backlog for the person to start.
    pub backlog: usize,
    /// Each project's lists, or the lists as a whole, that builds could not
    /// read, so that `ready` and `backlog` leave out its items.
    pub unread: Vec<String>,
}

impl Work {
    /// The work of <health> (its findings of ready items and its lanes'
    /// queues) and the backlog of the projects in <loaded>.
    pub fn read(loaded: &std::result::Result<Vec<Loaded>, String>, health: &Health) -> Work {
        let mut work = Work {
            ready: crate::health_actions::ready_names(&health.findings),
            waiting_builds: health.queues.iter().map(|queue| queue.queue.len()).sum(),
            ..Work::default()
        };
        match loaded {
            Err(error) => work.unread.push(error.clone()),
            Ok(loaded) => {
                for project in loaded {
                    match &project.lists {
                        Ok(lists) => {
                            work.backlog += lists
                                .items
                                .iter()
                                .filter(|item| item_state(lists, item) == ItemState::Backlog)
                                .count();
                        }
                        Err(error) => work.unread.push(format!("{}: {error}", project.project)),
                    }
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

/// The Mac's room in words: "m1 has room (4.2 cores, 27.2 GiB free)".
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
/// target while work is ready or builds wait. Each stays one finding while it
/// says the same of the same Mac, whatever its numbers and items.
pub fn findings(readings: &[Reading], work: &Work) -> Vec<Finding> {
    let mut out = Vec::new();
    for facts in answered(readings) {
        let mut said = |what: &str, text: String| {
            out.push(Finding::identified(
                FindingKind::Host,
                Advice::said(text),
                format!("{what} {}", facts.name),
            ));
        };
        if facts.has_room() {
            let (what, text) = if work.exists() {
                (
                    "room beside ready work",
                    format!(
                        "{}: start ready work there; {} could fill it",
                        room_words(facts),
                        work.words()
                    ),
                )
            } else if !work.unread.is_empty() {
                (
                    "room beside unread lists",
                    format!(
                        "{}: builds could not read the lists ({}), so it cannot tell what could fill it",
                        room_words(facts),
                        work.unread.join("; ")
                    ),
                )
            } else {
                (
                    "room beside an empty queue",
                    format!(
                        "{}: the queue is empty and the backlog holds {} for you to start",
                        room_words(facts),
                        crate::text::counted(work.backlog, "item", "items")
                    ),
                )
            };
            said(what, text);
        }
        if !work.exists() {
            continue;
        }
        if let Some((percent, samples)) = facts.cpu
            && percent < CPU_TARGET
        {
            said(
                "CPU under target",
                format!(
                    "{}: CPU use {percent}% over the last 15 minutes ({samples} samples), under the {CPU_TARGET}% target, while {} wait",
                    facts.name,
                    work.words()
                ),
            );
        }
        if facts.boot_waits > 0 {
            said(
                "boot waits",
                format!(
                    "{}: {} waited on a simulator boot in the last 15 minutes, while {} wait",
                    facts.name,
                    crate::text::counted(facts.boot_waits, "step", "steps"),
                    work.words()
                ),
            );
        }
    }
    out
}

#[cfg(test)]
#[path = "health_room_tests.rs"]
mod tests;
