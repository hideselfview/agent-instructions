//! The outcome measures that `builds health` prints first: how long items
//! take from start to landing, how many land each day, how old each item in
//! flight is, how long its worktree has gone with no write and no commit, how
//! many commits wait to land, and how many builds wait in each app lane and
//! for how long. Each measure comes with its usual value, taken from the
//! store's history of the last days, and a measure far from its usual value is
//! marked. The marks come from these norms alone, never from a cause.

use std::collections::BTreeMap;

use crate::fail::Result;
use crate::lists::derive::{FLOW_DAYS, item_times};
use crate::lists::{How, Lists, Record};
use crate::text::duration;

use crate::text::DAY;
/// A measure is far from usual when it is at least this many times its
/// usual value.
const FAR_FACTOR: i64 = 2;
/// A time is far from usual only when it also exceeds the usual by this many
/// seconds, so 3 minutes against a usual 1 is no mark.
const FAR_SECONDS: i64 = 300;
/// A count is far from usual only when it also exceeds the usual by this many.
const FAR_COUNT: i64 = 3;
/// A gap between two writes of one worktree that is longer than this ends a
/// stretch of work, and is no usual gap.
const WORKING_GAP: i64 = 6 * 3600;

/// When the history that the usual values come from starts, at <now>.
pub fn history_start(now: i64) -> i64 {
    now - FLOW_DAYS as i64 * DAY
}

/// One measure as a line, and whether it is far from its usual value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measure {
    /// What the line is about, in words that stay while only its numbers
    /// move: what is measured and, for a line of several readings, which of
    /// them are far.
    pub identity: String,
    pub text: String,
    pub far: bool,
}

impl Measure {
    fn new(identity: impl Into<String>, text: String, far: bool) -> Measure {
        Measure {
            identity: identity.into(),
            text,
            far,
        }
    }
}

/// The median of <values>, which are never negative (durations and counts);
/// None when there are none.
pub fn median(values: &[i64]) -> Option<i64> {
    if values.is_empty() {
        return None;
    }
    let mut times: Vec<u64> = values
        .iter()
        .map(|value| u64::try_from(*value).expect("a measured time or count is not negative"))
        .collect();
    Some(crate::hook_stats::median_of(&mut times) as i64)
}

/// Is a time of <value> seconds far over a usual <usual>?
pub fn far_time(value: i64, usual: Option<i64>) -> bool {
    usual.is_some_and(|usual| {
        usual > 0 && value >= usual * FAR_FACTOR && value - usual >= FAR_SECONDS
    })
}

/// Is a count of <value> far over a usual <usual>?
pub fn far_count(value: i64, usual: Option<i64>) -> bool {
    usual.is_some_and(|usual| value >= usual * FAR_FACTOR && value - usual >= FAR_COUNT)
}

/// A usual time as the health lines word it.
pub fn usual_time(usual: Option<i64>) -> String {
    usual.map_or("none recorded yet".to_string(), duration)
}

fn usual_count(usual: Option<i64>) -> String {
    usual.map_or("none recorded yet".to_string(), |n| n.to_string())
}

/// What a project's lists say of how work flows: when each item landed and
/// how long it took, and how many commits each landed part carried.
pub struct Flow {
    /// (when it landed, seconds from its first run to its landing), for each
    /// item that landed in the last `FLOW_DAYS` days.
    pub landed: Vec<(i64, i64)>,
    /// The commits of each landed part, for the same items.
    pub commits: Vec<i64>,
}

impl Flow {
    pub fn read(lists: &Lists, now: i64) -> Result<Flow> {
        let recent = history_start(now);
        let mut landed = Vec::new();
        let mut commits = Vec::new();
        for closed in &lists.closed {
            let Record::Item(item) = &closed.record else {
                continue;
            };
            if !matches!(closed.how, How::Landed(_)) || closed.closed.at < recent {
                continue;
            }
            if let Some(times) = item_times(lists, item, Some(&closed.how))?
                && let Some(at) = times.landed
            {
                if at < times.first {
                    crate::fail!(
                        "item {} landed at {at}, before its first run at {}",
                        item.id,
                        times.first
                    );
                }
                landed.push((at, at - times.first));
            }
            commits.extend(item.landed.iter().map(|part| part.commits.len() as i64));
        }
        Ok(Flow { landed, commits })
    }
}

/// The time from start to landing, today against the last days, and how many
/// items land each day, with the trend.
pub fn flow_measures(flow: &Flow, now: i64) -> Vec<Measure> {
    let (today, earlier): (Vec<_>, Vec<_>) =
        flow.landed.iter().partition(|(at, _)| *at > now - DAY);
    let times = |rows: &[&(i64, i64)]| rows.iter().map(|(_, took)| *took).collect::<Vec<_>>();
    let (today_median, usual) = (median(&times(&today)), median(&times(&earlier)));
    let mut out = Vec::new();
    out.push(match today_median {
        Some(took) => Measure::new(
            "start to landing in the last day",
            format!(
                "start to landing: {} for the {} landed in the last day; usual {}",
                duration(took),
                today.len(),
                usual_time(usual)
            ),
            far_time(took, usual),
        ),
        None => Measure::new(
            "start to landing in the last day",
            format!(
                "start to landing: nothing landed in the last day; usual {}",
                usual_time(usual)
            ),
            false,
        ),
    });
    let per_day = |count: usize, days: i64| count as f64 / days as f64;
    let usual_per_day = per_day(earlier.len(), FLOW_DAYS as i64 - 1);
    let in_week = |from: i64, to: i64| {
        flow.landed
            .iter()
            .filter(|(at, _)| *at > now - to * DAY && *at <= now - from * DAY)
            .count()
    };
    let (last_week, week_before) = (in_week(0, 7), in_week(7, 14));
    out.push(Measure::new(
        "landed per day",
        format!(
            "landed per day: {} in the last day; usual {usual_per_day:.1}; trend {:.1} a day in the last 7 days, {:.1} in the 7 before",
            today.len(),
            per_day(last_week, 7),
            per_day(week_before, 7),
        ),
        usual_per_day >= 2.0 && (today.len() as f64) * 2.0 <= usual_per_day,
    ));
    out
}

/// The commits per landed part that are usual, or None with no landed part.
pub fn usual_commits(flow: &Flow) -> Option<i64> {
    median(&flow.commits)
}

/// An item in flight and what its worktrees show.
pub struct InFlight {
    pub id: String,
    pub title: String,
    /// When its first run started.
    pub first: i64,
    pub worktrees: Vec<Worktree>,
}

/// What one worktree of an item in flight shows at a reading.
pub struct Worktree {
    pub label: String,
    /// Why the worktree is held, when its claim's note holds it.
    pub held: Option<String>,
    /// When the worktree last moved.
    pub moved_at: i64,
    /// The commits origin/main lacks, or why git could not be read.
    pub commits: std::result::Result<Commits, String>,
}

/// The commits of a worktree that origin/main lacks.
pub struct Commits {
    /// When the newest was made; None with no commit.
    pub last: Option<i64>,
    pub waiting: i64,
}

/// One line for each cause among the items in flight. Items that share their
/// worktrees are one cause: the line names the worktrees and the items, the
/// age of the oldest, for each worktree that is not held the time since a write
/// and since a commit against <usual_gap>, and for each worktree the commits
/// waiting against the usual of a landed branch. A line says why a worktree is
/// held, and names the readings that are far from usual, or all of them when
/// none is.
pub fn in_flight_measures(
    flying: &[InFlight],
    flow: &Flow,
    usual_gap: Option<i64>,
    now: i64,
) -> Vec<Measure> {
    let usual_cycle = median(
        &flow
            .landed
            .iter()
            .map(|(_, took)| *took)
            .collect::<Vec<_>>(),
    );
    let usual_waiting = usual_commits(flow);
    // The items of each set of worktrees; an item with no worktree is a set
    // of its own.
    let mut groups: Vec<(Vec<&Worktree>, Vec<&InFlight>)> = Vec::new();
    for item in flying {
        let mut trees: Vec<&Worktree> = item.worktrees.iter().collect();
        trees.sort_by(|a, b| a.label.cmp(&b.label));
        trees.dedup_by(|a, b| a.label == b.label);
        let labels =
            |trees: &[&Worktree]| trees.iter().map(|t| t.label.clone()).collect::<Vec<_>>();
        match groups
            .iter_mut()
            .find(|(known, _)| !trees.is_empty() && labels(known) == labels(&trees))
        {
            Some((_, items)) => items.push(item),
            None => groups.push((trees, vec![item])),
        }
    }
    let mut out = Vec::new();
    for (trees, items) in groups {
        let first = items.iter().map(|item| item.first).min().expect("an item");
        let age = now - first;
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        let named = trees
            .iter()
            .map(|tree| match &tree.held {
                Some(why) => format!("{} [held: {why}]", tree.label),
                None => tree.label.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let name = match (&items[..], trees.is_empty()) {
            ([item], true) => format!("{} {:?}", item.id, item.title),
            (_, true) => ids.join(", "),
            ([item], false) => format!("{named} ({} {:?})", item.id, item.title),
            (_, false) => format!("{named} ({})", ids.join(", ")),
        };
        // Each part is (which reading it is, its text, whether it is far).
        let mut parts = vec![(
            "age".to_string(),
            format!(
                "{} old; usual start to landing {}",
                duration(age),
                usual_time(usual_cycle)
            ),
            far_time(age, usual_cycle),
        )];
        for tree in &trees {
            // No work runs in a held worktree, so its time with no write or
            // commit measures nothing.
            if tree.held.is_none() {
                let quiet = now - tree.moved_at;
                parts.push((
                    format!("{}write", prefix(&trees, tree)),
                    format!(
                        "{}no write for {}; usual gap {}",
                        prefix(&trees, tree),
                        duration(quiet),
                        usual_time(usual_gap)
                    ),
                    far_time(quiet, usual_gap),
                ));
            }
            let commits = match &tree.commits {
                Ok(commits) => commits,
                Err(error) => {
                    parts.push((
                        format!("{}git", prefix(&trees, tree)),
                        format!("{}git could not be read: {error}", prefix(&trees, tree)),
                        true,
                    ));
                    continue;
                }
            };
            if let Some(commit) = commits.last.filter(|_| tree.held.is_none()) {
                let since = now - commit;
                parts.push((
                    format!("{}commit", prefix(&trees, tree)),
                    format!(
                        "{}no commit for {}; usual gap {}",
                        prefix(&trees, tree),
                        duration(since),
                        usual_time(usual_gap)
                    ),
                    far_time(since, usual_gap),
                ));
            }
            parts.push((
                format!("{}waiting", prefix(&trees, tree)),
                format!(
                    "{}{} waiting to land; usual {} for a branch that lands",
                    prefix(&trees, tree),
                    crate::text::counted(commits.waiting as usize, "commit", "commits"),
                    usual_count(usual_waiting)
                ),
                far_count(commits.waiting, usual_waiting),
            ));
        }
        let far = parts.iter().any(|(_, _, far)| *far);
        let (readings, shown): (Vec<&str>, Vec<&str>) = parts
            .iter()
            .filter(|(_, _, part_far)| *part_far || !far)
            .map(|(reading, text, _)| (reading.as_str(), text.as_str()))
            .unzip();
        out.push(Measure::new(
            format!(
                "in flight {} {}: {}",
                labels_of(&trees),
                ids.join(", "),
                readings.join(", ")
            ),
            format!("in flight: {name}: {}", shown.join("; ")),
            far,
        ));
    }
    out
}

fn labels_of(trees: &[&Worktree]) -> String {
    trees
        .iter()
        .map(|tree| tree.label.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The words that tell which of <trees> a reading is about; none for one.
fn prefix(trees: &[&Worktree], tree: &Worktree) -> String {
    if trees.len() > 1 {
        format!("{}: ", tree.label)
    } else {
        String::new()
    }
}

/// One app build of the lane's runs that ended, from the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildRun {
    pub started_at: i64,
    pub waited: i64,
    pub ran: i64,
}

/// What the lane's runs of the last days say is usual.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usual {
    pub depth: Option<i64>,
    pub wait: Option<i64>,
    pub build: Option<i64>,
}

impl Usual {
    /// The usual of <runs>: the median wait, the median run time of the runs
    /// that built something, and the median number of builds waiting when a
    /// run joined the queue.
    pub fn of(runs: &[BuildRun]) -> Usual {
        let depth = runs
            .iter()
            .map(|run| {
                runs.iter()
                    .filter(|other| {
                        other.started_at <= run.started_at
                            && run.started_at < other.started_at + other.waited
                    })
                    .count() as i64
            })
            .collect::<Vec<_>>();
        Usual {
            depth: median(&depth),
            wait: median(&runs.iter().map(|run| run.waited).collect::<Vec<_>>()),
            build: median(
                &runs
                    .iter()
                    .filter(|run| run.ran > 0)
                    .map(|run| run.ran)
                    .collect::<Vec<_>>(),
            ),
        }
    }
}

/// The builds of one lane at a reading, in seconds.
pub struct Lane {
    pub name: String,
    /// How long each queued build has waited.
    pub waiting: Vec<i64>,
    pub running: Vec<Running>,
    pub usual: Usual,
}

/// A build that runs in a lane.
pub struct Running {
    /// Which build it is: its checkout and its process.
    pub build: String,
    /// How long it has run.
    pub seconds: i64,
}

/// The builds waiting in each lane and each one's wait, and the builds that
/// run and their time, against what is usual in that lane.
pub fn lane_measures(lanes: &[Lane]) -> Vec<Measure> {
    let mut out = Vec::new();
    for lane in lanes {
        if lane.waiting.is_empty() && lane.running.is_empty() {
            continue;
        }
        let depth = lane.waiting.len() as i64;
        out.push(Measure::new(
            format!("{}: builds waiting", lane.name),
            format!(
                "{}: {} waiting; usual {}",
                lane.name,
                crate::text::counted(depth as usize, "build", "builds"),
                usual_count(lane.usual.depth)
            ),
            far_count(depth, lane.usual.depth),
        ));
        if let Some(oldest) = lane.waiting.iter().max() {
            // The longer of the usual wait and the usual build time is what a
            // build normally spends before it runs.
            let normal = lane.usual.wait.max(lane.usual.build);
            out.push(Measure::new(
                format!("{}: oldest wait", lane.name),
                format!(
                    "    {}: oldest build has waited {}; usual wait {}, usual build {}",
                    lane.name,
                    duration(*oldest),
                    usual_time(lane.usual.wait),
                    usual_time(lane.usual.build)
                ),
                far_time(*oldest, normal),
            ));
        }
        for running in &lane.running {
            out.push(Measure::new(
                format!("{}: running {}", lane.name, running.build),
                format!(
                    "    {}: a build has run {}; usual build {}",
                    lane.name,
                    duration(running.seconds),
                    usual_time(lane.usual.build)
                ),
                far_time(running.seconds, lane.usual.build),
            ));
        }
    }
    out
}

/// The usual gap between writes in a worktree that is working: the median of
/// the gaps between consecutive runs in one worktree, each under
/// `WORKING_GAP`. <runs> is (worktree, when a run started).
pub fn usual_gap(runs: &[(String, i64)]) -> Option<i64> {
    let mut by_tree: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    for (tree, at) in runs {
        by_tree.entry(tree).or_default().push(*at);
    }
    let mut gaps = Vec::new();
    for times in by_tree.values_mut() {
        times.sort_unstable();
        gaps.extend(
            times
                .windows(2)
                .map(|pair| pair[1] - pair[0])
                .filter(|gap| *gap > 0 && *gap <= WORKING_GAP),
        );
    }
    median(&gaps)
}

/// The findings and disputes that wait for the judge, how long each has
/// waited, against the usual turnaround of a review.
pub fn review_measures(
    settle: &[i64],
    answer: &[i64],
    usual_turnaround: Option<i64>,
    now: i64,
) -> Vec<Measure> {
    let oldest = |waiting: &[i64]| waiting.iter().map(|at| now - at).max();
    [
        ("findings wait for the judge", settle),
        ("disputes wait for an answer", answer),
    ]
    .into_iter()
    .map(|(what, waiting)| match oldest(waiting) {
        None => Measure::new(what, format!("reviews: no {what}"), false),
        Some(oldest) => Measure::new(
            what,
            format!(
                "reviews: {} {what}, the oldest for {}; usual review turnaround {}",
                waiting.len(),
                duration(oldest),
                usual_time(usual_turnaround)
            ),
            far_time(oldest, usual_turnaround),
        ),
    })
    .collect()
}

/// The questions that wait on the person, the oldest against the usual time
/// the person takes to answer.
pub fn stack_measure(opened: &[i64], usual_answer: Option<i64>, now: i64) -> Measure {
    match opened.iter().map(|at| now - at).max() {
        None => Measure::new(
            "the stack",
            "the stack: no question waits on you".to_string(),
            false,
        ),
        Some(oldest) => Measure::new(
            "the stack",
            format!(
                "the stack: {} wait on you, the oldest for {}; usual answer time {}",
                crate::text::counted(opened.len(), "question", "questions"),
                duration(oldest),
                usual_time(usual_answer)
            ),
            far_time(oldest, usual_answer),
        ),
    }
}

/// Each host's memory pressure: any word but `normal` is far from usual.
pub fn memory_measures(latest: &[(String, String)]) -> Vec<Measure> {
    latest
        .iter()
        .map(|(host, memory)| {
            Measure::new(
                format!("{host}: memory pressure {memory}"),
                format!("{host}: memory pressure {memory}; usual normal"),
                memory != "normal",
            )
        })
        .collect()
}

#[cfg(test)]
#[path = "health_outcomes_tests.rs"]
mod tests;
