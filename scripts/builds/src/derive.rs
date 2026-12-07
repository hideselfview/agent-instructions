//! `builds app-build <repo> <ref> [--test <Class>]... [--shots <prefix>]...
//! [--fresh]` with no step named: builds <ref> in the repo's app checkouts,
//! choosing for itself what to build and where, so the caller names no step,
//! lane or host (`builds app-build <repo> <ref> <step>...` names steps).
//!
//! What to build comes from the branch's diff: the paths that differ between
//! <ref> and its merge-base with `origin/main` each match the `on` lines of
//! the repo's `.app-build` (app_config.rs), which name the steps they need. A
//! branch that changes no path an `on` line matches builds nothing.
//!
//! A `--test <Class>` run goes to the lane whose `sources` folders declare the
//! class at <ref>; a `--shots <prefix>` run goes to the lane its prefix starts
//! with (`mac.welcome.`), and app-build refuses a prefix that selects every
//! shot of the lane (`mac.`) and a prefix that starts no shot the harnesses
//! declare at <ref> (shots_declared.rs), both before the build joins a queue.
//! `--all-shots <lane>` runs that whole set in the
//! lane. A lane with such a run builds
//! what its changed paths need, or, when they need nothing in that lane, what
//! its `needs <lane>` line names (or its `needs <lane>:shots` line, which a
//! shots run builds whatever its changed paths need), so the run has a build of
//! <ref> to run against; a `--test` run builds the `needs` steps of its test line either
//! way, since the line runs what they build. A
//! `--shots` or `--all-shots` run can reuse a cached report when a passing app
//! build of <ref> covers its prefix. The lane records the reused comparisons
//! with the steps it runs. `--fresh` builds the app and takes the shots again,
//! replacing their pictures in the folder.
//!
//! A lane with shots picks and no step that a changed path needs runs the
//! lane's `needs` steps for them, or none when its picture folder caches every
//! shot of the picks (the lane's process decides, app_build.rs `NEEDS_ONLY`).
//!
//! A changed path that a `needs-tests` line matches adds the line's classes to
//! the `--test` picks (`path_picks`), each in the lane whose `sources` declare
//! it.
//!
//! The lane's process (app_build.rs) then picks the checkout: one on a host
//! with room for a step, `here`-only steps staying on this Mac (lock.rs).

use std::collections::HashSet;
use std::path::Path;

use crate::app_build::BuildOf;
use crate::app_build::{self, Pick};
use crate::app_config::{CONFIG, Config, PickKind, run_git};
use crate::app_landing::{BranchBuilds, ShotsToCover};
use crate::app_timing::BuildRecords;
use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::shots_declared::ShotDeclarations;
use boards::git;

/// The flag that adds the shots of the boards and components the branch
/// changes (`app_design_shots`).
const DESIGN_SHOTS: &str = "--design-shots";

/// The steps each lane builds, in the order the steps are written: the steps
/// of every `on` line that matches a path of <changed>, the steps that the
/// test lines of the test classes among <picks> run (`app_build::tests_need`,
/// each class through the program <program_of> names for it in its lane),
/// and, for a lane with a shots run among <picks>, the steps of its `needs
/// <lane>:shots` lines, or when it has none and no step a changed path picks,
/// the steps of its `needs <lane>` lines. A lane with no step and no
/// pick is left out.
pub fn plan(
    config: &Config,
    changed: &[String],
    picks: &[Pick],
    program_of: &dyn Fn(Lane, &str) -> Result<Option<String>>,
) -> Result<Vec<(Lane, Vec<String>)>> {
    let wanted: HashSet<&str> = config
        .rules
        .iter()
        .filter(|rule| changed.iter().any(|path| rule.matches(path)))
        .flat_map(|rule| rule.steps.iter().map(String::as_str))
        .collect();
    let lanes = config
        .lanes
        .iter()
        .copied()
        .map(|lane| -> Result<(Lane, Vec<String>, bool)> {
            let picked = picks.iter().any(|pick| pick.lane() == lane);
            let shots = picks
                .iter()
                .any(|pick| pick.lane() == lane && pick.kind() == PickKind::Shots);
            let changes_lane = config
                .steps
                .iter()
                .any(|step| step.lane == lane && wanted.contains(step.name.as_str()));
            let mut needed =
                app_build::tests_need(config, lane, picks, &|class| program_of(lane, class))?;
            if shots {
                let own = config.shots_needs(lane);
                if !own.is_empty() {
                    needed.extend(own);
                } else if !changes_lane {
                    needed.extend(config.needs_of(lane));
                }
            }
            let names: Vec<String> = config
                .steps
                .iter()
                .filter(|step| {
                    step.lane == lane
                        && (wanted.contains(step.name.as_str()) || needed.contains(&step.name))
                })
                .map(|step| step.name.clone())
                .collect();
            Ok((lane, names, picked))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(lanes
        .into_iter()
        .filter(|(_, names, picked)| !names.is_empty() || *picked)
        .map(|(lane, names, _)| (lane, names))
        .collect())
}

/// The full id of <commit>'s merge-base with `origin/main` in the repository
/// at <top>.
pub fn merge_base(top: &Path, commit: &str) -> Result<String> {
    Ok(run_git(top, &["merge-base", commit, "origin/main"])?
        .trim()
        .to_string())
}

/// The paths that differ between <commit> and its merge-base with
/// `origin/main`, relative to the repo's top.
pub fn changed_paths(top: &Path, commit: &str) -> Result<Vec<String>> {
    paths_between(top, &merge_base(top, commit)?, commit)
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

/// <lane>'s `sources` folders for <program> (None: the lane's default).
fn folders_of<'a>(config: &'a Config, lane: Lane, program: Option<&str>) -> Vec<&'a str> {
    config
        .sources
        .iter()
        .filter(|source| source.lane == lane && source.program.as_deref() == program)
        .map(|source| source.folder.as_str())
        .collect()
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

/// The program that runs the test class <class> in <lane>: the named program
/// (a `test <lane>:<program>` line) whose `sources` folders declare it at
/// <commit>, else None, the lane's default. The class's folder decides, so
/// `--test` needs no word for the program.
pub fn program_of(
    top: &Path,
    config: &Config,
    commit: &str,
    lane: Lane,
    class: &str,
) -> Result<Option<String>> {
    let mut programs: Vec<&str> = config
        .sources
        .iter()
        .filter(|source| source.lane == lane)
        .filter_map(|source| source.program.as_deref())
        .collect();
    programs.dedup();
    for program in programs {
        let folders = folders_of(config, lane, Some(program));
        if declares(top, commit, class, &folders)? {
            return Ok(Some(program.to_string()));
        }
    }
    Ok(None)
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

/// The test classes the changed paths <changed> need, as picks in the lanes
/// whose `sources` declare them at <commit>: each class a `needs-tests` line
/// names for a matching path (`Config::classes_needed`). A class no lane's
/// sources declare, or two lanes' do, fails naming the class and the
/// pattern of the line, since the line is stale.
pub fn path_picks(
    top: &Path,
    config: &Config,
    commit: &str,
    changed: &[String],
) -> Result<Vec<Pick>> {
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
        picks.push(Pick::Class(lane, class));
    }
    Ok(picks)
}

/// The picks of <args>, each `--test <Class>`, `--shots <prefix>` and
/// `--all-shots <lane>` in the order given, with the lane each runs in (an
/// `--all-shots <lane>` names its lane).
fn parse_picks(
    args: &crate::args::Args,
    lanes: &[Lane],
    mut lane_of: impl FnMut(PickKind, &str) -> Result<Lane>,
) -> Result<Vec<Pick>> {
    app_build::picks_with(args, lanes, |kind, values| {
        let [arg] = values else {
            fail!(
                "{} needs a {}\n{}",
                kind.flag(),
                kind.what(),
                args.command().usage_text()
            );
        };
        app_build::pick_word(kind, arg)?;
        if kind == PickKind::Class && !crate::app_config::is_class_name(arg) {
            fail!(
                "--test takes one test class's type name (letters, digits, underscores), not {arg:?}: {}",
                app_build::ONLY_WHAT_A_CHANGE_TOUCHES
            );
        }
        Ok((lane_of(kind, arg)?, arg))
    })
}

/// A branch cut before the repo declared the `on`, `needs` and `sources` lines
/// has none in its `.app-build`, and so no way to choose steps or find a
/// class's lane: it takes those lines from `origin/main`'s `.app-build`. A
/// branch with any of the three keeps its own.
fn adopt_main_rules(top: &Path, config: &mut Config) -> Result<()> {
    if !(config.rules.is_empty()
        && config.needs.is_empty()
        && config.tests.is_empty()
        && config.sources.is_empty())
    {
        return Ok(());
    }
    let Ok(text) = run_git(top, &["show", &format!("origin/main:{CONFIG}")]) else {
        return Ok(());
    };
    let main = crate::app_config::parse_config(&text)?;
    if main.rules.is_empty() && main.needs.is_empty() && main.sources.is_empty() {
        return Ok(());
    }
    note(format!(
        "this branch's {CONFIG} has no on, needs or sources lines; using origin/main's"
    ));
    config.rules = main.rules;
    config.needs = main.needs;
    config.tests = main.tests;
    config.sources = main.sources;
    Ok(())
}

pub fn derive_and_run(
    places: &Places,
    args: &crate::args::Args,
    (project, purpose): (Option<&str>, crate::app_build_purpose::Purpose),
    connections: Option<&crate::install_gate::PerConnection>,
) -> Result<()> {
    let [repo, git_ref] = args.positional() else {
        fail!("{}", args.command().usage_text());
    };
    let (top, commit, mut config) = app_build::commit_and_config(places, repo, git_ref)?;
    let mut declarations = ShotDeclarations::new(&top);
    adopt_main_rules(&top, &mut config)?;
    let design_shots = args.switch("design-shots");
    let fresh = args.switch("fresh");
    let mut picks = parse_picks(args, &config.lanes, |kind, arg| match kind {
        PickKind::Shots => lane_of_prefix(arg, &config.lanes),
        PickKind::Class => lane_of_class(&lanes_declaring(&top, &config, &commit, arg)?, arg),
    })?;
    let changed = changed_paths(&top, &commit)?;
    let store = BuildRecords::open(places, repo)?;
    let lists = store.as_ref().map(BuildRecords::lists).transpose()?;
    if design_shots {
        let Some(lists) = &lists else {
            fail!(
                "{DESIGN_SHOTS} reads the project's design places, and repo {repo} is in no project"
            );
        };
        let found = crate::app_design_shots::picked_in_lanes(
            lists,
            repo,
            &changed,
            &config.lanes,
            (&mut declarations, &commit),
            DESIGN_SHOTS,
        )?;
        for line in &found.left_out {
            note(format!("{DESIGN_SHOTS} picks no shot for this: {line}"));
        }
        let prefixes: Vec<&str> = found
            .shots
            .iter()
            .map(|(_, prefix)| prefix.as_str())
            .collect();
        for (lane, prefix) in &found.shots {
            picks.push(Pick::from_flag(*lane, PickKind::Shots, prefix)?);
        }
        note(format!(
            "{DESIGN_SHOTS} picked {} shots prefixes: {}",
            prefixes.len(),
            prefixes.join(", ")
        ));
    }
    // A changed path that a `needs-tests` line matches runs the line's classes,
    // beside those the caller named.
    for pick in path_picks(&top, &config, &commit, &changed)? {
        if !picks.contains(&pick) {
            picks.push(pick);
        }
    }
    let asked_for_picks = !picks.is_empty();
    app_build::require_pickers(&config, &picks)?;
    let use_cache = !fresh && Pick::prefixes(&picks).next().is_some();
    // Its connections end here: the lanes below run long, and an install waits
    // for every open connection of this command.
    let records = if use_cache {
        store
    } else {
        drop(store);
        None
    };
    let picks = if use_cache {
        let program = crate::this_program()?;
        app_build::serve_cached(
            places,
            repo,
            &commit,
            picks,
            &program,
            records.as_ref(),
            &mut declarations,
        )?
    } else {
        app_build::BuildPicks::pending(picks)
    };
    crate::shots_declared::refuse_undeclared(&top, &commit, &picks.pending)?;
    // No picks, so no class whose program to find.
    let required = plan(&config, &changed, &[], &|_, _| Ok(None))?;
    let lanes = if asked_for_picks && picks.pending.is_empty() {
        let Some(records) = &records else {
            return picks.cached_result();
        };
        let Some(branch) = BranchBuilds::off_main(&top, &commit, git_ref)? else {
            return Ok(());
        };
        let (coverage, _) = branch.coverage(
            &config,
            &changed,
            records,
            ShotsToCover::Build(&picks),
            &mut declarations,
        )?;
        let uncovered: Vec<_> = required
            .iter()
            .filter(|(lane, _)| coverage.unbuilt.iter().any(|unbuilt| unbuilt.lane == *lane))
            .cloned()
            .collect();
        if uncovered.is_empty() {
            return Ok(());
        }
        uncovered
    } else {
        plan(&config, &changed, &picks.pending, &|lane, class| {
            program_of(&top, &config, &commit, lane, class)
        })?
    };
    drop(records);
    if lanes.is_empty() {
        note(format!(
            "nothing to build: no path {git_ref} changes needs a step ({CONFIG}'s `on` lines)"
        ));
        return Ok(());
    }
    // A lane whose only reason to build is its shots picks builds nothing when
    // the picture folder caches the shots (the lane decides, once it knows
    // the environment its shots are taken in). --fresh takes the shots again,
    // so no lane skips its build for them.
    let needs_only: Vec<Lane> = if fresh {
        Vec::new()
    } else {
        lanes
            .iter()
            .map(|(lane, _)| *lane)
            .filter(|lane| {
                let own: Vec<&Pick> = picks
                    .pending
                    .iter()
                    .filter(|pick| pick.lane() == *lane)
                    .collect();
                !own.is_empty()
                    && own.iter().all(|pick| matches!(pick, Pick::Shots(..)))
                    && !required.iter().any(|(own, _)| own == lane)
            })
            .collect()
    };
    for (lane, names) in &lanes {
        note(format!(
            "{} lane: {}",
            lane.word(),
            if names.is_empty() {
                "no build, only the runs asked for".to_string()
            } else {
                names.join(" ")
            }
        ));
    }
    let pinned = app_build::pin(places)?;
    let ran = app_build::run_lanes(
        &pinned,
        repo,
        BuildOf {
            commit: &commit,
            named: git_ref,
            project,
            host: args.value("host")?,
            person: crate::reservations::Person::of_args(args)?,
            purpose,
        },
        &lanes,
        &picks,
        app_build::LanesRun {
            needs_only: &needs_only,
            fresh,
            connections,
        },
    );
    crate::fail::with_cleanup(ran, picks.cached_result())
}

#[cfg(test)]
#[path = "derive_tests.rs"]
mod tests;
