//! The rates of `builds health`: how often work moves, this hour and today
//! against the same hours of the days before. Each rate is a count of events,
//! a median time or a share of failures over a window that ends now (the last
//! hour, or the day so far) and over the same window ending the same moment
//! on each earlier day that the history covers. The usual is the median of
//! those earlier windows, and a rate far from it in the bad direction is
//! marked, as for every measure (`health_outcomes`).

use std::collections::BTreeMap;

use crate::card_state::Stretch;
use crate::health_outcomes::{Measure, far_time, median};
use crate::text::{DAY, duration};

const HOUR: i64 = 3600;
/// Fewer events in a window than this make a rate too noisy to mark.
const MIN_EVENTS: i64 = 4;
/// A share is far from usual when it is this many points over it.
const FAR_POINTS: i64 = 20;

/// The moments a rate reads: now, the start of today, and the start of the
/// history, which no window reaches before.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub now: i64,
    pub midnight: i64,
    pub history_from: i64,
}

impl Clock {
    /// The windows (end, length) of this hour and today.
    fn windows(self) -> [(i64, i64); 2] {
        [(self.now, HOUR), (self.now, self.now - self.midnight)]
    }

    /// The same window as (<end>, <len>) on earlier day <back>, when the
    /// history covers it.
    fn earlier(self, (end, len): (i64, i64), back: i64) -> Option<(i64, i64)> {
        let end = end - back * DAY;
        (end - len >= self.history_from).then_some((end, len))
    }

    fn earlier_windows(self, window: (i64, i64)) -> Vec<(i64, i64)> {
        (1..=crate::lists::derive::FLOW_DAYS as i64)
            .filter_map(|back| self.earlier(window, back))
            .collect()
    }
}

fn within<T: Copy>(rows: &[(i64, T)], (end, len): (i64, i64)) -> Vec<T> {
    rows.iter()
        .filter(|(at, _)| *at > end - len && *at <= end)
        .map(|(_, value)| *value)
        .collect()
}

/// How many of <events> (the moments something happened) fall in this hour
/// and today, each with the usual: the median over the same windows of the
/// earlier days, None when the history covers none.
fn count_figures(events: &[i64], clock: Clock) -> [(i64, Option<i64>); 2] {
    let rows: Vec<(i64, ())> = events.iter().map(|at| (*at, ())).collect();
    let counts = |window| within(&rows, window).len() as i64;
    clock.windows().map(|window| {
        let usual = median(
            &clock
                .earlier_windows(window)
                .into_iter()
                .map(counts)
                .collect::<Vec<_>>(),
        );
        (counts(window), usual)
    })
}

/// How many of <events> fall in this hour, and the usual for an hour.
pub fn hour_count(events: &[i64], clock: Clock) -> (i64, Option<i64>) {
    count_figures(events, clock)[0]
}

/// <label>: events per window. <events> are the moments something happened;
/// far from usual is far fewer.
pub fn count_measure(label: &str, events: &[i64], clock: Clock) -> Measure {
    let mut parts = Vec::new();
    let mut far = false;
    for (name, (now, usual)) in ["this hour", "today"]
        .into_iter()
        .zip(count_figures(events, clock))
    {
        far |= usual.is_some_and(|usual| usual >= MIN_EVENTS && now * 2 <= usual);
        parts.push(format!(
            "{now} {name} (usual {})",
            usual.map_or("none recorded yet".to_string(), |usual| usual.to_string())
        ));
    }
    Measure {
        identity: label.to_string(),
        text: format!("{label}: {}", parts.join(", ")),
        far,
    }
}

/// <label>: the median of <rows> (when, value) per window. <show> says a
/// value in words, and <far> whether a value is far over its usual.
pub fn median_measure(
    label: &str,
    rows: &[(i64, i64)],
    clock: Clock,
    show: &dyn Fn(i64) -> String,
    far: &dyn Fn(i64, Option<i64>) -> bool,
) -> Measure {
    let median_in = |window| median(&within(rows, window));
    let mut parts = Vec::new();
    let mut marked = false;
    for (name, window) in ["this hour", "today"].into_iter().zip(clock.windows()) {
        let now = median_in(window);
        let usual = median(
            &clock
                .earlier_windows(window)
                .into_iter()
                .filter_map(median_in)
                .collect::<Vec<_>>(),
        );
        marked |= now.is_some_and(|now| far(now, usual));
        parts.push(format!(
            "{} {name} (usual {})",
            now.map_or("none".to_string(), show),
            usual.map_or("none recorded yet".to_string(), show)
        ));
    }
    Measure {
        identity: label.to_string(),
        text: format!("{label}: {}", parts.join(", ")),
        far: marked,
    }
}

/// <label>: the median time of <rows> (when, seconds) per window.
pub fn time_measure(label: &str, rows: &[(i64, i64)], clock: Clock) -> Measure {
    median_measure(label, rows, clock, &duration, &|now, usual| {
        far_time(now, usual)
    })
}

/// The share of <rows> (when, whether it counts) that count, in whole
/// percent, with how many rows there are.
fn share(rows: &[bool]) -> Option<(i64, i64)> {
    (!rows.is_empty()).then(|| {
        let hits = rows.iter().filter(|hit| **hit).count() as i64;
        (hits * 100 / rows.len() as i64, rows.len() as i64)
    })
}

/// <label>: the share of <rows> (when, whether it counts) that count, per
/// window. A share far over its usual is marked only when <marked> says a
/// high share is bad.
pub fn share_measure(label: &str, rows: &[(i64, bool)], clock: Clock, marked: bool) -> Measure {
    let share_in = |window| share(&within(rows, window));
    let mut parts = Vec::new();
    let mut far = false;
    for (name, window) in ["this hour", "today"].into_iter().zip(clock.windows()) {
        let now = share_in(window);
        let usual = median(
            &clock
                .earlier_windows(window)
                .into_iter()
                .filter_map(share_in)
                .map(|(percent, _)| percent)
                .collect::<Vec<_>>(),
        );
        far |= marked
            && now.is_some_and(|(percent, of)| {
                of >= MIN_EVENTS
                    && usual
                        .is_some_and(|usual| percent >= usual * 2 && percent - usual >= FAR_POINTS)
            });
        parts.push(format!(
            "{} {name} (usual {})",
            now.map_or("none".to_string(), |(percent, of)| format!(
                "{percent}% of {of}"
            )),
            usual.map_or("none recorded yet".to_string(), |usual| format!("{usual}%"))
        ));
    }
    Measure {
        identity: label.to_string(),
        text: format!("{label}: {}", parts.join(", ")),
        far,
    }
}

/// The states whose time does not count as work in flight.
fn in_flight(state: &str) -> bool {
    !(matches!(state, "free" | "gone") || state.starts_with("kept"))
}

/// The seconds of each in-flight state that <stretches> spend inside the
/// window (<end>, <len>).
fn state_seconds(stretches: &[Stretch], (end, len): (i64, i64)) -> BTreeMap<String, i64> {
    let mut seconds = BTreeMap::new();
    for stretch in stretches.iter().filter(|stretch| in_flight(&stretch.state)) {
        let (from, to) = (stretch.start.max(end - len), stretch.end.min(end));
        if to > from {
            *seconds.entry(stretch.state.clone()).or_insert(0) += to - from;
        }
    }
    seconds
}

/// The share of the in-flight time that each card state takes today, against
/// the same part of the earlier days: where work waits.
pub fn state_measure(stretches: &[Stretch], clock: Clock) -> Measure {
    let window = clock.windows()[1];
    let percents = |window| -> BTreeMap<String, i64> {
        let seconds = state_seconds(stretches, window);
        let total: i64 = seconds.values().sum();
        seconds
            .into_iter()
            .map(|(state, secs)| (state, secs * 100 / total.max(1)))
            .collect()
    };
    let today = percents(window);
    let earlier: Vec<_> = clock
        .earlier_windows(window)
        .into_iter()
        .map(percents)
        .collect();
    let mut far_states = Vec::new();
    let mut parts = Vec::new();
    for (state, percent) in &today {
        let usual = median(
            &earlier
                .iter()
                .map(|day| day.get(state).copied().unwrap_or(0))
                .collect::<Vec<_>>(),
        );
        if usual.is_some_and(|usual| *percent >= usual * 2 && percent - usual >= FAR_POINTS) {
            far_states.push(state.as_str());
        }
        parts.push(format!(
            "{} {percent}% (usual {})",
            state.replace('-', " "),
            usual.map_or("none recorded yet".to_string(), |usual| format!("{usual}%"))
        ));
    }
    Measure {
        identity: format!("in-flight time by state: {}", far_states.join(", ")),
        text: format!(
            "in-flight time by state today: {}",
            if parts.is_empty() {
                "no work in flight".to_string()
            } else {
                parts.join(", ")
            }
        ),
        far: !far_states.is_empty(),
    }
}

#[cfg(test)]
#[path = "health_rates_tests.rs"]
mod tests;
