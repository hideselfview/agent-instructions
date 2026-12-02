//! Whether origin/main builds in each app lane of a repo, from the merge
//! bases that app builds built (app_build_bases.rs). A build of a branch
//! builds the branch's merge base, a commit of origin/main, to make the runs
//! its shots compare with. When that build fails, main failed to build at
//! that commit: `broken_words` says so to the agent whose build met it, and
//! `builds health` lists the lane until a build of a later main commit
//! passes.

use std::path::Path;

use crate::app_build_bases::{Built, Failure};
use crate::fail;
use crate::fail::Result;
use crate::health::Advice;
use crate::places::Places;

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
            let items: Vec<String> = items.iter().map(i64::to_string).collect();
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

/// The lanes whose merge base failed to build at a commit that origin/main
/// still has and that no later build of a main commit has passed, one
/// finding each, in the repos that have a main checkout on this Mac.
pub fn findings(places: &Places, now: i64) -> Result<Vec<Advice>> {
    let mut builds: Vec<Built> = Vec::new();
    for path in crate::lists::store::database_paths(places)? {
        let Some(conn) = crate::db::open_reader(&path)? else {
            continue;
        };
        builds.extend(crate::app_build_bases::built_in(&conn)?);
    }
    builds.sort_by_key(|built| built.at);
    let mut lanes: Vec<(String, String)> = builds
        .iter()
        .map(|built| (built.repo.clone(), built.lane.clone()))
        .collect();
    lanes.sort();
    lanes.dedup();
    let mut found = Vec::new();
    for (repo, lane) in lanes {
        let of_lane: Vec<&Built> = builds
            .iter()
            .filter(|built| built.repo == repo && built.lane == lane)
            .collect();
        let top = crate::main_checkout::main_checkout_path(&places.home, &repo);
        if !top.is_dir() {
            if of_lane.iter().any(|built| built.failure.is_some()) {
                found.push(Advice::said(format!(
                    "main: an app build of {repo} found that origin/main did not build in {lane}, and builds cannot tell whether it builds now: {repo} has no main checkout at {}",
                    top.display()
                )));
            }
            continue;
        }
        let Some((broken, failure)) = latest_broken(&top, &of_lane)? else {
            continue;
        };
        found.push(Advice::said(format!(
            "main: {}; found {} ago; no build of a later main commit has passed since",
            broken_words(places, &top, &repo, &lane, &broken.commit, failure)?,
            crate::text::duration((now - broken.at).max(0))
        )));
    }
    Ok(found)
}

/// The newest merge base of <of_lane> that failed to build, that origin/main
/// of the repo at <top> still has, and that no pass of the same commit or a
/// later one follows; None when there is none.
fn latest_broken<'a>(
    top: &Path,
    of_lane: &[&'a Built],
) -> Result<Option<(&'a Built, &'a Failure)>> {
    for (at, built) in of_lane.iter().enumerate().rev() {
        let Some(failure) = &built.failure else {
            continue;
        };
        if !commit_known(top, &built.commit)?
            || !crate::lists::design_paths::is_ancestor(top, &built.commit, "origin/main")?
        {
            continue;
        }
        let mut passed = false;
        for later in &of_lane[at + 1..] {
            if later.failure.is_none()
                && commit_known(top, &later.commit)?
                && crate::lists::design_paths::is_ancestor(top, &built.commit, &later.commit)?
            {
                passed = true;
                break;
            }
        }
        if !passed {
            return Ok(Some((*built, failure)));
        }
    }
    Ok(None)
}

/// Whether the repo at <top> has the commit <commit>.
fn commit_known(top: &Path, commit: &str) -> Result<bool> {
    crate::git::commit_exists(top, commit)
}

#[cfg(test)]
#[path = "main_broken_tests.rs"]
mod tests;
