//! What a branch's changes need of each lane of the repo's `.app-build`
//! (app_config.rs), which landing's board-edit check reads (app_landing.rs):
//! the steps whose `on` lines match a changed path (`plan`).

use std::collections::HashSet;
use std::path::Path;

use crate::app_config::{CONFIG, Config, run_git};
use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;

/// The steps each lane builds, in the order the steps are written: the steps
/// of every `on` line that matches a path of <changed>. A lane with no step
/// is left out.
pub fn plan(config: &Config, changed: &[String]) -> Vec<(Lane, Vec<String>)> {
    let wanted: HashSet<&str> = config
        .rules
        .iter()
        .filter(|rule| changed.iter().any(|path| rule.matches(path)))
        .flat_map(|rule| rule.steps.iter().map(String::as_str))
        .collect();
    config
        .lanes
        .iter()
        .copied()
        .map(|lane| {
            let names: Vec<String> = config
                .steps
                .iter()
                .filter(|step| step.lane == lane && wanted.contains(step.name.as_str()))
                .map(|step| step.name.clone())
                .collect();
            (lane, names)
        })
        .filter(|(_, names)| !names.is_empty())
        .collect()
}

/// The full id of <commit>'s merge-base with `origin/main` in the repository
/// at <top>.
pub fn merge_base(top: &Path, commit: &str) -> Result<String> {
    Ok(run_git(top, &["merge-base", commit, "origin/main"])?
        .trim()
        .to_string())
}

/// The paths that differ between the commits <from> and <to> in the
/// repository at <top>, relative to its top.
pub fn paths_between(top: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    let diff = run_git(top, &["diff", "--name-only", from, to])?;
    Ok(diff.lines().map(str::to_string).collect())
}

/// The lane a shots <prefix> starts with (`mac.welcome.` is the mac lane's).
pub(crate) fn lane_of_prefix(prefix: &str, lanes: &[Lane]) -> Result<Lane> {
    let first = prefix.split('.').next().unwrap_or("");
    match lanes.iter().find(|lane| lane.word() == first) {
        Some(lane) => Ok(*lane),
        None => fail!(
            "the shots prefix {prefix:?} starts with no app of {CONFIG}; shots names start with an app's name and a dot ({})",
            lanes
                .iter()
                .map(|lane| lane.all_shots_prefix())
                .collect::<Vec<_>>()
                .join(" ")
        ),
    }
}

#[cfg(test)]
#[path = "derive_tests.rs"]
mod tests;
