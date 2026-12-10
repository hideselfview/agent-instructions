//! The board-edit rule of `builds land` (`landing`): a branch that edits a
//! board lands only when a passing app build of the branch ran the shots of
//! each board it edits, in each lane that has them. Land checks it after the
//! lists' checks and before it fetches anything, with <branch>, the last
//! commit it lands as the branch holds it, <ref>, the name the branch's app
//! builds were asked to build, and the landing's own commits. Land builds and
//! checks every target that depends on a changed file itself, through Bazel
//! (bazel_checks.rs), so no app build covers code.
//!
//! A board edit puts its lane in the check, and a passing run of the lane
//! covers the branch when it covered every shots prefix of the boards the
//! branch edits and every prefix the branch's own app builds ran since its
//! merge base, and the commit it built has the branch commit's files at every
//! path the lane's `on` lines match or holds the same own commits as the
//! branch by patch id (`git::own_patch_ids`): a rebase onto a newer
//! origin/main that keeps each commit's lines keeps the branch's build. A run
//! can cover a prefix by passing narrower shots steps that together ran every
//! shot the prefix selects at the branch commit. An agent drops a prefix the
//! branch's builds ran from that set only by recording why
//! (app_shots_drop.rs), and land prints each drop it honors, except a prefix
//! that the lane's covering build ran, since the branch then dropped nothing.
//! A drop never removes a board's own shots. Without that rule, an agent could
//! run the shots of the screens a change touches, see one fail as worse than
//! its base, run other shots only, and land on the second, passing run.
//!
//! The check reads the passing runs of each lane that are the branch's
//! (`app_timing::passed_runs`): runs whose ref is <ref>, and runs of a commit
//! the branch holds since its merge base with origin/main. It stops at the
//! newest that covers. A run whose commit git does not have in the worktree's
//! repository covers nothing, and the check says so.
//!
//! Land prints a line `shots dropped: ...` for each drop the check honors and
//! a line `shots the base never rendered: ...` for each shots run of a
//! covering build that has such pairs (they fail nothing, and the record shows
//! them). A lane with no covering build refuses the landing. A branch that
//! edits no board with shots, a branch with no `.app-build`, a repo in no
//! project and a branch whose commits are all on origin/main need no build.

use std::collections::HashSet;
use std::path::Path;

use crate::app_config::{Config, config_of, run_git};
use crate::app_shots_drop::Drop;
use crate::app_timing::{BuildRecords, PassedRun};
use crate::derive::paths_between;
use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use crate::places::Places;
use crate::shots_declared::{ShotDeclarations, ShotNames};

/// What starts each line that tells of a dropped shots prefix.
pub const DROPPED: &str = "shots dropped:";

/// What starts each line that tells of the pairs a shots run of the landing's
/// build rendered that the base never rendered.
pub const UNRENDERED: &str = "shots the base never rendered:";

/// The paths of <paths> that one of <lane>'s `on` lines in <config> matches:
/// a line that names a step of the lane.
fn lane_paths<'a>(config: &Config, lane: Lane, paths: &'a [String]) -> Vec<&'a str> {
    let in_lane = |name: &String| {
        config
            .steps
            .iter()
            .any(|step| step.lane == lane && step.name == *name)
    };
    paths
        .iter()
        .filter(|path| {
            config
                .rules
                .iter()
                .any(|rule| rule.matches(path) && rule.steps.iter().any(in_lane))
        })
        .map(String::as_str)
        .collect()
}

/// The paths that the commits <shas> in the repository at <top> change in
/// code, each against its parent, without repeats. A commit that changes a
/// path only in its comments (`comment_change::paths_only_in_comments`) changes
/// nothing a compiler reads there.
fn code_paths_of_commits(top: &Path, shas: &[String]) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for sha in shas {
        let parent = format!("{sha}^");
        let changed = paths_between(top, &parent, sha)?;
        let comments = crate::comment_change::paths_only_in_comments(top, &parent, sha, &changed)?;
        paths.extend(changed.into_iter().filter(|path| !comments.contains(path)));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The newest passing run git has of a lane, which covers no commit of a
/// landing: its commit, the paths where that differs from the commit at the
/// lane's `on` lines, and the shots prefixes it did not run that the landing
/// requires.
#[derive(Debug, PartialEq, Eq)]
pub struct Newest {
    pub commit: String,
    pub paths: Vec<String>,
    pub missing_shots: Vec<String>,
}

/// What a run must have done to cover a branch in a lane: the steps its
/// change needs and the shots prefixes it must cover.
#[derive(Clone, Copy)]
struct Asked<'a> {
    steps: &'a [String],
    shots: &'a [String],
}

/// A lane whose apps the landing changes and that no passing run covers: the
/// newest passing run git has, or None when the lane has no such run.
#[derive(Debug, PartialEq, Eq)]
pub struct Unbuilt {
    pub lane: Lane,
    pub newest: Option<Newest>,
}

/// Gives the paths where a commit (the first argument) differs from another
/// (the second), or None when git does not have the first.
pub type Differ<'a> = dyn FnMut(&str, &str) -> Result<Option<Vec<String>>> + 'a;

/// Whether a commit git has (the first argument) holds the same own commits
/// as another (the second), by the patch id of each commit that origin/main
/// lacks (`git::own_patch_ids`).
pub type SamePatches<'a> = dyn FnMut(&str, &str) -> Result<bool> + 'a;

/// How a lane's passing runs stand against one commit.
enum Search {
    Covers(PassedRun),
    /// No run covers it: the newest run git has.
    Newest(Option<Newest>),
}

/// Gives the names declared in a lane at a commit, when they can be read.
type DeclaredNames<'a> = dyn FnMut(Lane, &str) -> Option<ShotNames> + 'a;

/// A passing run covers a selection directly or through narrower prefixes
/// that together cover every shot the selection names.
pub fn covers_prefix(
    run: &PassedRun,
    prefix: &str,
    (lane, target): (Lane, &str),
    declared: &mut DeclaredNames<'_>,
) -> bool {
    if run.ran_shots(prefix) {
        return true;
    }
    if !run.shots_prefixes().any(|ran| shots::selects(prefix, ran)) {
        return false;
    }
    let Some(names) = declared(lane, target) else {
        return false;
    };
    let mut selected = names
        .iter()
        .filter(|name| shots::selects(prefix, name))
        .peekable();
    selected.peek().is_some()
        && declared(lane, &run.commit.sha)
            .is_some_and(|built| selected.all(|name| built.contains(name) && run.took_scene(name)))
}

/// The required prefixes that <run> does not cover at <target>. A narrower
/// prefix can contribute only to shots whose names start with both prefixes.
fn missing_shots(
    run: &PassedRun,
    required: &[String],
    at: (Lane, &str),
    declared: &mut DeclaredNames<'_>,
) -> Vec<String> {
    required
        .iter()
        .filter(|prefix| !covers_prefix(run, prefix, at, declared))
        .cloned()
        .collect()
}

/// The newest of <runs> that covers <target> in <lane>: it passed every step
/// <asked> names and covered every shots prefix it names, and its commit has
/// <target>'s files at every path the lane's `on` lines match or holds the
/// same own commits as <target> by patch id (<same>), as a rebase that keeps
/// each commit's lines leaves them. <differ> gives the paths where a commit
/// differs from <target>, or None when git does not have the commit.
fn search(
    config: &Config,
    lane: Lane,
    asked: Asked,
    runs: &[PassedRun],
    target: &str,
    (differ, same): (&mut Differ, &mut SamePatches),
    declared: &mut DeclaredNames<'_>,
) -> Result<Search> {
    let mut newest = None;
    for run in runs {
        let Some(differs) = differ(&run.commit.sha, target)? else {
            continue;
        };
        let paths: Vec<String> = lane_paths(config, lane, &differs)
            .into_iter()
            .map(str::to_string)
            .collect();
        if (paths.is_empty() || same(&run.commit.sha, target)?)
            && asked.steps.iter().all(|step| run.steps.contains(step))
            && missing_shots(run, asked.shots, (lane, target), declared).is_empty()
        {
            return Ok(Search::Covers(run.clone()));
        }
        if newest.is_none() {
            newest = Some((run, paths));
        }
    }
    let newest = newest.map(|(run, paths)| Newest {
        commit: run.commit.sha.clone(),
        paths,
        missing_shots: missing_shots(run, asked.shots, (lane, target), declared),
    });
    Ok(Search::Newest(newest))
}

pub struct Coverage {
    covering: Vec<(Lane, PassedRun)>,
    pub unbuilt: Vec<Unbuilt>,
}

/// Finds the covering build or newest unbuilt candidate for each lane that
/// <changed> changes (its `on` lines match a path) or <boards> names.
/// <passed> gives the branch's passing runs in a lane, newest first, and
/// <shots_required> gives the prefixes they must cover. <boards> gives the
/// shots prefixes of the boards and components a landing edits, each with its
/// lane: the lane is in the check, and a run covers it only when it passed
/// those shots too. <differ> and <same> compare a run's commit with <branch>
/// (`search`).
#[allow(clippy::too_many_arguments)]
pub fn needs(
    config: &Config,
    changed: &[String],
    branch: &str,
    passed: &mut dyn FnMut(Lane) -> Result<Vec<PassedRun>>,
    shots_required: &mut dyn FnMut(Lane) -> Result<Vec<String>>,
    differ: &mut Differ,
    same: &mut SamePatches,
    (declared, boards): (&mut DeclaredNames<'_>, &[(Lane, String)]),
) -> Result<Coverage> {
    let mut covering = Vec::new();
    let mut unbuilt = Vec::new();
    for lane in config.lanes.iter().copied() {
        let board_shots: Vec<&String> = boards
            .iter()
            .filter(|(own, _)| *own == lane)
            .map(|(_, prefix)| prefix)
            .collect();
        if lane_paths(config, lane, changed).is_empty() && board_shots.is_empty() {
            continue;
        }
        let needed: Vec<String> = crate::derive::plan(config, changed)
            .into_iter()
            .filter(|(own, _)| *own == lane)
            .flat_map(|(_, steps)| steps)
            .collect();
        let runs = passed(lane)?;
        let mut required = shots_required(lane)?;
        for prefix in board_shots {
            if !required.contains(prefix) {
                required.push(prefix.clone());
            }
        }
        let asked = Asked {
            steps: &needed,
            shots: &required,
        };
        match search(
            config,
            lane,
            asked,
            &runs,
            branch,
            (&mut *differ, &mut *same),
            &mut *declared,
        )? {
            Search::Covers(run) => covering.push((lane, run)),
            Search::Newest(newest) => unbuilt.push(Unbuilt { lane, newest }),
        }
    }
    Ok(Coverage { covering, unbuilt })
}

/// What land prints when some lanes of the landing of <repo> have no passing
/// build of <branch> that ran the shots of the boards it edits.
fn refusal(repo: &str, branch: &str, lanes: &[&Unbuilt]) -> String {
    let short = |commit: &str| commit[..commit.len().min(12)].to_string();
    let mut said = format!(
        "the branch edits boards of {repo}, and no passing app build of the branch's commit {} ran their shots in these lanes:",
        short(branch)
    );
    for Unbuilt { lane, newest } in lanes {
        let lane = lane.word();
        let Some(Newest {
            commit,
            paths,
            missing_shots,
        }) = newest
        else {
            said.push_str(&format!(
                "\n  {lane}: the store records no passing {lane} app build of a commit git has"
            ));
            continue;
        };
        if !paths.is_empty() {
            let shown: Vec<&str> = paths.iter().take(10).map(String::as_str).collect();
            let more = if paths.len() > shown.len() {
                format!(" and {} more", paths.len() - shown.len())
            } else {
                String::new()
            };
            said.push_str(&format!(
                "\n  {lane}: the newest passing {lane} app build, of {}, has other files than the branch at {}{more}",
                short(commit),
                shown.join(", ")
            ));
        }
        if !missing_shots.is_empty() {
            said.push_str(&format!(
                "\n  {lane}: the newest passing {lane} app build, of {}, did not cover the shots prefixes {}, of the boards the branch edits and of the app builds of the branch since its merge base",
                short(commit),
                missing_shots.join(", ")
            ));
        }
    }
    if lanes.iter().any(|unbuilt| {
        unbuilt
            .newest
            .as_ref()
            .is_some_and(|n| !n.missing_shots.is_empty())
    }) {
        said.push_str(&format!(
            "\nTo drop a prefix that the branch's builds ran, record why with `builds {drop} {repo} <branch> <lane> <prefix> --why TEXT`. Land prints the reason. A board's own shots cannot be dropped.",
            drop = crate::command::Command::AppBuild(crate::command::app_build::DropShots).words()
                [0]
                .join(" ")
        ));
    }
    said.push_str(
        "\nNothing landed. builds runs no app build now, so no new run covers the board edits until builds runs shots through Bazel.",
    );
    said
}

/// When the first commit of <branch> that <before> lacks was written, in
/// seconds since 1970: the author date a rebase or an amend keeps. App builds
/// of the branch started after it.
pub fn branch_since(top: &Path, before: &str, branch: &str) -> Result<i64> {
    let range = format!("{before}..{branch}");
    let dates = run_git(top, &["log", "--reverse", "--format=%at", &range])?;
    let Some(first) = dates.lines().next() else {
        fail!("{branch} has no commit that {before} lacks");
    };
    match first.trim().parse() {
        Ok(at) => Ok(at),
        Err(_) => fail!("git printed {first:?}, not a time, for the first commit of {range}"),
    }
}

/// What land prints for each of <drops>, the prefixes dropped from the
/// landing of <branch> in <lane>.
fn dropped_lines(lane: Lane, drops: &[Drop]) -> Vec<String> {
    drops
        .iter()
        .map(|Drop { prefix, by, why }| {
            format!(
                "{DROPPED} the {} shots prefix {prefix} needs no run before the landing; {by} recorded why: {why}",
                lane.word()
            )
        })
        .collect()
}

/// What land prints for the shots run of <prefix> in <lane> that the build of
/// <commit> made in <environment>, when the run's output <findings> has pairs
/// the base never rendered; None when it has none.
fn unrendered_line(
    lane: Lane,
    commit: &str,
    environment: &str,
    prefix: &str,
    findings: &str,
) -> Option<String> {
    let said = findings
        .lines()
        .find(|line| crate::shot_findings::says_unrendered(line))?;
    Some(format!(
        "{UNRENDERED} the {} shots run {prefix} of {}, made in environment {environment}: {}",
        lane.word(),
        &commit[..commit.len().min(12)],
        said.trim()
    ))
}

/// The lines that tell of the pairs the base never rendered in the shots runs
/// of <run>, a passing build of <lane> that covers the landing of <repo>.
fn unrendered_lines(
    places: &Places,
    repo: &str,
    lane: Lane,
    run: &PassedRun,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for prefix in run.shots_prefixes() {
        let found = crate::shots_cache::covering_run(
            places,
            repo,
            &run.commit.sha,
            lane,
            prefix,
            crate::shots_program::versions(lane.platform()),
        )?;
        match found {
            Some(cached) => lines.extend(unrendered_line(
                lane,
                &run.commit.sha,
                &cached.key.environment,
                prefix,
                &cached.findings,
            )),
            None => lines.push(format!(
                "{UNRENDERED} the {} shots run {prefix} of {} is no longer cached, so land cannot say whether the base rendered its pairs",
                lane.word(),
                &run.commit.sha[..run.commit.sha.len().min(12)]
            )),
        }
    }
    Ok(lines)
}

/// The branch whose own app builds can cover its changed paths.
pub struct BranchBuilds<'a> {
    top: &'a Path,
    target: &'a str,
    named: &'a str,
    commits: Vec<String>,
    since: i64,
}

type DroppedShots = Vec<(Lane, Vec<Drop>)>;

impl<'a> BranchBuilds<'a> {
    pub fn off_main(top: &'a Path, target: &'a str, named: &'a str) -> Result<Option<Self>> {
        let commits = crate::git::commits_in_range(top, "origin/main", target)?;
        if commits.is_empty() {
            return Ok(None);
        }
        let since = branch_since(top, "origin/main", target)?;
        Ok(Some(Self {
            top,
            target,
            named,
            commits,
            since,
        }))
    }

    /// Finds the branch's builds that cover a landing's shot requirements,
    /// less the shots runs it recorded drops of.
    pub fn coverage(
        &self,
        config: &Config,
        changed: &[String],
        records: &BuildRecords<'_>,
        declarations: &mut ShotDeclarations<'_>,
    ) -> Result<(Coverage, DroppedShots)> {
        let top = self.top;
        let drops: DroppedShots = config
            .lanes
            .iter()
            .copied()
            .map(|lane| Ok((lane, records.dropped(self.named, lane, self.since)?)))
            .collect::<Result<_>>()?;
        // A landing needs the shots of each board and component it edits. A
        // drop never removes a board edit's shots: a board lands only with
        // its shots passing.
        let boards = self.board_shots(config, changed, records, declarations)?;
        // Bazel checks a landing's code, so only its board edits put a lane
        // in its check.
        let lanes_changed: &[String] = &[];
        // The branch's own patches, read once for every run it is compared with.
        let mut target_patches: Option<Vec<String>> = None;
        let coverage = needs(
            config,
            lanes_changed,
            self.target,
            &mut |lane| records.passed_runs(lane, Some(self.named), &self.commits),
            &mut |lane| {
                let ran = records.shots_ran(lane, self.named, &self.commits, self.since)?;
                let drops = drops
                    .iter()
                    .flat_map(|(own, drops)| drops.iter().filter(move |_| *own == lane));
                let dropped: HashSet<&str> = drops.map(|drop| drop.prefix.as_str()).collect();
                Ok(ran
                    .into_iter()
                    .filter(|prefix| !dropped.contains(prefix.as_str()))
                    .collect())
            },
            &mut |commit, target| {
                if !crate::git::commit_exists(top, commit)? {
                    crate::output::note(format!(
                        "a passing app build built {commit}, which git does not have in {}, so that build covers nothing",
                        top.display()
                    ));
                    return Ok(None);
                }
                paths_between(top, commit, target).map(Some)
            },
            &mut |commit, target| {
                let own = |head: &str| crate::git::own_patch_ids(top, "origin/main", head);
                if target_patches.is_none() {
                    target_patches = Some(own(target)?);
                }
                Ok(target_patches.as_ref() == Some(&own(commit)?))
            },
            (
                &mut |lane, commit| declarations.names(lane, commit),
                &boards,
            ),
        )?;
        // A drop describes the branch's final state: a prefix the lane's
        // covering build ran was not dropped, so the record lists no such
        // drop. The drop still lowers `required` above, and a board edit's
        // shots are required whatever drops say.
        let drops = drops
            .into_iter()
            .map(|(lane, drops)| {
                let Some((_, run)) = coverage.covering.iter().find(|(own, _)| *own == lane) else {
                    return (lane, drops);
                };
                let mut declared = |lane, commit: &str| declarations.names(lane, commit);
                let unrun = drops
                    .into_iter()
                    .filter(|drop| {
                        !covers_prefix(run, &drop.prefix, (lane, self.target), &mut declared)
                    })
                    .collect();
                (lane, unrun)
            })
            .collect();
        Ok((coverage, drops))
    }

    /// The shots prefixes of the boards and components among <changed> that
    /// have declared shots, each with its lane (`app_design_shots::picked`).
    /// An edit that picks no shot needs none: the branch is as a branch with
    /// no app build to run.
    fn board_shots(
        &self,
        config: &Config,
        changed: &[String],
        records: &BuildRecords<'_>,
        declarations: &mut ShotDeclarations<'_>,
    ) -> Result<Vec<(Lane, String)>> {
        let lists = records.lists()?;
        let picks = crate::app_design_shots::picked_in_lanes(
            &lists,
            records.repo,
            changed,
            &config.lanes,
            (declarations, self.target),
            "land",
        )?;
        for line in &picks.left_out {
            crate::output::note(format!("no app build needs to run a shot for this: {line}"));
        }
        Ok(picks.shots)
    }
}

/// The board-edit rule for the landing from the checkout at <top> of
/// <branch>, built as <named>, whose own commits are <own> (<branch> alone
/// when empty): Ok with the lines land prints of each dropped shots prefix it
/// honors and each covering run with pairs the base never rendered, or Err
/// with the refusal when some lane of a board the branch edits has no
/// covering build. A repo in no project records no runs, and a branch with no
/// `.app-build` builds no apps, so neither needs a build.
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
    let Some(config) = config_of(top, branch)? else {
        return Ok(Ok(Vec::new()));
    };
    let repo = checkout.repo();
    let Some(records) = BuildRecords::open(places, &repo)? else {
        return Ok(Ok(Vec::new()));
    };
    let Some(branch_builds) = BranchBuilds::off_main(top, branch, named)? else {
        return Ok(Ok(Vec::new()));
    };
    let changed = code_paths_of_commits(top, &own)?;
    let (Coverage { covering, unbuilt }, dropped) =
        branch_builds.coverage(&config, &changed, &records, &mut ShotDeclarations::new(top))?;
    let mut lines = Vec::new();
    for (lane, drops) in dropped {
        lines.extend(dropped_lines(lane, &drops));
    }
    for (lane, run) in &covering {
        lines.extend(unrendered_lines(places, &repo, *lane, run)?);
    }
    if !unbuilt.is_empty() {
        let unbuilt: Vec<&Unbuilt> = unbuilt.iter().collect();
        return Ok(Err(refusal(&repo, branch, &unbuilt)));
    }
    Ok(Ok(lines))
}

#[cfg(test)]
#[path = "app_landing_tests.rs"]
mod tests;
