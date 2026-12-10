//! What a branch's changes need of each lane of the repo's `.app-build`
//! (app_config.rs), which landing's coverage check reads (app_landing.rs):
//! the steps whose `on` lines match a changed path (`plan`) and the test
//! classes its `needs-tests` lines name for one (`path_picks`), each in the
//! lane whose `sources` folders declare it.

use std::collections::HashSet;
use std::path::Path;

use crate::app_config::{CONFIG, Config, run_git};
use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use boards::git;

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

/// The keywords that declare a test type: Swift's `class`, `struct`, `enum` and
/// `actor` (Swift Testing suites are structs), Kotlin's `class` and `object`
/// (with any modifiers before them).
const DECLARING_WORDS: &str = "class|struct|enum|actor|object";

/// The extended regular expression that matches a line declaring the type
/// <class>: a declaring keyword, spaces, the whole name.
fn declaration_pattern(class: &str) -> String {
    format!("(^|[^A-Za-z0-9_])({DECLARING_WORDS})[[:space:]]+{class}([^A-Za-z0-9_]|$)")
}

/// Does a file in <folders> at <commit> declare the type <class>?
fn declares(top: &Path, commit: &str, class: &str, folders: &[&str]) -> Result<bool> {
    let output = git(top)
        .args([
            "grep",
            "-l",
            "-E",
            "-e",
            &declaration_pattern(class),
            commit,
            "--",
        ])
        .args(folders)
        .output()
        .context(|| "running git to search the sources".to_string())?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => fail!(
            "git failed to search the sources: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

/// The lanes whose `sources` folders hold a file at <commit> that declares
/// the type <class> (a plain mention of the name does not count).
fn lanes_declaring(top: &Path, config: &Config, commit: &str, class: &str) -> Result<Vec<Lane>> {
    let mut found = Vec::new();
    for lane in config.lanes.iter().copied() {
        let folders: Vec<&str> = config
            .sources
            .iter()
            .filter(|source| source.lane == lane)
            .map(|source| source.folder.as_str())
            .collect();
        if !folders.is_empty() && declares(top, commit, class, &folders)? {
            found.push(lane);
        }
    }
    Ok(found)
}

/// The lane of the class <class>, from the <declaring> lanes.
fn lane_of_class(declaring: &[Lane], class: &str) -> Result<Lane> {
    match declaring {
        [lane] => Ok(*lane),
        [] => fail!(
            "no file in the sources lines' folders of {CONFIG} has the class {class}, so no lane runs it"
        ),
        _ => fail!(
            "the class {class} appears in both lanes' sources; name it by a longer, unique word"
        ),
    }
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

/// The test classes the changed paths <changed> need, each with the lane
/// whose `sources` declare it at <commit>: each class a `needs-tests` line
/// names for a matching path (`Config::classes_needed`). A class no lane's
/// sources declare, or two lanes' do, fails naming the class and the
/// pattern of the line, since the line is stale.
pub fn path_picks(
    top: &Path,
    config: &Config,
    commit: &str,
    changed: &[String],
) -> Result<Vec<(Lane, String)>> {
    let mut picks = Vec::new();
    for class in config.classes_needed(changed) {
        let declaring = lanes_declaring(top, config, commit, &class)?;
        let lane = lane_of_class(&declaring, &class).map_err(|fault| {
            let patterns: Vec<&str> = config
                .tests
                .iter()
                .filter(|rule| rule.classes.contains(&class))
                .map(|rule| rule.pattern.as_str())
                .collect();
            crate::fail::Fail::Message(format!(
                "{CONFIG}'s needs-tests line for {} names the class {class}: {}",
                patterns.join(", "),
                fault.text()
            ))
        })?;
        picks.push((lane, class));
    }
    Ok(picks)
}

#[cfg(test)]
#[path = "derive_tests.rs"]
mod tests;
