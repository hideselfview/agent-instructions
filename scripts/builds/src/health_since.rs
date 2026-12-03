//! What changed since the caller's last `builds health` run: the items that
//! landed, the landings that failed and where, the reviews run and what the
//! judge made of their findings, the app builds and test runs that failed,
//! the agents that started and ended, and the items stopped or added. These
//! lines report what happened, so none is marked far from usual.

use crate::app_timing::RunRow;
use crate::cargo_run_outcome::FinishedRun;
use crate::health_outcomes::Measure;
use crate::land_run::Landing;
use crate::review::record::FindingRow;
use crate::text::{counted, duration};

/// The failures a line names at most, so a bad hour stays one line.
const NAMED: usize = 3;

/// Everything that happened since the window began, as the records say it.
#[derive(Default)]
pub struct Happened {
    /// The ids of the items that landed.
    pub landed: Vec<String>,
    pub landings: Vec<Landing>,
    pub review_runs: usize,
    pub findings: Vec<FindingRow>,
    pub app_builds: Vec<RunRow>,
    pub cargo_runs: Vec<FinishedRun>,
    pub agents_started: usize,
    pub agents_ended: usize,
    /// The agents that ended while an item they were given stays open.
    pub ended_without_landing: Vec<String>,
    pub stopped: Vec<String>,
    pub added: Vec<String>,
}

fn listed(names: &[String]) -> String {
    let shown: Vec<_> = names.iter().take(NAMED).cloned().collect();
    match names.len().saturating_sub(NAMED) {
        0 => shown.join(", "),
        more => format!("{} and {more} more", shown.join(", ")),
    }
}

fn line(text: String) -> Measure {
    Measure { text, far: false }
}

/// The lines for what <happened> in the <seconds> before now.
pub fn since_measures(happened: &Happened, from: i64, now: i64) -> Vec<Measure> {
    let mut out = vec![line(format!("window: the last {}", duration(now - from)))];
    out.push(line(if happened.landed.is_empty() {
        "items landed: none".to_string()
    } else {
        format!(
            "items landed: {} ({})",
            happened.landed.len(),
            listed(&happened.landed)
        )
    }));
    let failed: Vec<String> = happened
        .landings
        .iter()
        .filter(|landing| !landing.landed)
        .map(|landing| {
            format!(
                "{} stopped at {}",
                landing.branch.as_deref().unwrap_or("a detached branch"),
                landing.last_step.as_deref().unwrap_or("its first step")
            )
        })
        .collect();
    out.push(line(if failed.is_empty() {
        "landings failed: none".to_string()
    } else {
        format!("landings failed: {} ({})", failed.len(), listed(&failed))
    }));
    let count = |settled: &str| {
        happened
            .findings
            .iter()
            .filter(|finding| {
                finding
                    .settled
                    .as_ref()
                    .is_some_and(|(how, at)| how == settled && *at >= from)
            })
            .count()
    };
    let raised = happened
        .findings
        .iter()
        .filter(|finding| finding.raised_at >= from)
        .count();
    out.push(line(format!(
        "reviews: {} run, {} raised, {} confirmed, {} dropped",
        happened.review_runs,
        counted(raised, "finding", "findings"),
        count("confirmed"),
        count("dropped"),
    )));
    let failed_builds: Vec<String> = happened
        .app_builds
        .iter()
        .filter(|run| run.failed)
        .map(|run| match &run.failure {
            Some((step, excerpt)) if !excerpt.is_empty() => {
                format!("{} {}: {step}: {excerpt}", run.repo, run.lane)
            }
            Some((step, _)) => format!("{} {}: {step}", run.repo, run.lane),
            None => format!("{} {}", run.repo, run.lane),
        })
        .collect();
    out.push(line(format!(
        "app builds: {} finished, {} failed{}",
        happened.app_builds.len(),
        failed_builds.len(),
        if failed_builds.is_empty() {
            String::new()
        } else {
            format!(" ({})", listed(&failed_builds))
        }
    )));
    let tests: Vec<String> = happened
        .cargo_runs
        .iter()
        .flat_map(|run| run.failed_tests.iter().cloned())
        .collect();
    let failed_runs = happened.cargo_runs.iter().filter(|run| run.failed).count();
    out.push(line(format!(
        "test runs: {} finished, {} failed{}",
        happened.cargo_runs.len(),
        failed_runs,
        if tests.is_empty() {
            String::new()
        } else {
            format!(" ({})", listed(&tests))
        }
    )));
    out.push(line(format!(
        "agents: {} started, {} ended{}",
        happened.agents_started,
        happened.agents_ended,
        if happened.ended_without_landing.is_empty() {
            String::new()
        } else {
            format!(
                "; ended without landing: {}",
                listed(&happened.ended_without_landing)
            )
        }
    )));
    out.push(line(format!(
        "items: {} added, {} stopped",
        happened.added.len(),
        happened.stopped.len()
    )));
    out
}

#[cfg(test)]
#[path = "health_since_tests.rs"]
mod tests;
