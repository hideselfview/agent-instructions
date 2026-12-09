//! The words that say origin/main does not build in an app lane. A build of
//! a branch builds the branch's merge base, a commit of origin/main, to make
//! the runs its shots compare with. When that build fails, main failed to
//! build at that commit: `broken_words` says so to the agent whose build met
//! it.

use std::path::Path;

use crate::fail;
use crate::fail::Result;
use crate::places::Places;

/// The step that failed building a merge base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub step: String,
    pub excerpt: Option<String>,
}

/// The lines of a failed step's excerpt that the words quote.
const EXCERPT_LINES: usize = 6;

/// <commit> as a person recognises it: its short id, its subject and the
/// time it was committed, from the repo at <top>.
fn commit_words(top: &Path, commit: &str) -> Result<String> {
    let said = crate::git::text(top, &["show", "-s", "--format=%s%n%cI", commit])?;
    let mut lines = said.lines();
    let (Some(subject), Some(when)) = (lines.next(), lines.next()) else {
        fail!(
            "git show of {commit} in {} printed {said:?}, not a subject and a time",
            top.display()
        );
    };
    Ok(format!(
        "{} \"{subject}\" (committed {when})",
        &commit[..12]
    ))
}

/// The branch and items of the landing that pushed <commit> to <repo>, when a
/// project's store records one with that commit: `builds land` records the
/// commits it was asked to land, and a landing that rebased them pushes
/// others, which no record names.
fn landing_words(places: &Places, repo: &str, commit: &str) -> Result<Option<String>> {
    for path in crate::lists::store::database_paths(places)? {
        let Some(conn) = crate::db::open_reader(&path)? else {
            continue;
        };
        if let Some((branch, items)) = crate::land_run::landing_of(&conn, repo, commit)? {
            let branch = branch.map_or("a detached HEAD".to_string(), |branch| {
                format!("branch {branch}")
            });
            let items: Vec<String> = items.iter().map(ToString::to_string).collect();
            return Ok(Some(if items.is_empty() {
                format!("the landing of {branch}")
            } else {
                format!("the landing of {branch}, items {}", items.join(", "))
            }));
        }
    }
    Ok(None)
}

/// What the failed step said, as one line.
fn said_words(failure: &Failure) -> String {
    match &failure.excerpt {
        Some(excerpt) => format!(
            "step {} failed, saying: {}",
            failure.step,
            excerpt
                .lines()
                .take(EXCERPT_LINES)
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(" | ")
        ),
        None => format!("step {} failed and printed nothing", failure.step),
    }
}

/// Says that origin/main of <repo> did not build in <lane> at <commit>
/// (a commit of the repo at <top>), because <failure>: the commit, the
/// landing that brought it when a record names one, and what the step said.
pub fn broken_words(
    places: &Places,
    top: &Path,
    repo: &str,
    lane: &str,
    commit: &str,
    failure: &Failure,
) -> Result<String> {
    let landing = landing_words(places, repo, commit)?
        .map(|landing| format!(", {landing}"))
        .unwrap_or_default();
    Ok(format!(
        "origin/main is broken for {lane} in {repo}: it did not build at {}{landing}; {}",
        commit_words(top, commit)?,
        said_words(failure)
    ))
}

#[cfg(test)]
#[path = "main_broken_tests.rs"]
mod tests;
