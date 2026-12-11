//! The board-edit rule of `builds land` (`landing`): a branch that edits a
//! board lands only when passing takes of `builds shots take` ran the shots of
//! each board it edits. Land checks it after the lists' checks and before it
//! fetches anything, with <branch>, the last commit it lands as the branch
//! holds it, <ref>, the name the branch's takes were asked to take, and the
//! landing's own commits. Land checks code itself, through Bazel
//! (bazel_checks.rs), and builds no app, so no take covers code.
//!
//! The prefixes a landing requires of an app are those of the boards and
//! components of the app that the branch edits, and every prefix of the app
//! that the branch's takes ran since its merge base, less those the branch
//! dropped (shots_drop.rs). A drop never removes a board's own shots. Without
//! that rule, an agent could take the shots of the screens a change touches,
//! see one fail as worse than its base, take other shots only, and land on the
//! second, passing take.
//!
//! A prefix is covered when every shot it selects at the branch commit is
//! selected by a passing take's prefix, of a commit that is the branch commit
//! or holds the same own commits by patch id (`git::own_patch_ids`): a rebase
//! onto a newer origin/main that keeps each commit's lines keeps the branch's
//! takes.
//!
//! Land prints a line `shots dropped: ...` for each drop the check honors and
//! a line `shots the base never rendered: ...` for each covering take's run
//! that has such pairs (they fail nothing, and the record shows them). A
//! branch that edits no board with shots, a branch with no `.shots`, a repo in
//! no project and a branch whose commits are all on origin/main need no take.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use crate::places::Places;
use crate::shots_declared::ShotDeclarations;
use crate::shots_drop::Drop;
use crate::shots_records::Take;
use boards::app_build::Platform;

/// What starts each line that tells of a dropped shots prefix.
pub const DROPPED: &str = "shots dropped:";

/// What starts each line that tells of the pairs a covering take rendered
/// that the base never rendered.
pub const UNRENDERED: &str = "shots the base never rendered:";

/// When the first commit of <branch> that <before> lacks was written, in
/// seconds since 1970: the author date a rebase or an amend keeps. Takes of
/// the branch ran after it.
pub fn branch_since(top: &Path, before: &str, branch: &str) -> Result<i64> {
    let range = format!("{before}..{branch}");
    let dates = crate::git::text(top, &["log", "--reverse", "--format=%at", &range])?;
    let Some(first) = dates.lines().next() else {
        fail!("{branch} has no commit that {before} lacks");
    };
    match first.trim().parse() {
        Ok(at) => Ok(at),
        Err(_) => fail!("git printed {first:?}, not a time, for the first commit of {range}"),
    }
}

/// The paths that the commits <shas> in the repository at <top> change in
/// code, each against its parent, without repeats. A commit that changes a
/// path only in its comments (`comment_change::paths_only_in_comments`) changes
/// nothing a compiler reads there.
fn code_paths_of_commits(top: &Path, shas: &[String]) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for sha in shas {
        let parent = format!("{sha}^");
        let changed = crate::git::paths_between(top, &parent, sha)?;
        let comments = crate::comment_change::paths_only_in_comments(top, &parent, sha, &changed)?;
        paths.extend(changed.into_iter().filter(|path| !comments.contains(path)));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// What a landing requires of the takes, and what the takes cover of it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    /// The required prefixes no passing take covers.
    pub missing: Vec<String>,
    /// The drops the check honors: of prefixes it would otherwise require.
    pub dropped: Vec<Drop>,
    /// The passing takes that cover a required prefix.
    pub covering: Vec<Take>,
}

/// The prefixes a landing that edits the boards of <boards> requires, given
/// the branch's <takes> and <drops>: the boards' own, and each prefix a take
/// ran of an app whose boards the landing edits, less the drops. With each
/// required prefix goes whether it was dropped.
fn required(
    boards: &[(Lane, String)],
    takes: &[Take],
    drops: &[Drop],
) -> (BTreeSet<String>, Vec<Drop>) {
    let own: BTreeSet<&str> = boards.iter().map(|(_, prefix)| prefix.as_str()).collect();
    let apps: BTreeSet<&str> = boards.iter().map(|(lane, _)| lane.word()).collect();
    let of_app = |prefix: &str| {
        prefix
            .split_once('.')
            .is_some_and(|(app, _)| apps.contains(app))
    };
    let mut required: BTreeSet<String> = own.iter().map(|prefix| prefix.to_string()).collect();
    let mut honored: BTreeMap<&str, &Drop> = BTreeMap::new();
    for take in takes.iter().filter(|take| of_app(&take.prefix)) {
        if own.contains(take.prefix.as_str()) {
            continue;
        }
        match drops.iter().find(|drop| drop.prefix == take.prefix) {
            Some(drop) => {
                honored.insert(drop.prefix.as_str(), drop);
            }
            None => {
                required.insert(take.prefix.clone());
            }
        }
    }
    (required, honored.into_values().cloned().collect())
}

/// What the passing takes of equivalent commits cover of what the landing
/// requires. <equivalent> says whether a take's commit stands for the branch's
/// commit, and <declared> gives the shot names an app declares at the
/// branch's commit.
pub fn coverage(
    boards: &[(Lane, String)],
    takes: &[Take],
    drops: &[Drop],
    equivalent: &mut dyn FnMut(&str) -> Result<bool>,
    declared: &mut dyn FnMut(&str) -> Result<crate::shots_declared::ShotNames>,
) -> Result<Coverage> {
    let (required, dropped) = required(boards, takes, drops);
    let mut passing = Vec::new();
    for take in takes.iter().filter(|take| take.passed) {
        if equivalent(&take.commit)? {
            passing.push(take);
        }
    }
    let mut found = Coverage {
        dropped,
        ..Coverage::default()
    };
    let mut covering: BTreeSet<(&str, &str)> = BTreeSet::new();
    for prefix in required {
        let names = declared(&prefix)?;
        let mut covered = true;
        let mut used = Vec::new();
        for name in names.iter().filter(|name| shots::selects(&prefix, name)) {
            match passing
                .iter()
                .find(|take| shots::selects(&take.prefix, name))
            {
                Some(take) => used.push((take.commit.as_str(), take.prefix.as_str())),
                None => covered = false,
            }
        }
        if covered {
            covering.extend(used);
        } else {
            found.missing.push(prefix);
        }
    }
    let mut listed = BTreeSet::new();
    found.covering = passing
        .iter()
        .filter(|take| {
            let key = (take.commit.as_str(), take.prefix.as_str());
            covering.contains(&key) && listed.insert(key)
        })
        .map(|take| (*take).clone())
        .collect();
    Ok(found)
}

/// What land prints when no passing take covers <missing> of the landing of
/// <repo> from <branch> built as <named>.
fn refusal(repo: &str, branch: &str, named: &str, missing: &[String]) -> String {
    format!(
        "the branch edits boards of {repo}, and no passing `builds shots take` of the branch's commit {commit} covers the shots prefixes {missing}, of the boards the branch edits and of its takes since its merge base.\nTake them with `builds shots take {repo} {named} {words}`. To drop a prefix that the branch's takes ran, record why with `builds shots take {repo} {named} --drop <prefix> --why TEXT`; a board's own shots cannot be dropped.\nNothing landed.",
        commit = crate::git::short(branch),
        missing = missing.join(", "),
        words = missing.join(" "),
    )
}

/// What land prints for each of <drops>.
fn dropped_lines(drops: &[Drop]) -> Vec<String> {
    drops
        .iter()
        .map(|Drop { prefix, by, why }| {
            format!(
                "{DROPPED} the shots prefix {prefix} needs no take before the landing; {by} recorded why: {why}"
            )
        })
        .collect()
}

/// The line that tells of the pairs the base never rendered in the run of
/// <prefix> of <commit>, made in <environment>, when the run's output
/// <findings> has such pairs.
fn unrendered_line(
    commit: &str,
    environment: &str,
    prefix: &str,
    findings: &str,
) -> Option<String> {
    let said = findings
        .lines()
        .find(|line| crate::shot_findings::says_unrendered(line))?;
    Some(format!(
        "{UNRENDERED} the shots run {prefix} of {}, made in environment {environment}: {}",
        crate::git::short(commit),
        said.trim()
    ))
}

/// The lines of the covering take <take> of <repo>, whose app is <lane>.
fn unrendered_lines_of(
    places: &Places,
    repo: &str,
    lane: Lane,
    take: &Take,
) -> Result<Option<String>> {
    let found = crate::shots_cache::covering_run(
        places,
        repo,
        &take.commit,
        lane,
        &take.prefix,
        crate::shots_program::versions(lane.platform()),
    )?;
    Ok(match found {
        Some(cached) => unrendered_line(
            &take.commit,
            &cached.key.environment,
            &take.prefix,
            &cached.findings,
        ),
        None => Some(format!(
            "{UNRENDERED} the shots run {} of {} is no longer cached, so land cannot say whether the base rendered its pairs",
            take.prefix,
            crate::git::short(&take.commit)
        )),
    })
}

/// The board-edit rule for the landing from the checkout at <top> of
/// <branch>, built as <named>, whose own commits are <own> (<branch> alone
/// when empty): Ok with the lines land prints of each dropped shots prefix it
/// honors and each covering take with pairs the base never rendered, or Err
/// with the refusal when a board the branch edits has shots no passing take
/// covers.
pub fn landing(
    places: &Places,
    top: &Path,
    branch: &str,
    named: &str,
    own: &[String],
) -> Result<std::result::Result<Vec<String>, String>> {
    let own: Vec<String> = if own.is_empty() {
        vec![branch.to_string()]
    } else {
        own.to_vec()
    };
    let Some(checkout) = crate::checkout::Checkout::at(top)? else {
        fail!("git finds no checkout at {}", top.display());
    };
    let Some(config) = crate::shots_config::text_at(top, branch)? else {
        return Ok(Ok(Vec::new()));
    };
    let lanes = crate::shots_config::lanes(&config)?;
    let repo = checkout.repo();
    let lists = crate::lists::store::lists_holding(places, &repo)?;
    if lists.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let commits = crate::git::commits_in_range(top, "origin/main", branch)?;
    if commits.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let changed = code_paths_of_commits(top, &own)?;
    let mut declarations = ShotDeclarations::new(top);
    let picks = crate::shots_design::picked_in_apps(
        &lists,
        &repo,
        &changed,
        &lanes,
        (&mut declarations, branch),
        "land",
    )?;
    for line in &picks.left_out {
        crate::output::note(format!("no take needs to run a shot for this: {line}"));
    }
    let (web, shots): (Vec<_>, Vec<_>) = picks
        .shots
        .into_iter()
        .partition(|(lane, _)| lane.platform() == Platform::Web);
    for (_, prefix) in web {
        crate::output::note(format!(
            "no take needs to run a shot for this: {prefix} is a web shot, and a web app has no shots test"
        ));
    }
    if shots.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let since = branch_since(top, "origin/main", branch)?;
    let takes = crate::shots_records::takes(places, &repo, named, &commits, since)?;
    let drops = crate::shots_drop::drops(places, &repo, named, since)?;
    let own_patches = |head: &str| crate::git::own_patch_ids(top, "origin/main", head);
    let mut target: Option<Vec<String>> = None;
    let found = coverage(
        &shots,
        &takes,
        &drops,
        &mut |commit| {
            if commit == branch {
                return Ok(true);
            }
            if !crate::git::commit_exists(top, commit)? {
                crate::output::note(format!(
                    "a passing take took {commit}, which git does not have in {}, so that take covers nothing",
                    top.display()
                ));
                return Ok(false);
            }
            if target.is_none() {
                target = Some(own_patches(branch)?);
            }
            Ok(target.as_ref() == Some(&own_patches(commit)?))
        },
        &mut |prefix| {
            let lane = crate::shots_config::lane_of(&lanes, prefix)?;
            declarations.names(lane, branch).ok_or_else(|| {
                crate::fail::Fail::Message(format!(
                    "land could not read the {} shots declared at {branch}",
                    lane.word()
                ))
            })
        },
    )?;
    if !found.missing.is_empty() {
        return Ok(Err(refusal(&repo, branch, named, &found.missing)));
    }
    let mut lines = dropped_lines(&found.dropped);
    for take in &found.covering {
        let lane = crate::shots_config::lane_of(&lanes, &take.prefix)?;
        lines.extend(unrendered_lines_of(places, &repo, lane, take)?);
    }
    Ok(Ok(lines))
}

#[cfg(test)]
#[path = "shots_landing_tests.rs"]
mod tests;
