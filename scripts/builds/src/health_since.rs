//! What changed in a project since the caller's last `builds health` run, as
//! the one line the report prints for it: the items that landed, how many
//! landings, app builds and test runs failed, and each agent that ended
//! without landing. The line reports what happened, so none is marked far
//! from usual.

use crate::app_timing::RunRow;
use crate::cargo_run_outcome::FinishedRun;
use crate::land_run::Landing;
use crate::text::counted;

/// The names a line gives at most, so a busy hour stays one line.
const NAMED: usize = 3;

/// What happened in one project since the window began, as the records say it.
#[derive(Default)]
pub struct Happened {
    /// The ids of the items that landed.
    pub landed: Vec<String>,
    pub landings: Vec<Landing>,
    pub app_builds: Vec<RunRow>,
    pub cargo_runs: Vec<FinishedRun>,
    /// The agents that ended while an item they were given stays open.
    pub ended_without_landing: Vec<String>,
}

fn listed(names: &[String]) -> String {
    let shown: Vec<_> = names.iter().take(NAMED).cloned().collect();
    match names.len().saturating_sub(NAMED) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

/// The line for what <happened> in <project>.
pub fn since_line(project: &str, happened: &Happened) -> String {
    let landed = if happened.landed.is_empty() {
        "nothing landed".to_string()
    } else {
        format!(
            "{} landed ({})",
            happened.landed.len(),
            listed(&happened.landed)
        )
    };
    let failed_landings = happened
        .landings
        .iter()
        .filter(|landing| !landing.landed)
        .count();
    let failed_builds = happened.app_builds.iter().filter(|run| run.failed).count();
    let failed_runs = happened.cargo_runs.iter().filter(|run| run.failed).count();
    let mut line = format!(
        "{project}: {landed}; failed: {}, {}, {}",
        counted(failed_landings, "landing", "landings"),
        counted(failed_builds, "app build", "app builds"),
        counted(failed_runs, "test run", "test runs"),
    );
    if !happened.ended_without_landing.is_empty() {
        line.push_str(&format!(
            "; ended without landing: {}",
            listed(&happened.ended_without_landing)
        ));
    }
    line
}

#[cfg(test)]
#[path = "health_since_tests.rs"]
mod tests;
