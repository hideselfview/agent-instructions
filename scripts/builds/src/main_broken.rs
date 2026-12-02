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
use crate::fail::{Context, Result};
use crate::health::Advice;
use crate::places::Places;

/// The lines of a failed step's excerpt that the words quote.
const EXCERPT_LINES: usize = 6;

/// Whether the commit <older> is <newer> or one of its ancestors, in the repo
/// at <top>.
fn is_ancestor(top: &Path, older: &str, newer: &str) -> Result<bool> {
    let mut command = boards::git(top);
    command.args(["merge-base", "--is-ancestor", older, newer]);
    let status = command
        .status()
        .context(|| format!("running git merge-base in {}", top.display()))?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        other => fail!(
            "git merge-base --is-ancestor {older} {newer} in {} ended with {other:?}",
            top.display()
        ),
    }
}

/// <commit> as a person recognises it: its short id, its subject and the
/// time it was committed, from the repo at <top>.
fn commit_words(top: &Path, commit: &str) -> Result<String> {
    let said = crate::git::text(top, &["show", "-s", "--format=%s%n%cI", commit])?;
    let mut lines = said.lines();
    let subject = lines.next().unwrap_or_default();
    let when = lines.next().unwrap_or_default();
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
        let what = || format!("reading the landings in {}", path.display());
        let found: Option<(Option<String>, Option<String>)> = {
            use rusqlite::OptionalExtension;
            conn.query_row(
                "SELECT l.branch, (SELECT GROUP_CONCAT(item_id, ', ') FROM land_run_item i WHERE i.land_id = l.id)
                 FROM land_run l JOIN land_run_commit c ON c.land_id = l.id
                 WHERE l.repo = ?1 AND c.sha = ?2 AND l.landed = 1
                 ORDER BY l.id DESC LIMIT 1",
                [repo, commit],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .context(what)?
        };
        if let Some((branch, items)) = found {
            let branch = branch.map_or("a detached HEAD".to_string(), |branch| {
                format!("branch {branch}")
            });
            return Ok(Some(match items {
                Some(items) => format!("the landing of {branch}, items {items}"),
                None => format!("the landing of {branch}"),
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
        let top = crate::main_checkout::main_checkout_path(&places.home, &repo);
        if !top.is_dir() {
            continue;
        }
        let of_lane: Vec<&Built> = builds
            .iter()
            .filter(|built| built.repo == repo && built.lane == lane)
            .collect();
        let Some((broken, failure)) = latest_broken(&top, &of_lane)? else {
            continue;
        };
        let landing = landing_words(places, &repo, &broken.commit)?
            .map(|landing| format!(", {landing}"))
            .unwrap_or_default();
        found.push(Advice::said(format!(
            "main: origin/main is broken for {lane} in {repo}: an app build found it did not build at {}{landing}, {} ago; {}; no build of a later main commit has passed since",
            commit_words(&top, &broken.commit)?,
            crate::text::duration((now - broken.at).max(0)),
            said_words(failure)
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
        if !commit_known(top, &built.commit)? || !is_ancestor(top, &built.commit, "origin/main")? {
            continue;
        }
        let mut passed = false;
        for later in &of_lane[at + 1..] {
            if later.failure.is_none()
                && commit_known(top, &later.commit)?
                && is_ancestor(top, &built.commit, &later.commit)?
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
