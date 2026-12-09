//! `builds app-build <repo> <ref> [<step>...]`: builds <ref> with the steps
//! the repo's `.app-build` names. A step belongs to an app (lane.rs), and the
//! apps the steps are in build at the same time, each as a job of the Mac it
//! runs on (app_job.rs), in a tree of its own (app_site.rs).
//!
//! The command starts one `builds app-build <repo> --lane <lane> <ref>
//! [<step>...]` process per app, with no stdin, and prefixes every line of
//! their output with `[<lane>] `, which becomes `[<lane> <tree>] ` once the
//! app's process has its tree (it says so in a marker line the parent reads
//! and does not print). Each app's process runs the steps named that are in
//! it, in the order named. The command exits 1 if any app's build fails,
//! saying which.
//!
//! An app's process picks the Mac its build runs on (app_place.rs `Hosts`):
//! this Mac for a step that stays here, else a Mac where its first step
//! starts, ranked by the Macs' token pools. On this Mac the tree is the
//! worktree the command runs in when that worktree is on the commit with
//! nothing changed, else this Mac's job worktree of it; on another Mac, that
//! Mac's job worktree, which the Mac's `builds setup` sets up before any step
//! runs (app_remote.rs `RemoteApp::claim`). Two apps whose builds write one
//! folder take turns in a tree builds never switches (`Turns`). The process
//! runs its steps each through `run_in_group`, stopping at the first one that
//! fails. A step has a time limit (app_config.rs): past it the step's process
//! group is killed and the build fails.
//! With no step named, `builds app-build <repo> <ref> [--test <Class>]...
//! [--shots <prefix>]... [--fresh]` chooses the steps, the lanes and the
//! checkouts itself from the branch's diff (derive.rs); the rest of this
//! comment is the form that names steps.
//! `builds app-build <repo> --list` prints the steps and the test and shots
//! lines.
//!
//! `--host <name>` on either form runs the build's steps on that host (`local`
//! for this Mac). A build that must run on this Mac (`place_of`) fails any
//! other `--host`.
//!
//! `--test <lane> <Class>` and `--shots <lane> <prefix>` (any number of each,
//! in any order, after the steps) add, to the end of that lane's steps, the
//! lane's `test` or `shots` line (app_config.rs) with the classes or the
//! prefix in it, each run with the kind's limit (a shots run of the checker
//! also has the time of one scene for each scene it takes, which a count made
//! in the checkout before the run gives, app_config.rs `Scenes`): one run of each test line
//! for all of its classes, and one run of the shots line per prefix. A lane
//! with a `--test` class also runs, after the steps named, each `needs` step
//! of the class's test line not named (`tests_need`): a test line runs what
//! those built (bae's run without building), so it tests the commit checked
//! out, never a tree an earlier build left. With such flags and no step named in the
//! `--lane` form, only those runs happen.
//! An app build runs only what a change touches, so every form refuses a
//! `--shots` prefix that selects every shot of its lane (`mac.`) and a step
//! that a `ci-only` line names (app_config.rs); CI runs the full suites.
//! `--all-shots <lane>` is how a caller asks for a lane's full set of shots,
//! to check a change to the shots program: the run of the lane's `shots` line
//! with the prefix every shot of the lane starts with, cached like any other
//! shots run under that prefix.
//!
//! A run of picks with no step named tests what the tree holds, so it refuses
//! unless the tree's last build (`Built`, kept in the build volume's folder of
//! the repo, written when a run's steps all finish and removed when a run with
//! steps starts) is of the commit it names, ran the `needs` steps of the test
//! lines of the test classes among the picks, and the tree is still on that
//! commit; it names what was built instead.
//!
//! A tree on another Mac runs the steps through `builds remote step`, with the
//! same time limits (app_remote.rs). After each `--test` or `--shots` run
//! there, the `results` lines of `.app-build` name the folders copied back
//! here.
//!
//! An app's build reads the environment that draws its shots (the macOS and
//! Xcode builds on a Mac, the OS and architecture for android) from the host
//! of its tree (app_platform.rs). That environment keys the runs it
//! caches and the pictures it takes, and a shots run compares only with a run
//! made in the same environment.
//!
//! A shots run of a branch compares with the cached run of the branch's merge
//! base with origin/main (shots_cache.rs). When the cache lacks the run of a
//! prefix that starts a shot declared at the merge base, the lane's process
//! builds the merge base first (`LaneBuild::ensure_base`), in its job
//! worktree, which it switches to the merge base, or in this Mac's job
//! worktree of the tree builds never switches: it holds a lock on the app's
//! runs of that merge base, runs the app's `needs` steps there and the missing
//! prefixes with `--base`, and then builds the branch. A build never asks a branch to
//! rebase for a comparison.
//!
//! A lane with two or more shots prefixes starts the app's capture once: a
//! capture step runs the shots line with every prefix and `--capture-only`
//! (`capture_step`), and each prefix's run then takes its shots from the
//! picture folder with `--no-capture`.
//!
//! A stop signal (SIGTERM, SIGINT or SIGHUP) ends the build. The command
//! passes it on to each app's process, which answers it from its start
//! (group_run.rs `end_on_stop_signals`) and passes it on to the step that
//! runs: a step on a host stops there. A process that waits, for a gate, its
//! cores or a host's display, ends the wait, and one between two steps starts
//! no other. The process then records the run as stopped, with the step the
//! signal ended as stopped. The command says it stopped once every app's
//! process has ended.
//!
//! An install never stops an app's build: it builds to its end on the
//! programs the build started with (programs.rs), and an install that moves
//! the stores waits until no app build is left (install_pending.rs), so the
//! build writes its run to a store of the schema it knows.
//!
//! When a step of a lane that builds with Xcode fails after xcodebuild printed
//! that it cannot start (xcode.rs), or after XCTest printed that it timed out
//! turning on automation mode (ui_test_settings.rs), the host caused the
//! failure, not the code. The build then records the host as refusing mac and
//! ios app builds (host.rs) and passes over the host. An ios build whose host
//! has no iOS simulator runtime it can use (simulator.rs) records the host as
//! refusing ios app builds the same way, with `builds host setup` as the fix.
//! The build then runs again on another Mac, since placement passes over a
//! host recorded this way.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::num::NonZeroU8;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::app_build_purpose::Purpose;
use crate::app_build_step_failure::StepRead;
use crate::app_build_step_shots::{BaseRun, Pictures, ReusedRead, ShotsUse};
use crate::app_config::{
    CONFIG, CheckedOut, Config, PickKind, Picker, Scenes, Step, TestRun, config_in, count_scenes,
    parse_config, parse_scene_count, resolve, run_command_keeping, show_duration,
};
use crate::app_job::AppJob;
use crate::app_landing::covers_prefix;
use crate::app_place;
use crate::app_remote::{RemoteApp, fetched_local_source, local_source};
use crate::app_site::Site;
use crate::app_timing::{
    BuildRecords, BuiltCommit, RunRecord, StepKind, StepRecord, StepResult, Timer,
};
use crate::cargo_run::APP_BUILD_PROJECT_VARIABLE;
use crate::checkout::Checkout;
use crate::claim::Claim;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::group_run::{self, Found, Keep, Within};
use crate::host::{AppFault, Refused, Ssh};
use crate::install_gate;
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::programs::Pinned;
use crate::project_flag::PROJECT;
use crate::run_end::RunEnd;
use crate::shot_findings;
use crate::shots_cache;
use crate::shots_cache::MissCause;
use crate::shots_compose;
use crate::shots_compose::Saved;
use crate::shots_declared::ShotDeclarations;
use crate::step_failure::StepFailure;
use crate::system::System;
use crate::tool::Tool;
use crate::window_lock::Access;

/// Set by the parent in each app's process: print the marker line below once
/// the tree is known.
const PREFIXED: &str = "BUILDS_APP_BUILD_PREFIXED";
/// Set by the parent to the lane's list of shots comparisons it reused.
const REUSED_SHOTS: &str = "BUILDS_APP_BUILD_REUSED_SHOTS";
/// A line of a lane's output that names the tree it builds in; the parent
/// changes the prefix and prints nothing.
const TREE_MARKER: &str = "\u{1}builds-app-tree ";

/// The prefix for <lane>'s lines once <line> is the marker naming a tree;
/// None for any other line.
fn prefix_from_marker(lane: &str, line: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(line).ok()?;
    let name = text.strip_prefix(TREE_MARKER)?.trim_end();
    Some(format!("[{lane} {name}] "))
}

/// How long the parent waits, after a lane's process has ended, for the end of
/// its output: a step may leave a process behind (a build server) that holds
/// the pipe open.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// Returns the step a caller named <name>, and fails when <config> has no
/// such step or a `ci-only` line names it.
fn step_named<'a>(config: &'a Config, name: &str) -> Result<&'a Step> {
    let Some(step) = config.steps.iter().find(|step| step.name == name) else {
        let known: Vec<&str> = config.steps.iter().map(|step| step.name.as_str()).collect();
        fail!("{CONFIG} has no step {name} (it has: {})", known.join(", "));
    };
    if step.ci_only {
        fail!(
            "step {name} is CI-only in {CONFIG}, and builds refuses it: {ONLY_WHAT_A_CHANGE_TOUCHES}. Name the change's test classes with --test and its screens' shots with --shots, or run a lane's full set of shots with {ALL_SHOTS} <app>"
        );
    }
    Ok(step)
}

/// The steps of <lane> to run: those named that are in it, in the order
/// named, or all of the lane's that are not CI-only, in the order written,
/// when none is named.
fn chosen(config: &Config, lane: Lane, names: &[String]) -> Result<Vec<Step>> {
    if names.is_empty() {
        return Ok(config
            .steps
            .iter()
            .filter(|step| step.lane == lane && !step.ci_only)
            .cloned()
            .collect());
    }
    names
        .iter()
        .map(|name| {
            let step = step_named(config, name)?;
            if step.lane != lane {
                fail!(
                    "step {name} is in the {} lane, not the {} lane",
                    step.lane.word(),
                    lane.word()
                );
            }
            Ok(step.clone())
        })
        .collect()
}

/// A `--test <lane> <Class>` or `--shots <lane> <prefix>` flag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Class(Lane, String),
    Shots(Lane, shots::Prefix),
}

impl Pick {
    pub fn from_flag(lane: Lane, kind: PickKind, arg: &str) -> Result<Self> {
        match kind {
            PickKind::Class => Ok(Self::Class(lane, arg.to_string())),
            PickKind::Shots => {
                refuse_whole_lane(lane, arg)?;
                let prefix =
                    shots::Prefix::parse(arg).map_err(|error| Fail::Message(error.to_string()))?;
                Ok(Self::Shots(lane, prefix))
            }
        }
    }

    pub fn lane(&self) -> Lane {
        match self {
            Self::Class(lane, _) | Self::Shots(lane, _) => *lane,
        }
    }

    pub fn kind(&self) -> PickKind {
        match self {
            Self::Class(..) => PickKind::Class,
            Self::Shots(..) => PickKind::Shots,
        }
    }

    pub fn argument(&self) -> &str {
        match self {
            Self::Class(_, class) => class,
            Self::Shots(_, prefix) => prefix.as_str(),
        }
    }

    pub fn is_all_shots(&self) -> bool {
        matches!(self, Self::Shots(lane, prefix) if prefix.as_str() == lane.all_shots_prefix())
    }

    pub fn prefixes(picks: &[Self]) -> impl Iterator<Item = &shots::Prefix> {
        picks.iter().filter_map(|pick| match pick {
            Self::Class(..) => None,
            Self::Shots(_, prefix) => Some(prefix),
        })
    }
}

/// The rule that app-build names when it refuses a `--test` argument that is
/// no type name, a `--shots` prefix that selects every shot of its lane, or a
/// step that a `ci-only` line names.
pub const ONLY_WHAT_A_CHANGE_TOUCHES: &str = "an app build runs only the test classes and shots of the screens a change touches, and CI runs the full suites";

/// Refuses a shots <prefix> in <lane> that selects every shot of the lane:
/// one that `<lane>.` starts with (`mac.`, `mac`), since every shot name of
/// the lane starts with `<lane>.`. `--all-shots <lane>` asks for that run.
fn refuse_whole_lane(lane: Lane, prefix: &str) -> Result<()> {
    let word = lane.word();
    if lane.all_shots_prefix().starts_with(prefix) {
        fail!(
            "the shots prefix {prefix} selects every shot of the {word} lane, and builds refuses it in --shots: {ONLY_WHAT_A_CHANGE_TOUCHES}. Give a prefix that names the screens the change touches, such as {word}.welcome. for the welcome screens. To check a change to the shots program, {ALL_SHOTS} {word} runs every shot of the lane"
        );
    }
    Ok(())
}

/// The flag that asks for a lane's full set of shots: `--all-shots mac`.
pub const ALL_SHOTS: &str = "--all-shots";

/// The pick of <lane>'s full set of shots: the run of the lane's `shots` line
/// with the prefix every shot of the lane starts with.
pub fn all_shots(lane: Lane) -> Pick {
    Pick::Shots(lane, shots::Prefix::all_of(&lane.app()))
}

/// The command-line words that ask for <pick> in a lane's process, or in a
/// request that names steps: `--all-shots <lane>` for a lane's full set of
/// shots, else the kind's flag, the lane and the argument.
pub fn pick_words(pick: &Pick) -> Vec<String> {
    let lane = pick.lane();
    let words = if pick.is_all_shots() {
        vec![ALL_SHOTS, lane.word()]
    } else {
        vec![pick.kind().flag(), lane.word(), pick.argument()]
    };
    words.into_iter().map(str::to_string).collect()
}

/// The kind of step <name> is, when it is the run of a pick.
pub fn pick_kind_of(name: &str) -> Option<PickKind> {
    PickKind::ALL
        .into_iter()
        .find(|kind| name.starts_with(kind.step_prefix()))
}

/// The picks of <args>, each `--test <lane> <Class>`, `--shots <lane>
/// <prefix>` and `--all-shots <lane>` in the order given, for the lanes
/// <lanes>.
pub fn picks_of(args: &crate::args::Args, lanes: &[Lane]) -> Result<Vec<Pick>> {
    picks_with(args, lanes, |kind, values| {
        let [lane, arg] = values else {
            fail!(
                "{} needs a lane and a {}\n{}",
                kind.flag(),
                kind.what(),
                args.command().usage_text()
            );
        };
        pick_word(kind, arg)?;
        Ok((Lane::parse_in_or_fail(lanes, lane)?, arg))
    })
}

/// The picks of <args> in the order given, for the lanes <lanes>: each
/// `--all-shots <lane>`, and each `--test` and `--shots`, whose values
/// <pick> reads into the lane the pick runs in and its argument.
pub fn picks_with<'a>(
    args: &'a crate::args::Args,
    lanes: &[Lane],
    mut pick: impl FnMut(PickKind, &'a [String]) -> Result<(Lane, &'a str)>,
) -> Result<Vec<Pick>> {
    let mut picks = Vec::new();
    for (flag, values) in args.given_flags() {
        if flag == ALL_SHOTS {
            let [lane] = values else {
                fail!("{ALL_SHOTS} takes one app\n{}", args.command().usage_text());
            };
            picks.push(all_shots(Lane::parse_in_or_fail(lanes, lane)?));
            continue;
        }
        let Some(kind) = PickKind::ALL.into_iter().find(|kind| flag == kind.flag()) else {
            continue;
        };
        let (lane, arg) = pick(kind, values)?;
        picks.push(Pick::from_flag(lane, kind, arg)?);
    }
    Ok(picks)
}

/// Refuses <arg> as the argument of a pick of <kind> unless it is one plain
/// word.
pub fn pick_word(kind: PickKind, arg: &str) -> Result<()> {
    if arg.is_empty() || arg.starts_with('-') || arg.contains(char::is_whitespace) {
        fail!(
            "{} takes one {} name, not {arg:?}",
            kind.flag(),
            kind.what()
        );
    }
    Ok(())
}

/// The refusal for a pick of a kind whose line <config> lacks in <lane>.
fn missing_line(lane: Lane, kind: PickKind, arg: &str) -> Fail {
    Fail::Message(format!(
        "{CONFIG} has no `{} {} ...` line, so it cannot run the {} {arg}",
        kind.line(),
        lane.word(),
        kind.what()
    ))
}

/// Fails when the config has no line that runs a requested pick.
pub fn require_pickers(config: &Config, picks: &[Pick]) -> Result<()> {
    for pick in picks {
        let (lane, kind) = (pick.lane(), pick.kind());
        if config.picker(lane, kind).is_none() {
            return Err(missing_line(lane, kind, pick.argument()));
        }
    }
    Ok(())
}

/// One run of a `test` or `shots` line: the line, and its arguments (every
/// class of the lane's picks that the line runs, or one shots prefix).
struct PickRun<'a> {
    picker: &'a Picker,
    args: Vec<&'a str>,
}

/// What <lane> runs: its steps (<names>, or every one when none is named and
/// no pick is), with the steps `tests_need` names that <names> lacks after
/// them when it builds at all, then the runs of its lines for <picks>. A test
/// class runs through the program <program_of> names for it, the lane's
/// default when
/// None, and each program runs all of its classes in one invocation, placed
/// in the order of its first class: each start of Gradle or xcodebuild takes
/// seconds before any test runs. Each shots prefix runs on its own, since
/// builds caches the findings of each prefix's run; a lane with two or more
/// prefixes first takes all their shots in one capture step (`capture_step`),
/// and each prefix's run then reads them from the picture folder with
/// `--no-capture`. <windowed> gives each prefix's display access, when it
/// captures on the host's display (`shots_declared::windowed_prefixes`).
fn lane_steps(
    config: &Config,
    lane: Lane,
    names: &[String],
    picks: &[Pick],
    windowed: &[(String, Access)],
    program_of: &dyn Fn(&str) -> Result<Option<String>>,
) -> Result<Vec<Step>> {
    lane_steps_with(
        config,
        lane,
        names,
        picks,
        windowed,
        Shooting::whole(),
        program_of,
    )
}

/// How a lane's shots relate to the pictures in the picture folder, for
/// `lane_steps_with`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shooting {
    /// The picture folder caches every shot of the picks: no step captures,
    /// since no app is built.
    folder_caches: bool,
    /// Which part of the build's work on its commit the shots belong to. A
    /// probe's check lists every finding and fails no pair (`--base`), so
    /// that the build learns which scenes have findings before it makes the
    /// run of the merge base they compare with (`LaneBuild::attempt`). The
    /// final check follows a capture that ran earlier in the build, as the
    /// probe's did: it reads the pictures and reports each shot the folder
    /// lacks as one that capture wrote no usable shot of.
    phase: Phase,
}

impl Shooting {
    /// The shots of a whole build of a commit, which capture for themselves.
    fn whole() -> Self {
        Shooting {
            folder_caches: false,
            phase: Phase::Whole,
        }
    }
}

/// The steps that build what the test lines run that run <lane>'s test
/// classes among <picks>, each through the program <program_of> names for
/// it, in the order the steps are written: the lane runs them before those
/// lines.
pub fn tests_need(
    config: &Config,
    lane: Lane,
    picks: &[Pick],
    program_of: &dyn Fn(&str) -> Result<Option<String>>,
) -> Result<Vec<String>> {
    let mut programs = Vec::new();
    for pick in picks {
        if let Pick::Class(own, class) = pick
            && *own == lane
        {
            programs.push(program_of(class)?);
        }
    }
    Ok(needed_by(
        config,
        lane,
        programs.iter().map(Option::as_deref),
    ))
}

/// The steps that build what <lane>'s test lines for <programs> run, in the
/// order the steps are written.
fn needed_by<'a>(
    config: &Config,
    lane: Lane,
    programs: impl Iterator<Item = Option<&'a str>>,
) -> Vec<String> {
    let wanted: BTreeSet<String> = programs
        .flat_map(|program| config.test_line_needs(lane, program))
        .collect();
    config
        .steps
        .iter()
        .filter(|step| wanted.contains(&step.name))
        .map(|step| step.name.clone())
        .collect()
}

/// `lane_steps` for the shots in <shooting>.
fn lane_steps_with(
    config: &Config,
    lane: Lane,
    names: &[String],
    picks: &[Pick],
    windowed: &[(String, Access)],
    shooting: Shooting,
    program_of: &dyn Fn(&str) -> Result<Option<String>>,
) -> Result<Vec<Step>> {
    let folder_caches = shooting.folder_caches;
    let after_earlier_capture = shooting.phase == Phase::Final;
    let mut steps = if names.is_empty() && !picks.is_empty() {
        Vec::new()
    } else {
        chosen(config, lane, names)?
    };
    // The parser gives every lane that uses the simulator and has a test or
    // shots line its device type, and no other lane one.
    let simulator = config.simulator_of(lane);
    let mut runs: Vec<PickRun> = Vec::new();
    for pick in picks.iter().filter(|pick| pick.lane() == lane) {
        let kind = pick.kind();
        let arg = pick.argument();
        let program = match kind {
            PickKind::Class => program_of(arg)?,
            PickKind::Shots => None,
        };
        let Some(picker) = config.picker_in(lane, kind, program.as_deref()) else {
            return Err(missing_line(lane, kind, arg));
        };
        let same = runs.iter_mut().find(|run| std::ptr::eq(run.picker, picker));
        match same {
            Some(run) => run.args.push(arg),
            None => runs.push(PickRun {
                picker,
                args: vec![arg],
            }),
        }
    }
    // A test line runs what its `needs` steps built (bae's runs without
    // building), so a run that checks the commit out builds them there
    // first, or the line would test a tree an earlier build left.
    if !steps.is_empty() {
        let programs = runs
            .iter()
            .filter(|run| run.picker.kind == PickKind::Class)
            .map(|run| run.picker.program.as_deref());
        for name in needed_by(config, lane, programs) {
            if !steps.iter().any(|step| step.name == name) {
                steps.push(step_named(config, &name)?.clone());
            }
        }
    }
    // A lane with several shots prefixes takes all their shots in one run of
    // the shots line (the capture step) and checks all of them in one run
    // that reads the pictures from the picture folder: each start of the
    // app's capture (Gradle, xcodebuild) takes seconds before any shot, and
    // each remote step copies the pictures and starts the checker again.
    for run in runs {
        let kind = run.picker.kind;
        let several = kind == PickKind::Shots && run.args.len() >= 2;
        if several && !folder_caches {
            steps.push(capture_step(
                lane, run.picker, &run.args, windowed, simulator,
            )?);
        }
        let mut command = if several {
            run.picker.command_repeating(&run.args)?
        } else {
            run.picker.command_for(&run.args)
        };
        let scenes = match kind {
            PickKind::Shots => shots_scenes(&command),
            PickKind::Class => None,
        };
        let reads_pictures = (several || folder_caches) && kind == PickKind::Shots;
        if reads_pictures {
            command.push(NO_CAPTURE.to_string());
        }
        // A run after the capture step reports each shot that capture wrote
        // none of as failed.
        if (several && !folder_caches) || (after_earlier_capture && reads_pictures) {
            command.push(AFTER_CAPTURE.to_string());
        }
        if shooting.phase == Phase::Probe && kind == PickKind::Shots {
            command.push(BASE_RUN.to_string());
        }
        steps.push(Step {
            name: format!("{}{}", kind.step_prefix(), run.args.join(" ")),
            lane,
            limit: Some(kind.limit()),
            scenes,
            command,
            place: app_place::Where::Anywhere,
            window: match kind {
                PickKind::Shots if !reads_pictures => window_access(&run.args, windowed),
                PickKind::Shots => None,
                PickKind::Class => run.picker.opens_windows.then_some(Access::Exclusive),
            },
            ci_only: false,
            // A run that reads its shots from the picture folder runs no app.
            simulator: simulator.filter(|_| !reads_pictures).map(str::to_string),
            // A run that reads its shots from the picture folder runs no
            // build tool either.
            tool: if reads_pictures {
                crate::app_config::Tool::Script
            } else {
                run.picker.tool
            },
            tests: match kind {
                PickKind::Class => Some(TestRun {
                    limits: run.picker.limits.clone(),
                    reports: config
                        .results_of(lane)
                        .into_iter()
                        .filter(|path| path.rsplit('/').next() == Some("test-results"))
                        .collect(),
                }),
                PickKind::Shots => None,
            },
        });
    }
    Ok(steps)
}

/// The scenes a shots run of <command> takes, which its limit grows with
/// (`PickKind::scene_time`); none for a line that is not the checker.
fn shots_scenes(command: &[String]) -> Option<Scenes> {
    PickKind::Shots
        .scene_time()
        .zip(crate::app_config::counting(command))
        .map(|(each, count)| Scenes { count, each })
}

/// The strongest display access that a step's selected prefixes need.
fn window_access(args: &[&str], prefixes: &[(String, Access)]) -> Option<Access> {
    prefixes
        .iter()
        .filter(|(prefix, _)| args.contains(&prefix.as_str()))
        .map(|(_, access)| *access)
        .max()
}

/// The start of the name of a lane's capture step (`capture_step`).
const CAPTURE_STEP: &str = "capture shots ";

/// The flag of `builds shots run` that makes a run fail instead of capturing
/// when the picture folder lacks a shot it takes.
const NO_CAPTURE: &str = "--no-capture";

/// The shots program's flag that says the lane's capture step ran before the
/// run (`builds shots run --after-capture`).
const AFTER_CAPTURE: &str = "--after-capture";

/// The flag of `builds shots run` that makes the run list every finding and
/// fail no pair, as the run of a merge base does.
const BASE_RUN: &str = "--base";

/// The flag of `builds shots run` that takes the selected shots into the
/// picture folder and ends there.
const CAPTURE_ONLY: &str = "--capture-only";

/// Whether <step> reads or writes the picture folder: a shots run or a lane's
/// capture step.
fn takes_pictures(step: &Step) -> bool {
    pick_kind_of(&step.name) == Some(PickKind::Shots) || is_capture(&step.name)
}

/// Whether the step named <name> is a lane's capture step.
pub fn is_capture(name: &str) -> bool {
    name.starts_with(CAPTURE_STEP)
}

/// The step that takes the shots of all of <prefixes> into the picture folder
/// in one run of the lane's `shots` line <picker>, which the runs of the
/// prefixes then read (`lane_steps`). It opens windows when a prefix
/// selects a scene shown in its window (<windowed>), runs in the host's
/// simulator device of the type <simulator> when the lane has one, and its
/// limit grows with the scenes of every prefix.
fn capture_step(
    lane: Lane,
    picker: &Picker,
    prefixes: &[&str],
    windowed: &[(String, Access)],
    simulator: Option<&str>,
) -> Result<Step> {
    let mut command = picker.command_repeating(prefixes)?;
    let scenes = shots_scenes(&command);
    command.push(CAPTURE_ONLY.to_string());
    Ok(Step {
        name: format!("{CAPTURE_STEP}{}", prefixes.join(" ")),
        lane,
        limit: Some(PickKind::Shots.limit()),
        scenes,
        command,
        place: app_place::Where::Anywhere,
        window: window_access(prefixes, windowed),
        ci_only: false,
        simulator: simulator.map(str::to_string),
        tests: None,
        tool: picker.tool,
    })
}

/// Where an app's tree must be to run all of <steps>, on the host the
/// caller chose when it chose one: this Mac for the name of this Mac, else the
/// host. Fails when a step that stays on this Mac (`place_of`) cannot run
/// there.
pub fn place_for(steps: &[Step], host: Option<&str>) -> Result<app_place::Where> {
    let required = place_of(steps);
    let Some(name) = host else {
        return Ok(required);
    };
    let chosen = app_place::Where::on_host(name);
    if required == app_place::Where::Here && chosen != app_place::Where::Here {
        let kept: Vec<&str> = steps
            .iter()
            .filter(|step| step_stays_here(step))
            .map(|step| step.name.as_str())
            .collect();
        fail!(
            "--host {name} cannot run {}: {CONFIG} keeps them on this Mac with a `here` line",
            kept.join(", ")
        );
    }
    Ok(chosen)
}

/// Whether <step> runs only on this Mac: the repo keeps it there (a `here`
/// line, such as the signed app). A step in the simulator of a build on a
/// Mac that keeps no simulator devices runs on this Mac on its own
/// (`DeviceCopy`), so it keeps no build here.
fn step_stays_here(step: &Step) -> bool {
    step.place == app_place::Where::Here
}

/// Where an app's tree must be to run all of <steps>: on this Mac when any of
/// them stays there (`step_stays_here`), else on the Mac where its first
/// step would finish first (app_place.rs `Hosts`).
pub fn place_of(steps: &[Step]) -> app_place::Where {
    if steps.iter().any(step_stays_here) {
        app_place::Where::Here
    } else {
        app_place::Where::Anywhere
    }
}

/// The names in <names> that are steps of <lane> in <config>, in order.
fn names_in(config: &Config, lane: Lane, names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|name| {
            config
                .steps
                .iter()
                .any(|step| step.name == **name && step.lane == lane)
        })
        .cloned()
        .collect()
}

/// What a tree last built for an app: the commit (full id) and the steps that
/// finished on it, in the order run. Kept in `Places::app_built_file`.
#[derive(Debug, PartialEq, Eq)]
struct Built {
    commit: String,
    steps: Vec<String>,
}

impl Built {
    fn read(file: &Path) -> Result<Option<Built>> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => fail!("reading {}: {error}", file.display()),
        };
        let mut lines = text.lines();
        let Some(commit) = lines.next().filter(|line| !line.is_empty()) else {
            fail!("{} names no commit", file.display());
        };
        let steps = lines
            .next()
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_string)
            .collect();
        Ok(Some(Built {
            commit: commit.to_string(),
            steps,
        }))
    }

    /// Written in one rename, so a reader never sees half of it.
    fn write(&self, file: &Path) -> Result<()> {
        crate::whole_file::write(file, format!("{}\n{}\n", self.commit, self.steps.join(" ")))
    }

    fn clear(file: &Path) -> Result<()> {
        match std::fs::remove_file(file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                fail!("removing {}: {error}", file.display())
            }
            _ => Ok(()),
        }
    }

    /// Whether a run of picks of <wanted> (named <asked> by the caller) may go
    /// ahead in <checkout>, which is on <head> and last built <built>: the
    /// build must be of <wanted> and have run each step of <needed>, the
    /// steps that build what the runs test.
    fn allows_class_run(
        built: Option<&Built>,
        needed: &[String],
        checkout: &str,
        asked: &str,
        wanted: &str,
        head: &str,
    ) -> Result<()> {
        let hint = "name the steps that build it (a run of only --test or --shots flags tests what the checkout holds)";
        let Some(built) = built else {
            fail!("{checkout} has no finished build to test {asked} ({wanted}) against: {hint}");
        };
        if built.commit != wanted {
            fail!(
                "{checkout} last built {} (steps: {}), not {asked} ({wanted}): {hint}",
                built.commit,
                built.steps.join(" ")
            );
        }
        if head != wanted {
            fail!("{checkout} built {wanted} but is now on {head}: {hint}");
        }
        let skipped: Vec<&str> = needed
            .iter()
            .filter(|step| !built.steps.contains(step))
            .map(String::as_str)
            .collect();
        if !skipped.is_empty() {
            fail!(
                "{checkout} built {asked} ({wanted}) with steps {}, which leave out {}, the steps that build what the test line runs: {hint}",
                built.steps.join(" "),
                skipped.join(" ")
            );
        }
        Ok(())
    }
}

/// How a lane's steps ended, when none failed because of the code.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    Finished,
    /// The host holds a window step that another Mac can run now, and the
    /// build leaves the host for it (`AppJob::hold_display`).
    Left,
    /// The host failed the lane, not the code: a step failed after printing
    /// a line that says so (`HOST_FAULTS`), or the host has no iOS simulator
    /// runtime the lane can use (simulator.rs `Unusable`). What the host
    /// refuses from now on, and what it said.
    HostFault(AppFault, String),
}

/// The lines a mac lane step prints when the host failed it, not the code,
/// each with what the host refuses once a step failed after printing it.
const HOST_FAULTS: [(&str, AppFault); 2] = [
    (crate::xcode::CANNOT_START, AppFault::Xcode),
    (
        crate::ui_test_settings::AUTOMATION_TIMED_OUT,
        AppFault::UiAutomation,
    ),
];

/// The texts of `HOST_FAULTS`, which a mac lane step's run watches for.
const HOST_FAULT_TEXTS: &[&str] = &[HOST_FAULTS[0].0, HOST_FAULTS[1].0];

/// What the host refuses after a step failed having printed <said>, a line
/// that holds one of `HOST_FAULT_TEXTS`.
fn refused_after(said: &str) -> AppFault {
    HOST_FAULTS
        .iter()
        .find(|(text, _)| said.contains(text))
        .map(|(_, refused)| *refused)
        .expect("the watch keeps only a line that holds one of the texts")
}

/// What a step's run keeps of its output: all of it for a shots run, whose
/// findings the shots cache holds (<all>), the first line saying the host
/// failed the step when the lane watches for one (<fault>), and each line
/// for <read>. The run also stops the step once <overrun> names an overrun,
/// and when it printed nothing for its limit, after <sample> has kept where
/// the step's processes wait.
fn keep_for<'a>(
    kind: StepKind,
    all: &'a group_run::Captured,
    fault: Option<&'a Found>,
    read: &'a group_run::EachLine,
    overrun: &group_run::OverrunWatch,
    sample: impl Fn() -> String + Send + Sync + 'static,
) -> Keep<'a> {
    Keep {
        all: (kind == StepKind::Shots).then_some(all),
        line_with: fault.map(|found| (HOST_FAULT_TEXTS, found)),
        each_line: Some(read),
        overrun: Some(Arc::new(group_run::Overrun::new(overrun, sample))),
    }
}

/// What a lane prints before each line about how its tests ran, and what the
/// build repeats when it ends (`Tail`).
const TEST_TIMES: &str = "test times";

/// The tests a step ran, with their times: those <times> read from the
/// step's output, or, for a run with JUnit report folders (a Gradle run's),
/// those the step wrote in <results> since <since>.
fn test_times_of(
    times: &crate::test_times::TestTimes,
    run: &TestRun,
    results: &Path,
    since: i64,
) -> Result<Vec<crate::test_times::TestTime>> {
    if run.reports.is_empty() {
        return Ok(times.tests());
    }
    let mut reported = Vec::new();
    for path in &run.reports {
        reported.extend(crate::test_times::junit_tests(&results.join(path), since)?);
    }
    Ok(reported)
}

/// <command> run with the variables <set> (`NAME`, value) in its
/// environment; <command> itself when there are none.
pub(crate) fn with_variables(command: Vec<String>, set: &[(&str, String)]) -> Vec<String> {
    if set.is_empty() {
        return command;
    }
    ["env".to_string()]
        .into_iter()
        .chain(set.iter().map(|(name, value)| format!("{name}={value}")))
        .chain(command)
        .collect()
}

/// Runs <steps> in the checkout <top>, as `run_steps_with` does with <watch>,
/// with <system>'s programs.
#[allow(clippy::too_many_arguments)]
fn run_steps(
    top: &Path,
    held: &AppJob,
    steps: &[Step],
    log: &mut Vec<StepRecord>,
    shots: &ShotsCache,
    xcode_settings: &Path,
    watch: bool,
    system: &System,
    programs: &Path,
    other: Option<OtherMac>,
) -> Result<Ended> {
    run_steps_with(
        held,
        steps,
        log,
        watch,
        &mut LocalSteps {
            top,
            root: held.builds_root(),
            shots,
            xcode_settings,
            system,
            programs,
            prepared: false,
            pool_root: held.pool_root(),
            other,
        },
    )
}

/// Where a lane's steps run, and what a step's run needs from the checkout it
/// runs in.
trait StepRunner {
    /// The shots cache the runner's shots steps read and write.
    fn shots(&self) -> &ShotsCache;

    /// The folder on this Mac that holds what a step wrote in the checkout
    /// and agents read, by its path in the checkout (`Step::reports`): the
    /// checkout itself here, the folder a host's results are copied back to
    /// for a checkout there. None for a runner that has none.
    fn results_folder(&self) -> PathBuf;

    /// The number of scenes <count> prints when it runs in the checkout.
    fn scenes(&mut self, count: &[String]) -> Result<usize>;

    /// The host a step in the simulator runs on when it is not the
    /// checkout's: this Mac, for a checkout on a host that keeps no simulator
    /// devices (host.rs `keeps_simulators`). None runs it on the checkout's
    /// host.
    fn device_host(&self) -> Option<crate::host::Host>;

    /// Puts in place, before the step leases its device, what a step in the
    /// simulator reads when `device_host` names a Mac that is not the
    /// checkout's: the checkout's copy there and its `built` folders. The
    /// copy takes seconds, and the device waits for none of them.
    fn stage_for_device(&mut self) -> Result<()> {
        Ok(())
    }

    /// Makes the simulator device <device> that the run leased on <host>'s
    /// record (the checkout's host, or the one `device_host` named), of
    /// <device_type>, on that host, and boots it (simulator.rs `ready`),
    /// writing each change of a device to <log>: its id, or why the host
    /// cannot run it.
    fn ready_simulator(
        &mut self,
        host: &str,
        log: &crate::simulator_log::Log,
        device: &str,
        device_type: &str,
    ) -> Result<std::result::Result<String, crate::simulator::Unusable>>;

    /// Ends the apps that run in the simulator device <device>, whose id is
    /// <udid>, and uninstalls its apps that are not Apple's, on <host>'s
    /// record (as `ready_simulator`), once the step that ran in it ends.
    fn end_simulator_apps(&mut self, host: &str, device: &str, udid: &str) -> Result<()>;

    /// Installs the toolchain the checkout pins, runs its `prepare` programs
    /// and puts in place its built tools, where the steps run, before the
    /// run reserves anything for its first step: the waits for the locks of
    /// that work (rust_toolchain.rs, built_tools.rs) hold no place and no core
    /// token, and the
    /// `builds cargo` runs of the steps prepare nothing. A runner whose steps
    /// run on a host leaves this to the host's own `builds cargo` runs.
    fn prepare(&mut self) -> Result<()> {
        Ok(())
    }

    /// Looks in the store for the outputs a stored step's inputs kept
    /// (step_store.rs `look`), where the step would run, before the step
    /// reserves anything. A hit puts the outputs in place, and the run
    /// reserves nothing. A miss waits for the lock of the step's key, since another
    /// run of the key may keep its outputs meanwhile, and returns the lock,
    /// which the run keeps until the step ends. A runner that leaves the look
    /// to the step's own command (a checkout on a host) and a step that is no
    /// stored step miss with no lock.
    fn reuse_stored(&mut self, _step: &Step) -> Result<crate::step_store::Look> {
        Ok(crate::step_store::Look::Absent {
            key: None,
            lock: None,
        })
    }

    /// Whether the runner has a tree on another Mac for a stored step
    /// (`movable`), which `can_run_away_on` names.
    fn runs_away(&self) -> bool {
        false
    }

    /// Whether a stored step may run in the build's tree on <host>, a Mac
    /// other than the build's.
    fn can_run_away_on(&self, _host: &crate::host::Host) -> bool {
        false
    }

    /// The tree on <host> where a stored step of the build in the tree
    /// <tree> (its run's name for it) runs (app_step_place.rs `Tree`).
    fn away_tree(
        &self,
        _tree: &str,
        _host: &crate::host::Host,
    ) -> Result<crate::app_step_place::Tree> {
        fail!("this build's steps have no tree on another Mac")
    }

    /// The project's store, whose recorded steps say how long a step takes
    /// in a cold tree (app_step_place.rs); None for a build of no project.
    fn store_database(&self) -> Option<PathBuf> {
        None
    }

    /// The bytes of what the output patterns <outputs> match in the
    /// checkout, from its last run of the step; None when they match
    /// nothing yet.
    fn home_bytes(&self, _outputs: &[String]) -> Result<Option<u64>> {
        Ok(None)
    }

    /// Readies the checkout's tree on <host>, the other Mac, for a stored
    /// step that runs there (`movable`): claims it at the checkout's commit.
    /// False when <host> took no tree, which the runner says: the step then
    /// runs in the checkout. Fails for a runner that has no other Mac.
    fn stage_away(&mut self, _host: &crate::host::Host) -> Result<bool> {
        fail!("this build's steps have no tree on another Mac")
    }

    /// Runs <step> (of <kind>) for at most <limit>, in the simulator devices
    /// <simulator> when given, watching for a line of `HOST_FAULTS` when
    /// given where to keep it, and giving each line of its output to the
    /// reader. The step runs with its host's cores in `BUILDS_CORES`, the
    /// id of its <reservation>, which marks its processes
    /// (`reservations::ID_VARIABLE`), and the FIFO of <job> (when the
    /// step's build started, and what the step is), as
    /// which it joins its host's token pool (token_pool.rs). With
    /// <overrun>, the run stops the step once the watch names an overrun,
    /// after it has kept a sample of the step's processes.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        step: &Step,
        limit: Duration,
        kind: StepKind,
        simulator: Option<&str>,
        step_job: (&crate::reservations::Reservation, (i64, &str)),
        fault: Option<&Found>,
        read: &group_run::EachLine,
        overrun: &group_run::OverrunWatch,
    ) -> Result<Within>;
}

/// The outputs of <step> when it may run on the other Mac on its own: a
/// stored step, whose outputs its `stored` lines declare, so they can come
/// back to the build's tree; and not one the repo keeps here, one that opens
/// windows or one in the simulator. Every other step reads the compile tree
/// of the steps before it, which no line declares, so it runs in the build's
/// tree.
fn movable(step: &Step) -> Option<Vec<String>> {
    if step.place == app_place::Where::Here || step.window.is_some() || step.simulator.is_some() {
        return None;
    }
    crate::step_store::Stored::unwrap(&step.command).map(|(_, stored, _)| stored.outputs)
}

/// The kind of <step>, by its name: a test class, a shots run or a step.
fn kind_of(step: &Step) -> StepKind {
    match pick_kind_of(&step.name) {
        Some(PickKind::Class) => StepKind::Test,
        Some(PickKind::Shots) => StepKind::Shots,
        None => StepKind::Step,
    }
}

/// The things of its host that <step> uses.
fn things_of(step: &Step) -> crate::reservations::Things {
    crate::reservations::Things {
        simulator: step.simulator.is_some(),
        gradle: uses_gradle(step),
        window: step.window,
    }
}

/// How <step> asks its host's record for what it needs (app_place.rs
/// `StepAsk`).
pub(crate) fn ask_of(step: &Step) -> app_place::StepAsk<'_> {
    app_place::StepAsk {
        step: &step.name,
        job: job_of(step),
        things: things_of(step),
    }
}

/// The job a step is: a step in the simulator is a simulator job, and any
/// other is the job of the build tool it runs (app_config.rs `Tool`).
fn job_of(step: &Step) -> crate::reservations::Job {
    if step.simulator.is_some() {
        crate::reservations::Job::Simulator
    } else {
        step.tool.job()
    }
}

/// The variables a step runs with, given its <reservation> and the id of
/// the simulator device <simulator> it uses. The cores go in
/// `BUILDS_CORES`, which the command passes to the build tool it starts
/// (xcodebuild's `-jobs`, Gradle's `--max-workers`, the test threads), and
/// within which the step's `builds cargo` runs compile. The device goes in
/// `BUILDS_SIMULATOR`. With the reservation's id, they tell the host which
/// processes are the step's (`reservations::ID_VARIABLE`), and with
/// `step_meter::GRADLE_VARIABLE` for a step that <uses_gradle>, which warm
/// things the step's hold measures (step_meter.rs).
fn step_variables(
    reservation: &crate::reservations::Reservation,
    simulator: Option<&str>,
    uses_gradle: bool,
) -> Vec<(&'static str, String)> {
    let gradle = uses_gradle.then(|| (crate::step_meter::GRADLE_VARIABLE, "1".to_string()));
    reservation
        .variables()
        .into_iter()
        .chain(simulator.map(|udid| (crate::simulator::VARIABLE, udid.to_string())))
        .chain(gradle)
        .collect()
}

/// Whether <step> uses the Gradle daemons, which it holds the host's Gradle
/// lock for while it runs: a step that runs Gradle, and no other.
fn uses_gradle(step: &Step) -> bool {
    step.tool == crate::app_config::Tool::Gradle
}

/// Makes this Mac's simulator device <device> of <device_type>, whose data
/// <root> keeps, and boots it with <system>'s programs (simulator.rs
/// `ready`), writing each change to <log>.
fn ready_here(
    system: &System,
    root: &crate::simulator::BuildsRoot,
    log: &crate::simulator_log::Log,
    device: &str,
    device_type: &str,
) -> Result<std::result::Result<String, crate::simulator::Unusable>> {
    crate::simulator::ready(
        &mut |script, what| crate::host::output_here(system, script, what),
        log,
        root,
        device,
        device_type,
    )
}

/// What a look finds for a step that is no stored step.
fn no_stored_step() -> Result<crate::step_store::Look> {
    Ok(crate::step_store::Look::Absent {
        key: None,
        lock: None,
    })
}

/// The steps that run in the checkout <top> here, with the Xcode settings file
/// that the checkout needs (xcode_cache.rs), and the programs that act on
/// this Mac (system.rs).
struct LocalSteps<'a> {
    top: &'a Path,
    /// This Mac's builds root, which keeps its simulator devices' data.
    root: crate::simulator::BuildsRoot,
    shots: &'a ShotsCache,
    xcode_settings: &'a Path,
    system: &'a System,
    /// The folder of the build's programs, under whose `builds programs hold`
    /// each step runs (programs.rs).
    programs: &'a Path,
    /// Whether `prepare` ran: the steps' variables then name the checkout
    /// (`cargo_run::PREPARED_VARIABLE`).
    prepared: bool,
    /// The folder of this Mac's token pool, which the steps join
    /// (`Places::token_pool`).
    pool_root: &'a Path,
    /// The build's tree on the other Mac, where its stored steps may run;
    /// None for a runner whose steps all run in <top>.
    other: Option<OtherMac<'a>>,
}

/// The tree on the other Mac of a build whose tree is on this Mac, where its
/// stored steps run when they would finish first there (`movable`).
struct OtherMac<'a> {
    with: &'a StepsWith<'a>,
    held: &'a AppJob,
    /// The build's tree on each Mac where a stored step placed there claimed
    /// one.
    remotes: Vec<RemoteApp>,
}

impl StepRunner for LocalSteps<'_> {
    fn shots(&self) -> &ShotsCache {
        self.shots
    }

    fn device_host(&self) -> Option<crate::host::Host> {
        None
    }

    fn results_folder(&self) -> PathBuf {
        self.top.to_path_buf()
    }

    fn scenes(&mut self, count: &[String]) -> Result<usize> {
        count_scenes(self.top, count)
    }

    fn ready_simulator(
        &mut self,
        _host: &str,
        log: &crate::simulator_log::Log,
        device: &str,
        device_type: &str,
    ) -> Result<std::result::Result<String, crate::simulator::Unusable>> {
        ready_here(self.system, &self.root, log, device, device_type)
    }

    fn end_simulator_apps(&mut self, _host: &str, device: &str, udid: &str) -> Result<()> {
        let system = self.system;
        crate::simulator::end_apps(
            &mut |script, what| crate::host::output_here(system, script, what),
            device,
            udid,
        )
    }

    fn prepare(&mut self) -> Result<()> {
        if let Some(checkout) = crate::checkout::Checkout::at_keeping_env(self.top)? {
            let places = Places::from_env()?;
            crate::cargo_run::prepare_before_reserving(
                &places,
                &self.system.ssh(&places.root),
                &checkout,
                self.top,
                &|name: &str| std::env::var_os(name),
            )?;
        }
        self.prepared = true;
        Ok(())
    }

    fn reuse_stored(&mut self, step: &Step) -> Result<crate::step_store::Look> {
        let Some((name, stored, command)) = crate::step_store::Stored::unwrap(&step.command) else {
            return no_stored_step();
        };
        let root = crate::step_store::root(&Places::from_env()?);
        crate::step_store::look(
            &root,
            self.top,
            &name,
            &stored,
            &command,
            crate::step_store::Lock::Take,
        )
    }

    fn runs_away(&self) -> bool {
        self.other.is_some()
    }

    fn can_run_away_on(&self, host: &crate::host::Host) -> bool {
        self.other.is_some() && host.target.is_some()
    }

    /// The build's tree on <host> when an earlier step claimed it, else the
    /// job worktree of this checkout that a claim takes first (remote.rs
    /// `pinned_name`); a claim takes `<name>.<n>` only while another job
    /// holds that one, which no placement can know before it claims.
    fn away_tree(
        &self,
        tree: &str,
        host: &crate::host::Host,
    ) -> Result<crate::app_step_place::Tree> {
        let claimed = self
            .other
            .iter()
            .flat_map(|other| &other.remotes)
            .find(|remote| remote.host.name == host.name)
            .map(|remote| remote.tree());
        let checkout = match claimed {
            Some(claimed) => claimed,
            None => crate::app_job::tree_name(host, &crate::remote::pinned_name(self.top)?),
        };
        Ok(crate::app_step_place::Tree {
            checkout,
            away_of: tree.to_string(),
            host: host.name.clone(),
        })
    }

    fn store_database(&self) -> Option<PathBuf> {
        self.other.as_ref().and_then(|other| other.with.database())
    }

    fn home_bytes(&self, outputs: &[String]) -> Result<Option<u64>> {
        crate::app_step_place::outputs_bytes(self.top, outputs)
    }

    fn stage_away(&mut self, host: &crate::host::Host) -> Result<bool> {
        let top = self.top;
        let Some(other) = self.other.as_mut() else {
            fail!("this build's steps have no tree on another Mac");
        };
        if other
            .remotes
            .iter()
            .any(|remote| remote.host.name == host.name)
        {
            return Ok(true);
        }
        let sha = crate::app_config::run_git(top, &["rev-parse", "HEAD"])?
            .trim()
            .to_string();
        match other.held.claim_tree_on(host, (top, &sha))? {
            Ok(remote) => {
                other.remotes.push(remote);
                Ok(true)
            }
            Err(said) => {
                note(format!(
                    "host {} took no job worktree for the build's stored steps, so they run in {}: {said}",
                    host.name,
                    top.display()
                ));
                Ok(false)
            }
        }
    }

    /// A shots run compares with its before run, read where the cache holds
    /// it, takes the board pictures earlier runs drew from the cache's picture
    /// folder, and caches the findings it printed. While the shots program
    /// runs, the step holds the shared lock that keeps the prune from deleting
    /// what it reads or writes in the folder `shots` (shots_cache.rs).
    fn run(
        &mut self,
        step: &Step,
        limit: Duration,
        kind: StepKind,
        simulator: Option<&str>,
        (reservation, job): (&crate::reservations::Reservation, (i64, &str)),
        fault: Option<&Found>,
        read: &group_run::EachLine,
        overrun: &group_run::OverrunWatch,
    ) -> Result<Within> {
        // A stored step that reserved on the other Mac runs in the build's
        // tree there, and its outputs come back here (`movable`).
        if reservation.host != crate::host::LOCAL {
            let top = self.top;
            let remote = self.other.as_mut().and_then(|other| {
                let with = other.with;
                other
                    .remotes
                    .iter_mut()
                    .find(|remote| remote.host.name == reservation.host)
                    .map(|remote| (with, remote))
            });
            let Some((with, remote)) = remote else {
                fail!(
                    "step {} runs on host {}, and the build has no tree there",
                    step.name,
                    reservation.host
                );
            };
            let Some(outputs) = movable(step) else {
                fail!(
                    "step {} runs on host {}, and only a stored step runs on a Mac other than its build's",
                    step.name,
                    reservation.host
                );
            };
            let ran = run_remote_step(
                remote,
                step,
                limit,
                kind,
                simulator,
                (reservation, job),
                with,
                fault,
                read,
                overrun,
            );
            return bring_back(ran, || remote.bring_outputs(&outputs, top));
        }
        let (top, shots) = (self.top, self.shots);
        let kept = group_run::Captured::default();
        let sampler = {
            let (system, id) = (self.system.clone(), reservation.id());
            let script = crate::app_remote::shell_line(&crate::programs::sample_words(
                &self.programs.to_string_lossy(),
                &id,
                &top.to_string_lossy(),
            ));
            move || {
                crate::programs::sample_said(
                    crate::host::output_here(&system, &script, "sampling the hung step")
                        .map_err(|error| error.text()),
                )
            }
        };
        let keep = keep_for(kind, &kept, fault, read, overrun, sampler);
        // The step's processes take their cores from this Mac's token pool
        // until the step ends.
        let tokens = crate::token_pool_job::Tokens::of_env(
            self.pool_root,
            &|name| std::env::var_os(name),
            job.0,
            job.1,
        )?;
        let (mut command, _writing) = if takes_pictures(step) {
            (shots.local_command(step), Some(shots.writing()?))
        } else {
            (step.command.clone(), None)
        };
        // A step that opens windows holds this Mac's display on while it runs.
        if step.window.is_some() {
            command = crate::app_remote::keeping_display_on(self.system, step.lane, &command)?;
        }
        let outcome = run_command_keeping(
            top,
            &command,
            Some(limit),
            keep,
            self.xcode_settings,
            &{
                let mut variables = step_variables(reservation, simulator, uses_gradle(step));
                variables.extend(tokens.variables());
                if self.prepared {
                    variables.push((
                        crate::cargo_run::PREPARED_VARIABLE,
                        top.to_string_lossy().into_owned(),
                    ));
                }
                variables
            },
            self.programs,
        );
        if kind == StepKind::Shots {
            shots.cache_of(&outcome, &kept, step, &mut LocalRun(top));
        }
        outcome
    }
}

/// The steps that run in a checkout on a host, under the build's programs,
/// and its steps in the simulator, which run in the checkout's copy on this
/// Mac when the host keeps no simulator devices (`DeviceCopy`).
struct RemoteSteps<'a> {
    remote: &'a mut RemoteApp,
    with: &'a StepsWith<'a>,
    /// The checkout's copy on this Mac, once a step in the simulator has
    /// made it.
    copy: Option<DeviceCopy>,
}

impl RemoteSteps<'_> {
    /// Makes the checkout's copy on this Mac at the checkout's commit, with
    /// the lane's `built` folders as the host has them now.
    fn make_copy(&mut self) -> Result<()> {
        if self.with.built.is_empty() {
            fail!(
                "host {} keeps no simulator devices, so this Mac runs the steps in the simulator, and {CONFIG} has no `built {}` line to name the folders they read from the checkout's build",
                self.remote.host.name,
                self.with.shots.lane.word()
            );
        }
        let copy = match self.copy.take() {
            Some(copy) => copy,
            None => DeviceCopy::claim(self.remote, self.with)?,
        };
        let copy = self.copy.insert(copy);
        self.remote.copy_folders(self.with.built, &copy.top)
    }
}

impl StepRunner for RemoteSteps<'_> {
    fn shots(&self) -> &ShotsCache {
        self.with.shots
    }

    fn device_host(&self) -> Option<crate::host::Host> {
        (!self.remote.keeps_simulators()).then(crate::host::Host::local)
    }

    fn stage_for_device(&mut self) -> Result<()> {
        self.make_copy()
    }

    fn runs_away(&self) -> bool {
        true
    }

    /// A stored step of a tree on a host runs on this Mac alone, in the
    /// tree's copy here (`DeviceCopy`).
    fn can_run_away_on(&self, host: &crate::host::Host) -> bool {
        host.target.is_none()
    }

    /// The tree's copy here (`DeviceCopy`), which no build runs in but its
    /// stored and simulator steps.
    fn away_tree(
        &self,
        tree: &str,
        host: &crate::host::Host,
    ) -> Result<crate::app_step_place::Tree> {
        Ok(crate::app_step_place::Tree {
            checkout: self.remote.copy_name(),
            away_of: tree.to_string(),
            host: host.name.clone(),
        })
    }

    fn store_database(&self) -> Option<PathBuf> {
        self.with.database()
    }

    fn home_bytes(&self, outputs: &[String]) -> Result<Option<u64>> {
        self.remote.outputs_bytes(outputs)
    }

    /// The tree's copy here needs none of the `built` folders, since a
    /// stored step reads only its declared inputs.
    fn stage_away(&mut self, _host: &crate::host::Host) -> Result<bool> {
        if self.copy.is_none() {
            self.copy = Some(DeviceCopy::claim(self.remote, self.with)?);
        }
        Ok(true)
    }

    fn results_folder(&self) -> PathBuf {
        self.remote.local_folder()
    }

    fn scenes(&mut self, count: &[String]) -> Result<usize> {
        let held = self.remote.with_programs(self.with.programs, count)?;
        let said = self.remote.run_in(
            &crate::app_remote::shell_line(&held),
            "counting a run's scenes",
        )?;
        parse_scene_count(&said)
    }

    fn ready_simulator(
        &mut self,
        host: &str,
        log: &crate::simulator_log::Log,
        device: &str,
        device_type: &str,
    ) -> Result<std::result::Result<String, crate::simulator::Unusable>> {
        let remote = &mut *self.remote;
        if host != remote.host.name {
            return ready_here(
                remote.ssh().system(),
                &crate::simulator::BuildsRoot::here(&self.with.places.root),
                log,
                device,
                device_type,
            );
        }
        let root = remote.builds_root();
        crate::simulator::ready(
            &mut |script, what| remote.on_host(script, what),
            log,
            &root,
            device,
            device_type,
        )
    }

    fn end_simulator_apps(&mut self, host: &str, device: &str, udid: &str) -> Result<()> {
        let remote = &mut *self.remote;
        if host != remote.host.name {
            let system = remote.ssh().system().clone();
            return crate::simulator::end_apps(
                &mut |script, what| crate::host::output_here(&system, script, what),
                device,
                udid,
            );
        }
        crate::simulator::end_apps(
            &mut |script, what| remote.on_host(script, what),
            device,
            udid,
        )
    }

    fn run(
        &mut self,
        step: &Step,
        limit: Duration,
        kind: StepKind,
        simulator: Option<&str>,
        (reservation, job): (&crate::reservations::Reservation, (i64, &str)),
        fault: Option<&Found>,
        read: &group_run::EachLine,
        overrun: &group_run::OverrunWatch,
    ) -> Result<Within> {
        // A step that reserved in this Mac's record runs in the checkout's copy
        // here (`device_host`).
        if reservation.host != self.remote.host.name {
            let with = self.with;
            let system = self.remote.ssh().system().clone();
            let Some(copy) = self.copy.as_ref() else {
                fail!(
                    "step {} runs on this Mac, and its copy of the checkout was not made before its device was leased",
                    step.name
                );
            };
            let ran = LocalSteps {
                top: &copy.top,
                root: crate::simulator::BuildsRoot::here(&with.places.root),
                shots: with.shots,
                xcode_settings: &copy.settings,
                system: &system,
                programs: with.programs.dir(),
                prepared: false,
                pool_root: &with.places.token_pool,
                other: None,
            }
            .run(
                step,
                limit,
                kind,
                simulator,
                (reservation, job),
                fault,
                read,
                overrun,
            );
            let top = copy.top.clone();
            // A stored step's outputs go to the build's tree on the host
            // (`movable`).
            let ran = match movable(step) {
                Some(outputs) => bring_back(ran, || self.remote.send_outputs(&outputs, &top)),
                None => ran,
            };
            return bring_back(ran, || {
                copy_results(&top, with.results, &self.remote.local_folder())
            });
        }
        run_remote_step(
            self.remote,
            step,
            limit,
            kind,
            simulator,
            (reservation, job),
            self.with,
            fault,
            read,
            overrun,
        )
    }
}

/// Runs <steps> in order, each by <run>, stopping at the first that fails,
/// except a shots run whose output names the pairs that fail it, and the
/// capture step of a merge base: that run did its work, and the capture's
/// prefixes' runs report each shot it wrote none of as one the base never
/// rendered, so the steps after it run, and once they pass the run fails
/// with the first such step's status. A step the host failed stops the run.
/// `run_steps_with` records each step as it starts in the record <held>
/// keeps of its build (app_jobs.rs), and times each step it starts into
/// <log> (app_timing.rs), with what a step that failed or ran past its limit
/// said (app_build_step_failure.rs). With <watch>, each step's run watches for a line of
/// `HOST_FAULTS`, and a step that fails after printing one ends the run with
/// `HostFault`. Once this process got a stop signal, it starts no step and
/// fails, naming the signal; the step the signal ended is recorded as
/// stopped.
fn run_steps_with(
    held: &AppJob,
    steps: &[Step],
    log: &mut Vec<StepRecord>,
    watch: bool,
    runner: &mut dyn StepRunner,
) -> Result<Ended> {
    // The status of the first failed step the lane ran past.
    let mut ran_past = None;
    // The lane's capture step ran: it counted the screenshots, so the shots
    // runs after it only read them from the picture folder.
    let mut capture_ran = false;
    // The runner prepared the checkout, which it does before the first step
    // that reserves.
    let mut prepared = false;
    for step in steps {
        if step.window.is_some() {
            match held.hold_display(&step.name)? {
                crate::host_display::Outcome::Shows => {}
                crate::host_display::Outcome::Leaves => return Ok(Ended::Left),
            }
        }
        let kind = kind_of(step);
        // A run's limit grows with its work, so a long run is not a stuck one.
        let mut scene_count = None;
        let limit = match &step.scenes {
            Some(scenes) => {
                let count = runner.scenes(&scenes.count)?;
                scene_count = Some(count);
                let limit = scenes.limit_for(step.limit(), count)?;
                note(format!(
                    "step {} takes {count} scenes, so its limit is {}",
                    step.name,
                    show_duration(limit)
                ));
                limit
            }
            None => step.limit(),
        };
        // A stored step whose inputs another run kept the outputs of puts
        // them in place here and reserves nothing: it joins no pool and waits
        // for nothing.
        // A step that misses waits for the lock of its key before it
        // reserves, so it holds no place while another run makes the same
        // outputs, and keeps the lock until it ends.
        let (mut _key_lock, mut locked) = (None, None);
        if kind == StepKind::Step && step.tests.is_none() {
            let timer = Timer::start();
            match runner.reuse_stored(step)? {
                crate::step_store::Look::Reused(line) => {
                    note(line);
                    log.push(timer.finish(&step.name, kind, StepResult::Passed));
                    continue;
                }
                crate::step_store::Look::Absent {
                    lock: Some(lock), ..
                } => {
                    _key_lock = Some(lock);
                    locked = Some(Step {
                        command: crate::step_store::Stored::locked(&step.command),
                        ..step.clone()
                    });
                }
                crate::step_store::Look::Absent { lock: None, .. } => {}
            }
        }
        // The checkout's toolchain, prepare programs and tools come before the
        // first reservation, so that the waits for their locks hold no place.
        if !prepared {
            runner.prepare()?;
            prepared = true;
        }
        // A stored step may run on the other Mac, in its tree there, when it
        // would finish first there; its outputs then come back. That tree's
        // own store keeps its outputs, so the step runs there through the
        // store as it is, and the lock of its key here stays held meanwhile.
        let away_host = match movable(step) {
            Some(outputs) if runner.runs_away() => {
                let runner = &*runner;
                // The outputs are measured once, and only when the step may
                // move.
                let bytes = std::cell::OnceCell::new();
                held.place_step(
                    (&step.name, ask_of(step).things),
                    &|host| runner.can_run_away_on(host),
                    &|other| {
                        let bytes = match bytes.get() {
                            Some(measured) => *measured,
                            None => {
                                let measured = runner.home_bytes(&outputs)?;
                                bytes.get_or_init(|| measured);
                                measured
                            }
                        };
                        crate::app_step_place::away_extra(
                            runner.store_database().as_deref(),
                            (&step.name, &runner.away_tree(&held.tree, other)?),
                            bytes,
                        )
                    },
                )?
            }
            _ => None,
        };
        let away_host = match away_host {
            Some(host) if runner.stage_away(&host)? => Some(host),
            _ => None,
        };
        let step = match away_host {
            Some(_) => step,
            None => locked.as_ref().unwrap_or(step),
        };
        // The step asks the checkout's host's record once for its cores, its
        // memory and the things it uses, and holds them while it runs. Its
        // commands get the cores in `BUILDS_CORES` and the reservation's id,
        // by which the host finds the step's processes. A run in the
        // simulator, a shots run among them whatever the number of its
        // scenes, leases one of the host's devices while it readies the
        // device and runs.
        // A step in the simulator of a checkout on a host that keeps no
        // devices asks this Mac's record instead, and runs here.
        let device_host = step.simulator.as_ref().and_then(|_| runner.device_host());
        // What a step in the simulator reads on another Mac is copied there
        // before it asks for a device, so the device waits for no copy.
        if device_host.is_some() {
            runner.stage_for_device()?;
        }
        let reservation = match device_host.as_ref().or(away_host.as_ref()) {
            Some(host) => held.take_on(ask_of(step), host)?,
            None => held.take(ask_of(step))?,
        };
        let mut simulator: Option<(String, String)> = None;
        if let Some(device_type) = &step.simulator {
            let log = held.simulator_log(&step.name, &reservation.host);
            let device = reservation
                .device()
                .expect("a step in the simulator asks for a device");
            match runner.ready_simulator(&reservation.host, &log, &device, device_type)? {
                Ok(udid) => {
                    note(format!(
                        "step {} runs in the simulator device {device} ({udid})",
                        step.name
                    ));
                    simulator = Some((device, udid));
                }
                Err(unusable) => {
                    return Ok(Ended::HostFault(AppFault::Simulator, unusable.words()));
                }
            }
        }
        let udid = simulator.as_ref().map(|(_, udid)| udid.as_str());
        group_run::refuse_when_stopped(&format!("was to start step {}", step.name))?;
        note(format!("step {}", step.name));
        held.runs(&step.name)?;
        let timer = Timer::start();
        let started_at = crate::app_timing::now();
        let found = Found::default();
        let read = StepRead::default();
        let reused = ReusedRead::default();
        let times = crate::test_times::TestTimes::default();
        let usage = crate::app_build_step_usage::UsageRead::default();
        let swift = crate::app_build_step_swift::Read::default();
        let (failures, pictures, timed, measured, compiled) = (
            read.each_line(),
            reused.each_line(),
            times.each_line(),
            usage.each_line(),
            swift.each_line(),
        );
        let each: group_run::EachLine = Arc::new(move |text: &str| {
            failures(text);
            pictures(text);
            timed(text);
            measured(text);
            compiled(text);
        });
        // A test that began and has not ended within its limit stops the
        // step while it still prints, which the quiet limit never does. Every
        // step has the watch, which samples a step stopped for its quiet.
        let check = step
            .tests
            .as_ref()
            .and_then(|run| run.limits.clone())
            .map(|limits| {
                let times = times.clone();
                Arc::new(move || times.overrun(&limits))
                    as Arc<dyn Fn() -> Option<String> + Send + Sync>
            });
        let overrun = group_run::OverrunWatch::new(check);
        let (started_ms, what) = held.pool_job(&step.name);
        let outcome = runner.run(
            step,
            limit,
            kind,
            udid,
            (&reservation, (started_ms, &what)),
            watch.then_some(&found),
            &each,
            &overrun,
        );
        // The device stays booted for the next step, so the step's apps end
        // with it and are uninstalled, and the device keeps only the
        // simulator's own processes and apps. A failure to end them leaves
        // their memory in the device, and their data in its folder, so a step that ran to its end fails with it, naming the
        // device.
        let mut end_failure = None;
        if let Some((device, udid)) = &simulator
            && let Err(error) = runner.end_simulator_apps(&reservation.host, device, udid)
        {
            let said = format!(
                "step {} could not end and uninstall the apps in the simulator device {device}: {}",
                step.name,
                error.text()
            );
            note(said.clone());
            end_failure = Some(said);
        }
        // How well a test run ran, which its reader then says, and the limits
        // a `test-time` line sets for it.
        let tests = match &step.tests {
            Some(run) => test_times_of(&times, run, &runner.results_folder(), started_at)?,
            None => Vec::new(),
        };
        for line in crate::test_times::report(&tests) {
            note(format!("{TEST_TIMES} of {}: {line}", step.name));
        }
        let limits = step.tests.as_ref().and_then(|run| run.limits.as_ref());
        let unread = times.unread();
        for why in &unread {
            note(format!("{TEST_TIMES} of {}: {why}", step.name));
        }
        let mut breaches = match (&outcome, limits) {
            (Ok(Within::Finished), Some(_)) if tests.is_empty() => vec![format!(
                "the run reported no test times, so the test-time limits in {CONFIG} could not be checked"
            )],
            (Ok(Within::Finished), Some(limits)) => crate::test_times::breaches(&tests, limits),
            _ => Vec::new(),
        };
        // A test the run ended with a time no reader could read has no time to
        // check, so a step that ran to its end fails.
        if matches!(&outcome, Ok(Within::Finished)) {
            breaches.extend(unread);
            breaches.extend(end_failure);
        }
        let failed_pairs =
            kind == StepKind::Shots && !read.failure().failed.is_empty() && !read.host_failed();
        let stopped_by = group_run::stop_signal();
        let result = match &outcome {
            Ok(Within::Finished) if !breaches.is_empty() => StepResult::Failed(StepFailure::new(
                Some(breaches.join("\n")),
                Vec::<String>::new(),
            )),
            Ok(Within::Finished) => StepResult::Passed,
            _ if stopped_by.is_some() => StepResult::Stopped,
            Ok(Within::TimedOut) => StepResult::TimedOut(read.failure()),
            Err(_) => StepResult::Failed(read.failure()),
        };
        let mut record = timer.finish(&step.name, kind, result);
        record.swift = swift.compiled();
        record.usage = step_usage(
            &step.name,
            &usage,
            &reservation.host,
            simulator.as_ref().map(|(device, _)| device.clone()),
        );
        if let Some(used) = &record.usage {
            note(format!(
                "step {} took {}, {}",
                step.name,
                crate::hook_stats::seconds(record.wall_ms),
                used.words()
            ));
        }
        let captures = is_capture(&step.name);
        if kind == StepKind::Shots || captures {
            // A step that ended before its run finished counted no
            // screenshots, and neither does a shots run after the capture step.
            let finished = matches!(record.result, StepResult::Passed) || failed_pairs;
            let counted = reused.reused();
            let pictures = match (&counted, finished && !capture_ran) {
                (Ok(reused), true) => Pictures::of(scene_count, *reused),
                _ => None,
            };
            capture_ran |= captures;
            record.shots = Some(runner.shots().use_of(step, pictures));
            if let Err(why) = counted {
                log.push(record);
                fail!("{why}");
            }
        }
        log.push(record);
        if let Some(signal) = stopped_by {
            fail!(
                "the build stopped on {} during step {}",
                group_run::signal_name(signal),
                step.name
            );
        }
        match outcome {
            Ok(Within::Finished) if !breaches.is_empty() => {
                for breach in &breaches {
                    note(format!("{TEST_TIMES} of {}: {breach}", step.name));
                }
                fail!(
                    "step {} ran tests past the time limits its test-time line in {CONFIG} sets: {}",
                    step.name,
                    breaches.join("; ")
                );
            }
            Ok(Within::Finished) => {}
            Ok(Within::TimedOut) => {
                let stopped = overrun
                    .stopped()
                    .expect("a run that timed out recorded why with its watch");
                let quiet = match stopped {
                    group_run::Stopped::Overrun(said) => {
                        fail!(
                            "step {} was stopped, with its process group killed, for a test past its time: {said}; the lock goes to the next build",
                            step.name,
                        );
                    }
                    group_run::Stopped::Quiet(sample) => sample,
                };
                let hint = if pick_kind_of(&step.name).is_some() {
                    String::new()
                } else {
                    format!(
                        " (a `limit {} <time>` line in {CONFIG} sets another)",
                        step.name
                    )
                };
                fail!(
                    "step {} printed nothing for its limit of {} and its process group was killed ({}); the lock goes to the next build{hint}",
                    step.name,
                    show_duration(limit),
                    quiet,
                );
            }
            Err(Fail::Exit(code)) => {
                note(format!("step {} failed (exit {code})", step.name));
                if let Some(said) = found.lock().expect("no thread panicked holding it").take() {
                    return Ok(Ended::HostFault(refused_after(&said), said));
                }
                let why = if failed_pairs {
                    "cached its findings"
                } else if captures && runner.shots().base.is_some() && !read.host_failed() {
                    "is the capture of a merge base, whose prefixes' runs report each shot it wrote none of as one the base never rendered"
                } else {
                    return Err(Fail::Exit(code));
                };
                note(format!(
                    "{} {why}, so the lane runs its other steps",
                    step.name
                ));
                ran_past = ran_past.or(Some(code));
            }
            Err(other) => return Err(other),
        }
    }
    match ran_past {
        Some(code) => Err(Fail::Exit(code)),
        None => Ok(Ended::Finished),
    }
}

/// What step <name> used, from the figures its hold printed to <usage>, on
/// <host> in the leased simulator device <simulator>; None when the hold
/// printed none, such as for a step that ran past its limit, or figures that
/// do not read, which the function says.
fn step_usage(
    name: &str,
    usage: &crate::app_build_step_usage::UsageRead,
    host: &str,
    simulator: Option<String>,
) -> Option<crate::app_build_step_usage::StepUsage> {
    let read = usage
        .measured()?
        .and_then(|measured| crate::app_build_step_usage::StepUsage::of(measured, host, simulator));
    match read {
        Ok(used) => Some(used),
        Err(why) => {
            note(format!("step {name} has no record of what it used: {why}"));
            None
        }
    }
}

/// The repo's `.app-build` at <commit>, read without touching a tree, to
/// tell which apps the steps are in before any build starts. An app's own
/// run reads it again from its tree.
pub fn config_at(places: &Places, repo: &str, commit: &str) -> Result<Config> {
    let source = fetched_local_source(places, repo)?;
    config_in(&source, commit)
}

/// What a lane's build does in its tree (app_site.rs).
impl Site {
    /// The commit <commit> names, and the commit the tree is on now.
    fn resolved_and_head(
        &mut self,
        places: &Places,
        repo: &str,
        commit: &str,
    ) -> Result<(String, String)> {
        let source = self.fetched_source(places, repo)?;
        Ok((resolve(&source, commit)?, self.head()?))
    }

    /// The Mac the tree is on.
    fn host(&self) -> crate::host::Host {
        match self {
            Site::Local(..) => crate::host::Host::local(),
            Site::Remote(remote) => remote.host.clone(),
        }
    }

    /// The cores and load of the tree's Mac now; None when the Mac does not
    /// answer, and the function says so on stderr.
    fn load(&self, places: &Places, ssh: &Ssh) -> Option<crate::host::Load> {
        match self {
            Site::Local(..) => Some(crate::host::Load::here()),
            Site::Remote(remote) => match crate::host::probe(places, ssh, &remote.host) {
                Ok(probe) => Some(probe.load()),
                Err(error) => {
                    note(format!(
                        "host {} did not say its load, so this run's record has none: {error}",
                        remote.host.name
                    ));
                    None
                }
            },
        }
    }

    /// Puts the tree on <commit> and reads the repo's `.app-build` there,
    /// has the tree's Mac install the toolchain the commit pins when it lacks
    /// it, and makes room in the tree's build folders by the caps of the
    /// commit's `.build-dirs` for <job>, the build in the tree
    /// (`AppJob::make_room`), before any step runs. A job worktree switches
    /// to the commit; the worktree the build was asked from must be on it
    /// with nothing changed (app_site.rs `why_not_own`).
    pub fn check_out(
        &mut self,
        places: &Places,
        repo: &str,
        commit: &str,
        job: &AppJob,
    ) -> Result<CheckedOut> {
        let checked = self.switch(places, repo, commit)?;
        job.make_room()?;
        Ok(checked)
    }

    /// `check_out` up to the room-making.
    fn switch(&mut self, places: &Places, repo: &str, commit: &str) -> Result<CheckedOut> {
        let switches = self.switches();
        match self {
            Site::Local(tree) => {
                let sha = resolve(&tree.top, commit)?;
                if switches {
                    crate::app_config::switch_to(&tree.top, &sha)?;
                } else if let Some(why) = crate::app_site::why_not_own(
                    &Checkout::find(&tree.top.to_string_lossy())?,
                    repo,
                    &sha,
                )? {
                    fail!(
                        "the build cannot build {sha} in {}, the worktree it was asked from: {why}",
                        tree.top.display()
                    );
                }
                crate::rust_toolchain::ensure_in(places, &tree.system, &tree.top, &tree.top)?;
                let config = config_in(&tree.top, &sha)?;
                Ok(CheckedOut { sha, config })
            }
            Site::Remote(remote) => {
                let source = fetched_local_source(places, repo)?;
                let sha = resolve(&source, commit)?;
                if let Some(toolchain) = crate::rust_toolchain::at_commit(&source, &sha)? {
                    remote.ensure_toolchain(&toolchain)?;
                }
                remote.switch_to(&source, &sha)?;
                let config = config_in(&source, &sha)?;
                Ok(CheckedOut { sha, config })
            }
        }
    }

    /// Runs <steps> in the checkout with what <with> gives them, as
    /// `run_steps_with` does with its `watch`.
    fn run_steps(
        &mut self,
        held: &AppJob,
        steps: &[Step],
        with: &StepsWith,
        log: &mut Vec<StepRecord>,
    ) -> Result<Ended> {
        match self {
            Site::Local(tree) => run_steps(
                &tree.top,
                held,
                steps,
                log,
                with.shots,
                &tree.settings,
                with.watch,
                &tree.system,
                with.programs.dir(),
                Some(OtherMac {
                    with,
                    held,
                    remotes: Vec::new(),
                }),
            ),
            Site::Remote(remote) => run_steps_with(
                held,
                steps,
                log,
                with.watch,
                &mut RemoteSteps {
                    remote,
                    with,
                    copy: None,
                },
            ),
        }
    }
}

/// What a lane's steps run with.
struct StepsWith<'a> {
    /// The folders a step on a host copies back here after it runs.
    results: &'a [String],
    /// The folders of the checkout that its steps in the simulator read from
    /// its build steps, which a step that runs in the checkout's copy on this
    /// Mac copies there first (`DeviceCopy`).
    built: &'a [String],
    /// Where a shots run caches its findings here.
    shots: &'a ShotsCache,
    /// The build's programs, which a step on a host runs under, copied there
    /// (programs.rs).
    programs: &'a Pinned,
    /// Whether each step's run watches for a line of `HOST_FAULTS`.
    watch: bool,
    /// The project of the app build, which a step on a host carries to its
    /// `builds cargo` runs.
    project: Option<&'a str>,
    /// Where the project's store is, which records a step's `builds cargo`
    /// runs.
    places: &'a Places,
}

impl StepsWith<'_> {
    /// The project's store, which records the build's steps; None for a
    /// build of no project, and when the project's store cannot be named,
    /// which this says.
    fn database(&self) -> Option<PathBuf> {
        let project = self.project?;
        match crate::lists::store::Store::named(self.places, project) {
            Ok(store) => Some(store.database()),
            Err(error) => {
                note(format!(
                    "builds places the build's stored steps with no record of their cold trees: {}",
                    error.text()
                ));
                None
            }
        }
    }
}

/// Runs <step> (of <kind>) in the checkout on a host under the build's
/// programs there, in the simulator device <simulator> when given, watching for a line of `HOST_FAULTS` in <fault> and
/// giving each line to <read>; <with> gives what it runs with. The step joins
/// the host's token pool as <job> (token_pool_job.rs `joined_there`). A shots run
/// compares with its before run, which the run copies to a temporary
/// file on the host and deletes after, and keeps its findings here. Then
/// copies <results> back, since a step that failed or ran out of time has
/// written the reports its reader needs most. A copy that fails fails a step
/// that passed; after a step that failed, the run notes the copy's error and
/// keeps the step's own result.
#[allow(clippy::too_many_arguments)]
fn run_remote_step(
    remote: &mut RemoteApp,
    step: &Step,
    limit: Duration,
    kind: StepKind,
    simulator: Option<&str>,
    (reservation, job): (&crate::reservations::Reservation, (i64, &str)),
    with: &StepsWith,
    fault: Option<&Found>,
    read: &group_run::EachLine,
    overrun: &group_run::OverrunWatch,
) -> Result<Within> {
    let StepsWith { results, shots, .. } = *with;
    let store = takes_pictures(step).then_some(shots);
    // Held while the copies read the before run and the picture folder,
    // which the prune then leaves.
    let reading = store.map(|store| store.writing()).transpose()?;
    let befores = store.map_or_else(Vec::new, |store| store.befores_of(step));
    // The folder each before run is copied to, and its findings.json there.
    let mut folders: Vec<String> = Vec::new();
    let mut placed: Vec<String> = Vec::new();
    for before in &befores {
        if let Compared::With(findings) = before {
            let folder = remote.put_before(findings)?;
            placed.push(format!("{folder}/{}", crate::shot_causes::FILE));
            folders.push(folder);
        }
    }
    let pictures = match store {
        Some(store) => Some(remote.put_pictures(&store.pictures(), &store.tree_part())?),
        None => None,
    };
    drop(reading);
    let command = match (store, &pictures) {
        (Some(store), Some(there)) => {
            store.command(step, before_arguments(&befores, &placed), there)
        }
        _ => step.command.clone(),
    };
    let (mut held, files) = remote.with_programs_and_files(with.programs, &command)?;
    // A step that opens windows holds the host's display on while it runs.
    if step.window.is_some() {
        held = remote.keeping_display_on(&held)?;
    }
    // Its `builds cargo` runs hand their rows back to this build, which
    // records them (cargo_run_return.rs).
    let mut variables: Vec<(&str, String)> = with
        .project
        .map(|project| {
            vec![
                (APP_BUILD_PROJECT_VARIABLE, project.to_string()),
                files.cargo_runs_variable(),
            ]
        })
        .unwrap_or_default();
    variables.extend(step_variables(reservation, simulator, uses_gradle(step)));
    let held = reservation.niced(with_variables(
        crate::token_pool_job::joined_there(job.0, job.1, None, held),
        &variables,
    ));
    let kept = group_run::Captured::default();
    let sampler = remote.sampler(with.programs, &reservation.id())?;
    let keep = keep_for(kind, &kept, fault, read, overrun, sampler);
    let ran = remote.run_step(&held, &command[0], Some(limit), keep);
    let taken = with
        .project
        .map(|project| Ok(crate::lists::store::Store::named(with.places, project)?.database()))
        .transpose()
        .and_then(|database| remote.take_results(&files, database.as_deref()));
    for there in &folders {
        if let Err(error) = remote.remove_temporary(there) {
            note(error.text());
        }
    }
    if let (Some(store), Some(there)) = (store, &pictures) {
        let brought = store.bring_back_pictures(remote, there);
        // The capture step's result is the pictures it brings back: a copy
        // that fails fails a capture that finished, as a failed copy of
        // `results` fails a step that passed.
        if is_capture(&step.name)
            && matches!(ran, Ok(Within::Finished))
            && let Err(error) = brought
        {
            return Err(error);
        }
        if kind == StepKind::Shots {
            store.cache_of(&ran, &kept, step, remote);
        }
    }
    // Rows that cannot be recorded fail a step that passed; after a step
    // that failed, the run notes the error and keeps the step's own result.
    if let Err(error) = taken {
        if matches!(ran, Ok(Within::Finished)) {
            return Err(error);
        }
        note(error.text());
    }
    if results.is_empty() {
        return ran;
    }
    bring_back(ran, || remote.pull(results))
}

/// <ran>, the outcome of a step whose results <copy> then brings to the
/// checkout's folder on this Mac, since a step that failed or ran out of
/// time has written the reports its reader needs most. A step that was
/// stopped copies nothing. A copy that fails fails a step that passed; after
/// a step that failed, the function notes the copy's error and keeps the
/// step's own result.
fn bring_back(ran: Result<Within>, copy: impl FnOnce() -> Result<()>) -> Result<Within> {
    match (copy(), &ran) {
        (Ok(()), _) => ran,
        (Err(error), Ok(Within::Finished)) => Err(error),
        (Err(error), _) => {
            note(error.text());
            ran
        }
    }
}

/// Copies each of <paths> (folders of a checkout) from the checkout <top> on
/// this Mac to `<into>/<path>`, as `app_remote::replace_folders` does.
fn copy_results(top: &Path, paths: &[String], into: &Path) -> Result<()> {
    crate::app_remote::replace_folders(
        &top.to_string_lossy(),
        paths,
        into,
        "-chf",
        &mut |script, path| {
            let mut sh = Command::new("sh");
            sh.arg("-c").arg(script);
            crate::remote::unpack(sh, into, &format!("{path} from {}", top.display()))
        },
    )
}

/// The copy on this Mac of an app build's tree on a host that keeps no
/// simulator devices, where the tree's steps in the simulator run: this Mac's job
/// worktree of the repo for the checkout (remote.rs `claim_here`,
/// `RemoteApp::copy_name`) at the checkout's commit, claimed while the copy
/// exists. Before each such step builds copies the lane's `built` folders
/// there from the host (`RemoteApp::copy_folders`), and after it the lane's
/// `results` folders go to the checkout's folder here, as a step on the
/// host's do. The worktree keeps its files between builds, so a later copy
/// sends only what changed.
struct DeviceCopy {
    places: Places,
    ssh: Ssh,
    repo: String,
    /// The worktree's folder.
    top: PathBuf,
    /// The file Xcode reads its settings from for builds in the worktree
    /// (xcode_cache.rs).
    settings: PathBuf,
    /// The id of the job whose claim holds the worktree.
    id: String,
}

impl DeviceCopy {
    /// Claims the copy of <remote>'s checkout at the commit the checkout is
    /// on.
    fn claim(remote: &mut RemoteApp, with: &StepsWith) -> Result<DeviceCopy> {
        let sha = remote.head()?;
        let (places, ssh) = (with.places.clone(), remote.ssh().clone());
        let (top, id) = crate::remote::claim_here(
            &places,
            &ssh,
            (remote.repo(), &remote.copy_name()),
            &sha,
            crate::setup::Prepare::Yes,
        )?;
        // Made before the settings, so that a failure releases the claim.
        let mut copy = DeviceCopy {
            places,
            ssh,
            repo: remote.repo().to_string(),
            top: PathBuf::from(top),
            settings: PathBuf::new(),
            id,
        };
        copy.settings =
            crate::xcode_cache::settings_for(&copy.places, copy.ssh.system(), &copy.top)?;
        note(format!(
            "host {} keeps no simulator devices, so the steps in the simulator run in {} on this Mac",
            remote.host.name,
            copy.top.display()
        ));
        Ok(copy)
    }
}

impl Drop for DeviceCopy {
    fn drop(&mut self) {
        if let Err(error) = crate::remote::release_here(
            &self.places,
            &self.ssh,
            &self.repo,
            &self.top.to_string_lossy(),
            &self.id,
        ) {
            note(error.text());
        }
    }
}

/// The full id of <git_ref> and the repo's `.app-build` at it, read without
/// touching a tree, with the folder of the repo's checkout they were read
/// from.
pub fn commit_and_config(
    places: &Places,
    repo: &str,
    git_ref: &str,
) -> Result<(std::path::PathBuf, String, Config)> {
    let top = fetched_local_source(places, repo)?;
    let commit = resolve(&top, git_ref)?;
    let config = config_in(&top, &commit)?;
    Ok((top, commit, config))
}

/// The first 12 characters of a commit.
fn short(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}

/// The prefixes of the shots run <step>, which `lane_steps` names `shots
/// <prefix> <prefix>...`, or of the lane's capture step, named `capture shots
/// <prefix> <prefix>...`.
fn shots_prefixes(step: &Step) -> Vec<&str> {
    step.name
        .strip_prefix(CAPTURE_STEP)
        .or_else(|| PickKind::Shots.argument_of_step(&step.name))
        .unwrap_or(&step.name)
        .split_whitespace()
        .collect()
}

/// What a lane's process is given first, after the commit to build, with the
/// ref the caller named (a branch name, or the commit when the caller named
/// one): the run records it as the ref it built (`app_timing::RunRecord`),
/// which is how `builds land` finds a branch's builds.
const BUILT_REF: &str = "--built-ref";

/// What a lane's process is given first when its steps are only what its
/// shots picks need, because no path the branch changes needs a step in the
/// lane (derive.rs): the lane then builds nothing when the picture folder
/// caches every shot of its picks for the lane's app tree
/// (`capture_query`), and takes the shots from the folder.
const NEEDS_ONLY: &str = "--needs-only";

/// What a lane's process is given first when the run is the person's.
const PERSON: &str = "--person";

/// What a lane's process is given first when the run has `--fresh`: its shots
/// runs take every shot again and replace the pictures in the picture folder.
const FRESH: &str = "--fresh";

/// What a lane's process is given when the caller chose the host the run's
/// steps run on, with the host's name after it.
const HOST: &str = "--host";

/// The id that keys <lane>'s shots in the picture folder at <commit> of the
/// repo at <source>, whose `.app-build` there is <config>, when they are drawn
/// in <environment>: the lane's app source tree combined with the environment
/// (app_tree.rs `in_environment`).
fn picture_tree(
    source: &Path,
    commit: &str,
    config: &Config,
    lane: Lane,
    environment: &str,
) -> Result<String> {
    Ok(crate::app_tree::in_environment(
        &crate::app_tree::of(source, commit, config, lane)?,
        environment,
        &crate::shots_program::versions(lane.platform()).capture,
    ))
}

/// The marks a lane needs to run its shots without building the app.
fn capture_query(
    config: &Config,
    lane: Lane,
    prefixes: &[shots::Prefix],
) -> Result<shots_cache::CaptureQuery> {
    let Some(picker) = config.picker(lane, PickKind::Shots) else {
        let first = prefixes
            .first()
            .expect("a lane has shots picks when it asks whether the folder caches them");
        return Err(missing_line(lane, PickKind::Shots, first.as_str()));
    };
    let windows = picker.command.iter().any(|word| word == "--windows");
    Ok(shots_cache::CaptureQuery {
        prefixes: prefixes.to_vec(),
        windows,
    })
}

/// What a shots run of a prefix compares with.
#[derive(Debug, PartialEq, Eq)]
enum Compared {
    /// The findings.json of the run of the merge base.
    With(std::path::PathBuf),
    /// Nothing: the merge base (this commit) has no scene under the prefix,
    /// so every scene the run selects is new (`builds shots run
    /// --empty-before`).
    Nothing(String),
}

/// The arguments of `builds shots run` that name what a run compares with:
/// the run of each prefix that has one (`--before`, read from the copies at
/// <placed> when the run is on a host, in order, and else from where
/// builds keeps them), else the empty run of the merge base when no prefix of
/// the run has one.
fn before_arguments(befores: &[&Compared], placed: &[String]) -> Vec<String> {
    let mut files = placed.iter().cloned();
    let mut arguments = Vec::new();
    for before in befores {
        if let Compared::With(file) = before {
            let at = files.next().unwrap_or_else(|| file.display().to_string());
            arguments.extend(["--before".to_string(), at]);
        }
    }
    if arguments.is_empty()
        && let Some(Compared::Nothing(base)) = befores.first()
    {
        arguments.extend(["--empty-before".to_string(), base.clone()]);
    }
    arguments
}

/// Where a lane's run caches its `--shots` runs (shots_cache.rs), and the cached
/// runs they compare with.
struct ShotsCache {
    places: Places,
    repo: String,
    lane: Lane,
    /// The versions of the shots checker the store keys the runs on: the ones
    /// this builds is built with.
    versions: crate::shots_program::Versions,
    /// What each shots prefix of the lane compares with, by its prefix.
    befores: Vec<(String, Compared)>,
    /// The host software that draws the lane's shots (app_platform.rs),
    /// which keys the runs this store caches and compares with.
    environment: String,
    /// The id that keys the shots the app takes in the picture folder: the
    /// lane's app source tree at the commit (app_tree.rs) combined with the
    /// environment (`app_tree::in_environment`).
    app_tree: String,
    /// The lane built no app, so a shots run fails instead of capturing
    /// (`builds shots run --no-capture`).
    no_capture: bool,
    /// The run has `--fresh`: its shots runs take every selected shot again
    /// and replace the folder's pictures (`builds shots run --retake`).
    retake: bool,
    /// Set when the lane runs the merge base of a build to make the run that
    /// build compares with, whose shots runs pass `--base`: what cached runs
    /// already hold of its prefixes.
    base: Option<BaseHeld>,
    /// Whether the run each shots prefix compares with was saved, built in
    /// this build's turn, or not needed.
    bases: Vec<(String, BaseRun)>,
    /// The runs of a merge base that did not build, which the befores name,
    /// kept until the store drops.
    _unbuilt: Option<crate::shots_unbuilt_base::UnbuiltRuns>,
    /// For a probe (`Phase::Probe`), where its shots check leaves the scenes
    /// with findings that it listed, once it ran, or why it could not read
    /// them: the check caches nothing, and the build reads them from here.
    probe: Option<std::sync::Mutex<Option<Probed>>>,
}

/// Which commit a lane runs, with what only that run has.
enum Building<'a> {
    /// The commit the build was asked for. `made` holds what this build did
    /// in its own turn to make the merge base's runs (`ensure_base`).
    Commit { made: &'a BaseMade },
    /// The commit's merge base, whose runs it compares with: `held` is what
    /// cached runs already hold of its prefixes.
    Base { held: BaseHeld },
}

/// What a build did in its own turn to make the runs of the merge base that
/// its shots compare with (`LaneBuild::ensure_base`).
#[derive(Default)]
struct BaseMade {
    /// The prefixes whose run of the merge base was missing when the build
    /// looked, each with what the cache held then.
    built: Vec<(shots::Prefix, MissCause)>,
    /// Set when the merge base failed to build, so that it made none of
    /// those runs.
    unbuilt: Option<Unbuilt>,
}

/// A merge base that failed at a step that builds, in a build's own turn, so
/// it rendered none of the scenes it declares: the branch's runs of the
/// prefixes whose run it was to make compare with a run that lists each
/// declared scene under the prefix as one it could not render
/// (shots_unbuilt_base.rs).
struct Unbuilt {
    commit: String,
    /// The reason each scene gives: the step that failed.
    why: String,
}

/// What cached runs hold of the shots prefixes a run of a merge base takes:
/// the run shoots only what they lack, and builds saves what it finds with
/// what they hold (shots_compose.rs).
struct BaseHeld {
    /// Each prefix that cached runs hold a part of, with that part.
    saved: Vec<(String, Saved)>,
    /// The shots the merge base declares in the lane.
    declared: Vec<String>,
}

impl BaseHeld {
    fn of_prefix(&self, prefix: &str) -> Option<&Saved> {
        self.saved
            .iter()
            .find(|(own, _)| own == prefix)
            .map(|(_, saved)| saved)
    }

    /// The names `--only` gives <step>, a shots run or the lane's capture
    /// step: none when cached runs hold no part of its prefixes, so that it
    /// takes every shot they select. Otherwise they are, of each of its
    /// prefixes, the shots that cached runs lack, or every declared shot of a
    /// prefix they hold no part of.
    fn only(&self, step: &Step) -> Vec<String> {
        let prefixes = shots_prefixes(step);
        if prefixes
            .iter()
            .all(|prefix| self.of_prefix(prefix).is_none())
        {
            return Vec::new();
        }
        let mut only = BTreeSet::new();
        for prefix in prefixes {
            match self.of_prefix(prefix) {
                Some(saved) => only.extend(saved.lacking().iter().cloned()),
                None => only.extend(
                    self.declared
                        .iter()
                        .filter(|name| shots::selects(prefix, name))
                        .cloned(),
                ),
            }
        }
        only.into_iter().collect()
    }
}

/// The names of the shots <lane> declares at <base> in <source>, read once
/// into <cache> and then reused for every prefix of a run.
fn base_declared<'a>(
    cache: &'a mut Option<Vec<String>>,
    source: &Path,
    base: &str,
    lane: Lane,
) -> Result<&'a [String]> {
    let names = match cache.take() {
        Some(names) => names,
        None => crate::shots_declared::declared_names_in_lane(source, base, lane)?,
    };
    Ok(cache.insert(names))
}

impl ShotsCache {
    /// The store for <repo>'s <lane> run of the full commit <commit>, whose
    /// commits <source> holds, with the before run of each shots pick of
    /// <picks> in the lane: the run of <commit>'s merge base with origin/main
    /// made in <environment> (shots_cache.rs). <app_tree> is the picture
    /// folder's id for the lane's shots at <commit> (`picture_tree`). A commit on origin/main is its own merge base and has
    /// none, and neither has a pick that starts no shot declared at the merge
    /// base. Fails when the store holds no before run for another pick,
    /// naming the command that makes one: a lane's build makes the run of
    /// the merge base first (`ensure_base`), so only a lane that runs the
    /// picks against the checkout as it is reaches that. <building> says
    /// which commit the lane runs.
    #[allow(clippy::too_many_arguments)]
    fn of(
        places: &Places,
        source: &Path,
        repo: &str,
        lane: Lane,
        environment: &str,
        commit: &str,
        app_tree: String,
        picks: &[Pick],
        no_capture: bool,
        retake: bool,
        building: Building,
        probe: bool,
        program: &Path,
    ) -> Result<ShotsCache> {
        let versions = crate::shots_program::versions(lane.platform());
        let mut befores = Vec::new();
        let mut bases = Vec::new();
        let mut base_declared_names = None;
        let no_base = BaseMade::default();
        let (made, base_held) = match building {
            Building::Commit { made } => (made, None),
            Building::Base { held } => (&no_base, Some(held)),
        };
        let mut unbuilt_runs = None;
        for selected in Pick::prefixes(picks) {
            let prefix = selected.as_str();
            let base = crate::derive::merge_base(source, commit)?;
            if base == commit {
                bases.push((prefix.to_string(), BaseRun::NotNeeded));
                continue;
            }
            match crate::shots_compare_again::before_run(
                places,
                repo,
                &base,
                lane,
                environment,
                prefix,
                program,
                &mut || {
                    let names = base_declared(&mut base_declared_names, source, &base, lane)?;
                    Ok(names.to_vec())
                },
            )? {
                Some(before) => {
                    let how = match made.built.iter().find(|(prefix, _)| prefix == selected) {
                        Some((_, cause)) => BaseRun::Built(*cause),
                        None => BaseRun::Saved,
                    };
                    bases.push((prefix.to_string(), how));
                    befores.push((prefix.to_string(), Compared::With(before.findings_json())))
                }
                // The merge base failed to build in this build's turn, so it
                // rendered none of the scenes it declares under the prefix.
                None if let Some(unbuilt) = made
                    .unbuilt
                    .as_ref()
                    .filter(|unbuilt| unbuilt.commit == base)
                    && let Some((_, cause)) =
                        made.built.iter().find(|(prefix, _)| prefix == selected) =>
                {
                    let scenes: Vec<String> =
                        base_declared(&mut base_declared_names, source, &base, lane)?
                            .iter()
                            .filter(|name| shots::selects(prefix, name))
                            .cloned()
                            .collect();
                    let runs = match &mut unbuilt_runs {
                        Some(runs) => runs,
                        None => unbuilt_runs
                            .insert(crate::shots_unbuilt_base::UnbuiltRuns::new(places)?),
                    };
                    let file = runs.write(
                        prefix,
                        versions,
                        &base,
                        lane.platform(),
                        &scenes,
                        &unbuilt.why,
                    )?;
                    bases.push((prefix.to_string(), BaseRun::Built(*cause)));
                    befores.push((prefix.to_string(), Compared::With(file)));
                    note(format!(
                        "the merge base {} did not build in {}, so the run of {prefix} counts each of its {} as one the base never rendered: their findings fail nothing",
                        short(&base),
                        lane.word(),
                        crate::text::counted(scenes.len(), "scene", "scenes")
                    ));
                }
                // A prefix that starts no shot declared at the merge base has
                // nothing to compare with: its scenes are all new.
                None if !crate::shots_declared::starts_a_shot(
                    base_declared(&mut base_declared_names, source, &base, lane)?,
                    prefix,
                ) =>
                {
                    bases.push((prefix.to_string(), BaseRun::NotNeeded));
                    befores.push((prefix.to_string(), Compared::Nothing(base.clone())));
                    note(format!(
                        "{prefix} starts no shot declared at the merge base {}, so its run compares with an empty run and every scene it selects is new",
                        short(&base)
                    ))
                }
                None => fail!(
                    "builds holds no run of {prefix} on {} for {}, the merge base of {} with origin/main, made in environment {environment} by shots checker {} (comparison) over {} (capture), so the run has nothing to compare with; `{}` makes one",
                    lane.word(),
                    short(&base),
                    short(commit),
                    versions.comparison,
                    versions.capture,
                    shot_findings::how_to_make(repo, &base, lane, prefix)
                ),
            }
        }
        Ok(ShotsCache {
            places: places.clone(),
            repo: repo.to_string(),
            lane,
            versions: versions.clone(),
            befores,
            environment: environment.to_string(),
            app_tree,
            no_capture,
            retake,
            base: base_held,
            bases,
            _unbuilt: unbuilt_runs,
            probe: probe.then(|| std::sync::Mutex::new(None)),
        })
    }

    /// What the shots run or capture step <step> used: the environment it ran in, whether the
    /// run it compares with was saved, and the screenshots it took
    /// (<pictures>).
    fn use_of(&self, step: &Step, pictures: Option<Pictures>) -> ShotsUse {
        // The capture step compares with nothing.
        let base_run = if is_capture(&step.name) {
            BaseRun::NotNeeded
        } else {
            // A step of several prefixes records the base run that cost the
            // build most: one it built, else one it found saved. A prefix
            // whose scenes had no findings compared with no run.
            let hows: Vec<BaseRun> = shots_prefixes(step)
                .into_iter()
                .flat_map(|prefix| {
                    self.bases
                        .iter()
                        .filter(move |(own, _)| shots::selects(prefix, own))
                        .map(|(_, how)| *how)
                })
                .collect();
            hows.iter()
                .find(|how| matches!(how, BaseRun::Built(_)))
                .or_else(|| hows.iter().find(|how| matches!(how, BaseRun::Saved)))
                .copied()
                .unwrap_or(BaseRun::NotNeeded)
        };
        ShotsUse {
            environment: self.environment.clone(),
            base_run,
            pictures,
        }
    }

    /// The shared lock a shots step holds while it reads a before run or the
    /// picture folder, or writes to the folder (shots_cache.rs `writing`).
    fn writing(&self) -> Result<std::fs::File> {
        shots_cache::writing(&self.places)
    }

    /// The command of the shots run <step> in a checkout on this Mac: its
    /// line, comparing with its before run when its prefix has one, and
    /// taking the board pictures earlier runs drew and the shots earlier
    /// runs of the lane's app tree took from the picture folder
    /// (`builds shots run --pictures --app-tree`).
    fn local_command(&self, step: &Step) -> Vec<String> {
        let befores = self.befores_of(step);
        let pictures = self.pictures().display().to_string();
        self.command(step, before_arguments(&befores, &[]), &pictures)
    }

    /// The command of the shots run <step>: its line, comparing with what
    /// <before> names when there is one, with the picture folder at
    /// <pictures> and the lane's app tree.
    fn command(&self, step: &Step, before: Vec<String>, pictures: &str) -> Vec<String> {
        let mut command = step.command.clone();
        command.extend(before);
        command.extend([
            "--pictures".to_string(),
            pictures.to_string(),
            "--app-tree".to_string(),
            self.app_tree.clone(),
        ]);
        // A run that follows the lane's capture step already carries
        // `--no-capture` and takes nothing again; the capture step takes the
        // shots of the merge base without `--base`, which its prefixes pass.
        let after_capture = step.command.iter().any(|word| word == NO_CAPTURE);
        if self.no_capture && !after_capture {
            command.push(NO_CAPTURE.to_string());
        }
        if self.retake && !after_capture {
            command.push("--retake".to_string());
        }
        if let Some(held) = &self.base {
            for name in held.only(step) {
                command.extend(["--only".to_string(), name]);
            }
            if !is_capture(&step.name) {
                command.push("--base".to_string());
            }
        }
        command
    }

    /// The repo's picture folder on this Mac.
    fn pictures(&self) -> std::path::PathBuf {
        shots_cache::pictures(&self.places, &self.repo)
    }

    /// The part of the picture folder besides the board pictures that a run
    /// on a host reads: the shots cached for the lane's app tree.
    fn tree_part(&self) -> String {
        format!("{}/{}", self.lane.word(), self.app_tree)
    }

    /// What the shots run <step> compares with, when its prefixes have
    /// something.
    fn befores_of(&self, step: &Step) -> Vec<&Compared> {
        // The capture step compares with nothing.
        if is_capture(&step.name) {
            return Vec::new();
        }
        shots_prefixes(step)
            .into_iter()
            .flat_map(|prefix| {
                self.befores
                    .iter()
                    .filter(move |(own, _)| shots::selects(prefix, own))
                    .map(|(_, compared)| compared)
            })
            .collect()
    }

    /// Caches what the shots run <step> printed (<cached>), when it ended
    /// (<outcome>) with an exit status, as the run of the commit the site is
    /// on.
    fn cache_of(
        &self,
        outcome: &Result<Within>,
        kept: &group_run::Captured,
        step: &Step,
        site: &mut dyn RunSite,
    ) {
        let exit = match outcome {
            Ok(Within::Finished) => 0,
            Err(Fail::Exit(code)) => i64::from(*code),
            _ => return,
        };
        let text = String::from_utf8_lossy(&kept.lock().expect("no panic holding it")).into_owned();
        if let Some(slot) = &self.probe {
            let read = self.read_probe(site, &shots_prefixes(step), &text);
            *slot.lock().expect("no panic holding it") = Some(read);
            return;
        }
        self.cache(site, &shots_prefixes(step), exit, &text);
    }

    /// The scenes with findings that a probe's check (`Phase::Probe`) listed
    /// in the report its output <output> names, which it copies from <site>.
    /// The probe caches nothing: it compares with no run, so its verdict is
    /// no run's.
    fn read_probe(
        &self,
        site: &mut dyn RunSite,
        prefixes: &[&str],
        output: &str,
    ) -> std::result::Result<BTreeSet<String>, String> {
        let Some(dir) = shot_findings::report_dir_in(output) else {
            return Err(format!(
                "the probe of {} printed no report path",
                prefixes.join(" ")
            ));
        };
        let commit = site.commit().map_err(|error| error.text())?;
        let key = shots_cache::Key::new(
            &self.repo,
            &commit,
            self.lane,
            &self.environment,
            prefixes[0],
            &self.versions,
        );
        let staging = shots_cache::stage(&self.places, &key).map_err(|error| error.text())?;
        let read = site
            .fetch_report(&dir, &staging.report())
            .and_then(|()| {
                let file = staging.report().join(crate::shot_causes::FILE);
                std::fs::read_to_string(&file).context(|| format!("reading {}", file.display()))
            })
            .and_then(|text| crate::shot_causes::parse(&text))
            .map(|run| {
                run.findings
                    .into_iter()
                    .filter(|record| record.level == crate::shot_causes::Level::Finding)
                    .map(|record| record.scene)
                    .collect::<BTreeSet<String>>()
            })
            .map_err(|error| error.text());
        crate::fail::with_cleanup(Ok(()), staging.discard()).map_err(|error| error.text())?;
        read
    }

    /// The scenes with findings that the probe listed: None before it ran.
    fn probed(&self) -> Option<Probed> {
        self.probe
            .as_ref()
            .and_then(|slot| slot.lock().expect("no panic holding it").clone())
    }

    /// Caches a run of <prefixes> that exited <exit> and printed <output> as
    /// the run of each prefix, for the commit the site is on: what the shots
    /// program printed and the report it names, copied from the site
    /// (shot_findings.rs). A run of several prefixes is cached once for each,
    /// holding the scenes under it and its own verdict, and linking the run's
    /// one report (shots_compose.rs `Whole`). A run whose report's
    /// findings.json names another version of the shots checker than the
    /// cache's is not cached, since no lookup of this builds would find it
    /// under its own version. A run that printed no findings, or a write or
    /// copy that fails, is said and changes nothing about the build's result;
    /// a report that fails to copy leaves a run of one prefix cached without
    /// one, and a run of several uncached.
    fn cache(&self, site: &mut dyn RunSite, prefixes: &[&str], exit: i64, output: &str) {
        let label = prefixes.join(" ");
        let findings = shot_findings::findings_of(output);
        if exit != 0
            && let Some(said) = findings
                .lines()
                .find(|line| shot_findings::is_host_failure(line))
        {
            note(format!(
                "the shots run of {label} exited {exit} because the host kept it from taking a shot, so none of its findings were cached: {}",
                said.trim()
            ));
            return;
        }
        if !shot_findings::has_findings(exit, findings) {
            note(format!(
                "the shots run of {label} exited {exit} without findings, so none were cached"
            ));
            return;
        }
        let key_of = |commit: &str, prefix: &str| {
            shots_cache::Key::new(
                &self.repo,
                commit,
                self.lane,
                &self.environment,
                prefix,
                &self.versions,
            )
        };
        let staged = site.commit().and_then(|commit| {
            let key = key_of(&commit, prefixes[0]);
            Ok((shots_cache::stage(&self.places, &key)?, commit))
        });
        let (staging, commit) = match staged {
            Ok(staging) => staging,
            Err(error) => {
                note(format!("the shots run was not cached: {}", error.text()));
                return;
            }
        };
        let report = staging.report();
        match shot_findings::report_dir_in(output) {
            Some(dir) => {
                if let Err(error) = site.fetch_report(&dir, &report) {
                    note(format!("the shots report was not cached: {}", error.text()));
                    if let Err(error) = staging.discard_report() {
                        note(error.text());
                        return;
                    }
                } else if let Err(why) = self.same_versions(&report) {
                    note(format!("the shots run was not cached: {why}"));
                    if let Err(error) = staging.discard() {
                        note(error.text());
                    }
                    return;
                }
            }
            None => note(format!(
                "the shots run of {label} printed no report path, so no report was cached"
            )),
        }
        if let [prefix] = prefixes {
            let key = key_of(&commit, prefix);
            let saved = self.base.as_ref().and_then(|held| held.of_prefix(prefix));
            let finished = match saved {
                // The run took only the shots that cached runs lack, so it is
                // no run of the prefix without them.
                Some(saved) => {
                    let made = staging
                        .unplaced(exit, findings)
                        .and_then(|fresh| saved.save_with(&self.places, &key, fresh));
                    crate::fail::with_cleanup(made, staging.discard())
                }
                None => staging.finish(exit, findings),
            };
            match finished {
                Ok(cached) => shot_findings::note_report(&cached),
                Err(error) => note(format!("the shots run was not cached: {}", error.text())),
            }
            return;
        }
        let made = staging.unplaced(exit, findings).and_then(|whole| {
            if !whole.findings_json().is_file() {
                fail!("the run's report holds no findings.json to split by prefix");
            }
            let split = shots_compose::Whole::read(whole.clone())?;
            let mut cached = Vec::new();
            for prefix in prefixes {
                let key = key_of(&commit, prefix);
                let run = match self.base.as_ref().and_then(|held| held.of_prefix(prefix)) {
                    Some(saved) => Some(saved.save_with(&self.places, &key, whole.clone())?),
                    None => Some(split.split(&self.places, &key)?),
                };
                cached.extend(run);
            }
            Ok(cached)
        });
        match crate::fail::with_cleanup(made, staging.discard()) {
            Ok(cached) => {
                if let Some(first) = cached.first() {
                    let tried: Vec<&str> =
                        cached.iter().map(|run| run.key.prefix.as_str()).collect();
                    shot_findings::note_report_of(first, &tried.join(" "));
                }
            }
            Err(error) => note(format!("the shots run was not cached: {}", error.text())),
        }
    }

    /// Copies the pictures a run on the host drew or took into the picture
    /// folder <there> on the host into the repo's picture folder here, and
    /// deletes <there>. Says what fails and returns it: the caller decides
    /// whether the copy is the step's result.
    fn bring_back_pictures(&self, remote: &mut RemoteApp, there: &str) -> Result<()> {
        let pictures = self.pictures();
        let incoming = shots_cache::incoming(&pictures);
        // The lock keeps the prune from deleting the incoming folder while
        // the copy fills it.
        let brought = self.writing().and_then(|_writing| {
            remote.fetch_pictures(there, &incoming)?;
            shots_cache::merge_pictures(&incoming, &pictures)
        });
        let brought = brought.map_err(|error| {
            let said = format!(
                "the pictures of the run on host {} were not cached: {}",
                remote.host.name,
                error.text()
            );
            note(&said);
            Fail::Message(said)
        });
        if let Err(error) = remote.remove_temporary(there) {
            note(error.text());
        }
        brought
    }

    /// Whether the findings.json in the report folder <folder> names the
    /// store's versions of the shots checker; why not, when it names others.
    fn same_versions(&self, folder: &Path) -> std::result::Result<(), String> {
        let named = shot_findings::versions_in(folder).map_err(|error| error.text())?;
        if named == self.versions {
            return Ok(());
        }
        Err(format!(
            "the run's findings.json names shots checker {} over {}, and this builds caches the runs of shots checker {} over {}: the run's `builds shots` was another builds than this one",
            named.comparison, named.capture, self.versions.comparison, self.versions.capture
        ))
    }
}

/// Where a shots run ran: what `ShotsCache::cache` asks of it.
trait RunSite {
    /// The commit the checkout is on.
    fn commit(&mut self) -> Result<String>;
    /// Copies the report in the checkout's folder <dir> to <into>.
    fn fetch_report(&mut self, dir: &str, into: &Path) -> Result<()>;
}

/// A tree on this Mac.
struct LocalRun<'a>(&'a Path);

impl RunSite for LocalRun<'_> {
    fn commit(&mut self) -> Result<String> {
        resolve(self.0, "HEAD")
    }
    fn fetch_report(&mut self, dir: &str, into: &Path) -> Result<()> {
        shot_findings::copy_report(Path::new(dir), into)
    }
}

impl RunSite for RemoteApp {
    fn commit(&mut self) -> Result<String> {
        self.head()
    }
    fn fetch_report(&mut self, dir: &str, into: &Path) -> Result<()> {
        RemoteApp::fetch_report(self, dir, into)
    }
}

/// What a lane's run has timed so far, for `record` to write when it ends.
struct Timing {
    /// The lane's lock as the run last held it; None until the run takes
    /// one.
    held: Option<HeldTimes>,
    steps: Vec<StepRecord>,
    /// The commit the run checked out to build; None until it checks one out.
    commit: Option<String>,
}

/// The queue wait and checkout `AppJob` records, with the checkout
/// host's load when the run took it and the run's resolved target commit.
struct HeldTimes {
    joined_at: i64,
    wait: Duration,
    checkout: String,
    load: Option<crate::host::Load>,
    requested_commit: String,
}

impl HeldTimes {
    /// The times of <job>, whose tree is ready now to build <commit>, with
    /// its host's <load>.
    fn of(job: &AppJob, commit: &str, load: Option<crate::host::Load>) -> HeldTimes {
        let waited = crate::app_timing::now().saturating_sub(job.joined_at);
        HeldTimes {
            joined_at: job.joined_at,
            wait: Duration::from_secs(u64::try_from(waited).unwrap_or(0)),
            checkout: job.tree.clone(),
            load,
            requested_commit: commit.to_string(),
        }
    }
}

impl Timing {
    fn start() -> Timing {
        Timing {
            held: None,
            steps: Vec::new(),
            commit: None,
        }
    }

    /// Writes the run of <request>, which ended with <outcome>, to the store
    /// of the request's project when it took a checkout. A repo in no project
    /// has no store to write to.
    fn record(
        self,
        places: &Places,
        repo: &str,
        lane: Lane,
        request: LaneRequest,
        outcome: RunEnd,
    ) -> Result<()> {
        let LaneRequest {
            of, reused_shots, ..
        } = request;
        let BuildOf {
            named: built_ref,
            project,
            purpose,
            ..
        } = of;
        let Some(held) = self.held else {
            return Ok(());
        };
        let run = RunRecord {
            purpose,
            started_at: held.joined_at,
            repo: repo.to_string(),
            lane,
            checkout: held.checkout,
            built_ref: built_ref.to_string(),
            requested_commit: Some(held.requested_commit),
            built_commit: self.commit.map(|sha| BuiltCommit {
                reused_shots: reused_shots.to_vec(),
                ..sha.into()
            }),
            who: who_asked(),
            wait_ms: held.wait.as_millis() as u64,
            outcome,
            load: held.load,
            steps: self.steps,
        };
        let recorded = (|| -> Result<()> {
            if let Some(project) = crate::lists::store::project_named(places, repo, project)? {
                let store = crate::lists::store::Store::named(places, &project)?;
                crate::app_timing::record(&store.database(), &run)?;
            }
            Ok(())
        })();
        recorded.context(|| {
            format!(
                "recording the {} app build of {repo} {built_ref}",
                lane.word()
            )
        })
    }
}

/// The claim of the worktree this process runs in: who asked for the build.
fn who_asked() -> Option<String> {
    let checkout = Checkout::at(Path::new(".")).ok()??;
    let claim = Claim::read(&checkout.claim_file()).ok()??;
    Some(claim.who).filter(|who| !who.is_empty())
}

#[derive(Debug)]
enum LaneError {
    Build(Fail),
    Pictures(shots_cache::PictureLeaseError),
}

type LaneResult<T> = std::result::Result<T, LaneError>;

impl From<Fail> for LaneError {
    fn from(error: Fail) -> Self {
        Self::Build(error)
    }
}

impl From<shots_cache::PictureLeaseError> for LaneError {
    fn from(error: shots_cache::PictureLeaseError) -> Self {
        Self::Pictures(error)
    }
}

impl From<LaneError> for Fail {
    fn from(error: LaneError) -> Self {
        match error {
            LaneError::Build(error) => error,
            LaneError::Pictures(error) => error.into(),
        }
    }
}

/// Builds what <request> asks for in <lane>'s tree (`build_lane`), and times
/// the run and its steps and records them (app_timing.rs). A stop signal ends the lane from the moment
/// it starts, and a run that one reached before it passed is recorded as
/// stopped. <programs> are the build's programs, which the lane copies to
/// each host it runs a step on.
fn run_lane(
    tool: &Tool,
    repo: &str,
    lane: Lane,
    request: LaneRequest,
    programs: &Pinned,
) -> Result<()> {
    group_run::end_on_stop_signals();
    group_run::wake_on_install()?;
    let mut timing = Timing::start();
    let result = build_lane(tool, repo, lane, request, programs, &mut timing);
    let outcome = match &result {
        Ok(()) => RunEnd::Passed,
        Err(_) if group_run::stop_signal().is_some() => RunEnd::Stopped,
        Err(_) => RunEnd::Failed,
    };
    let recorded = timing.record(&tool.places, repo, lane, request, outcome);
    crate::fail::with_cleanup(result.map_err(Fail::from), recorded)
}

/// What a caller asked one lane to build: <of>, with the lane's steps
/// <names> (all of them when none and no <picks>), then the test classes and
/// shots of <picks>.
#[derive(Clone, Copy)]
struct LaneRequest<'a> {
    of: BuildOf<'a>,
    names: &'a [String],
    picks: &'a [Pick],
    reused_shots: &'a [shots::Prefix],
    /// The steps <names> are only what the shots picks need (`NEEDS_ONLY`).
    needs_only: bool,
    /// The run has `--fresh` (`FRESH`).
    fresh: bool,
}

/// The merge base of a lane's commit with origin/main, where the lane makes
/// the runs that the shots of the commit compare with, read from git alone,
/// before the lane takes a checkout.
struct MergeBase {
    commit: String,
    /// The repo's `.app-build` at the merge base.
    config: Config,
    /// The steps of the lane that a run of its picks at the merge base needs:
    /// the lane's `needs` steps.
    names: Vec<String>,
    /// The lane's shots picks that start a shot declared at the merge base.
    prefixes: Vec<shots::Prefix>,
    /// The prefixes of the picks that select a scene shown in its window at
    /// the merge base.
    windowed: Vec<(String, Access)>,
}

impl MergeBase {
    /// The merge base of <commit> when it is not <commit> itself and one of
    /// the lane's shots picks among <picks> starts a shot the lane declares
    /// there; None otherwise, since the merge base then has no run to make.
    fn of(lane: Lane, source: &Path, commit: &str, picks: &[Pick]) -> Result<Option<Self>> {
        let mut prefixes: Vec<_> = Pick::prefixes(picks).cloned().collect();
        if prefixes.is_empty() {
            return Ok(None);
        }
        let base = crate::derive::merge_base(source, commit)?;
        if base == commit {
            return Ok(None);
        }
        let declared = crate::shots_declared::declared_names_in_lane(source, &base, lane)?;
        prefixes.retain(|prefix| crate::shots_declared::starts_a_shot(&declared, prefix.as_str()));
        if prefixes.is_empty() {
            return Ok(None);
        }
        let config = config_in(source, &base)?;
        let commands = Self::commands(lane, &prefixes);
        // Only shots picks, so no class whose program to find.
        let names = crate::derive::plan(&config, &[], &commands, &|_, _| Ok(None))?
            .into_iter()
            .find(|(own_lane, _)| *own_lane == lane)
            .map(|(_, names)| names)
            .expect("derive::plan lists each lane that has picks");
        let windowed = crate::shots_declared::windowed_prefixes(source, &base, &config, &commands)?;
        Ok(Some(MergeBase {
            commit: base,
            config,
            names,
            prefixes,
            windowed,
        }))
    }

    fn commands(lane: Lane, prefixes: &[shots::Prefix]) -> Vec<Pick> {
        prefixes
            .iter()
            .map(|prefix| Pick::Shots(lane, prefix.clone()))
            .collect()
    }

    /// The steps that a run of the picks at the merge base takes.
    fn steps(&self, lane: Lane) -> Result<Vec<Step>> {
        lane_steps(
            &self.config,
            lane,
            &self.names,
            &Self::commands(lane, &self.prefixes),
            &self.windowed,
            &|_| Ok(None),
        )
    }
}

/// Takes the exclusive lock on the run of <lane>'s shots at the merge base
/// <base> of <repo> in <environment> (a file in the repo's folder on the
/// volume), so that one lane's process at a time runs a base commit's shots in
/// an environment while the others wait for it and then find the runs cached.
/// A wait says so, and ends when the lock frees, or at once when a stop
/// signal reaches it (an error), as every wait for a lock does (lock_wake.rs
/// `wait_for_lock`). The lock lasts as long as the file returned.
fn lock_base_run(
    places: &Places,
    repo: &str,
    lane: Lane,
    base: &str,
    environment: &str,
) -> Result<std::fs::File> {
    let folder = places.root.join(repo);
    std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
    let path = folder.join(format!(
        "base-run-{}-{base}-{environment}.lock",
        lane.word()
    ));
    if let Some(file) = crate::flock::try_lock_creating(&path, libc::LOCK_EX)? {
        return Ok(file);
    }
    note(format!(
        "the run of the shots at the merge base {} is being made by another build: waiting for it",
        short(base)
    ));
    let waiting_for = format!("another build's run of the merge base {}", short(base));
    crate::lock_wake::wait_for_lock(&path, &waiting_for)
}

/// What a lane's build holds while it works: the request, the repo's commits
/// and the programs the build runs under.
struct LaneBuild<'a> {
    places: &'a Places,
    ssh: &'a Ssh,
    /// The build roots the build changes, which the command's end measures.
    changed: &'a crate::roots::Changed,
    repo: &'a str,
    lane: Lane,
    request: LaneRequest<'a>,
    programs: &'a Pinned,
    /// The folder on this Mac that holds the repo's commits.
    source: std::path::PathBuf,
    /// The repo's `.app-build` at the commit.
    config: Config,
    /// The prefixes of the lane's shots picks that select a scene shown in
    /// its window at the commit.
    windowed: Vec<(String, Access)>,
    /// The merge base, when the commit has one and the lane has shots picks
    /// that compare with a run of it (`MergeBase::of`). None also for a lane
    /// that runs its picks against the checkout as it is (no step named): it
    /// cannot switch the checkout to the merge base.
    base: Option<MergeBase>,
}

fn no_lane_steps(lane: Lane) -> Fail {
    Fail::Message(format!(
        "{CONFIG} names no step in the {} lane",
        lane.word()
    ))
}

fn build_lane(
    tool: &Tool,
    repo: &str,
    lane: Lane,
    request: LaneRequest,
    programs: &Pinned,
    timing: &mut Timing,
) -> LaneResult<()> {
    let places = &tool.places;
    let (source, target, config) = commit_and_config(places, repo, request.of.commit)?;
    let commit = target.as_str();
    let request = LaneRequest {
        of: BuildOf {
            commit,
            ..request.of
        },
        ..request
    };
    let LaneRequest { picks, .. } = request;
    let ssh = tool.ssh();
    // Only a shots prefix that selects a scene shown in its window draws one.
    let windowed = crate::shots_declared::windowed_prefixes(&source, commit, &config, picks)?;
    let runs_checkout_as_it_is =
        request.names.is_empty() && !picks.is_empty() && !request.needs_only;
    let base = if runs_checkout_as_it_is {
        None
    } else {
        MergeBase::of(lane, &source, commit, picks)?
    };
    let build = LaneBuild {
        places,
        ssh: &ssh,
        changed: &tool.changed,
        repo,
        lane,
        request,
        programs,
        source,
        config,
        windowed,
        base,
    };
    let mut steps = build.steps()?;
    if let Some(base) = &build.base {
        steps.extend(base.steps(lane)?);
    }
    // A step the repo keeps on this Mac (`here` lines) keeps the build on
    // this Mac.
    let allowed = place_for(&steps, request.of.host)?;
    // One build of a branch, and one of a commit, at a time in a lane: a
    // second build waits here, before it takes a tree (commit_gate.rs). The
    // branch's gate comes first, so no build holds a commit's gate while it
    // waits for a branch's.
    let asked = who_asked().map_or_else(
        || "another build".to_string(),
        |who| format!("{who}'s app build"),
    );
    let what = format!(
        "{asked} (process {}) of {repo}, which runs {}",
        std::process::id(),
        crate::text::and_list(
            &steps
                .iter()
                .map(|step| step.name.clone())
                .collect::<Vec<_>>()
        )
    );
    let _branch_gate = crate::commit_gate::take(
        places,
        repo,
        lane,
        crate::commit_gate::Of::Branch(request.of.named),
        &what,
        &|words| note(words),
    )?;
    let _commit_gate = crate::commit_gate::take(
        places,
        repo,
        lane,
        crate::commit_gate::Of::Commit(commit),
        &what,
        &|words| note(words),
    )?;
    // A shots run that selects a scene shown in its window draws it on a
    // display of the host's.
    let windows = crate::host_display::Windows {
        draws: steps
            .iter()
            .any(|step| step.window.is_some() && takes_pictures(step)),
        // Only a mac step holds for a host's display (`AppJob::hold_display`).
        drives_ui: crate::app_platform::of(lane).opens_windows()
            && steps.iter().any(|step| step.window.is_some()),
    };
    // The build goes to a Mac where the first of its steps that run in its
    // tree starts: its stored steps place themselves (`movable`).
    let Some(first) = steps
        .iter()
        .find(|step| movable(step).is_none())
        .or(steps.first())
    else {
        return Err(no_lane_steps(lane).into());
    };
    let takes = app_place::Takes {
        allowed,
        rule: crate::reservations::Rule::live(places)?,
        windows,
        need: ask_of(first).things,
        floor_kib: tool.rules.floor_target_kib(),
    };
    let dir = std::env::current_dir().context(|| "reading the working directory".to_string())?;
    let caller = Checkout::at(&dir)?;
    let worktree = caller
        .as_ref()
        .map(|checkout| checkout.top.display().to_string());
    let joined_at = crate::app_timing::now();
    let mut hosts = app_place::Hosts::new(places, &ssh, lane, &takes);
    // The Macs the build left: those that failed it and those it left for
    // another while one held a window step.
    let mut left: Vec<String> = Vec::new();
    // The build waits for a core on each Mac it may run on as its first
    // step, standing in each pool's line where its steps stand.
    let placing = format!("{repo}'s {} build, step {}", lane.word(), first.name);
    loop {
        let placement = crate::token_place::new_name();
        let (name, passed_over) = hosts.pick(
            &left,
            ((&placement, joined_at * 1000, &placing), request.of.person),
            &|_| Ok(crate::token_place::Extra::default()),
            &|words| note(words),
        )?;
        for line in passed_over {
            note(format!("passed over {line}"));
        }
        let host = crate::host::named(places, &name)?;
        let site = match &host.target {
            None => build.tree_here(caller.as_ref())?,
            Some(_) => {
                match RemoteApp::claim(places, &ssh, (repo, lane), &host, (&build.source, commit))?
                {
                    Ok(remote) => Site::Remote(remote),
                    Err(said) => {
                        note(format!(
                            "host {name} took no job worktree for the build: {said}"
                        ));
                        left.push(name);
                        continue;
                    }
                }
            }
        };
        let mut site = site;
        let job = AppJob::new(
            places,
            &ssh,
            crate::app_job::For {
                repo,
                lane,
                host: host.clone(),
                name: &site.name(),
                joined_at,
                worktree: worktree.clone(),
                person: request.of.person,
                gradle: steps.iter().any(uses_gradle),
            },
            takes.clone(),
        )?;
        timing.held = Some(HeldTimes::of(&job, commit, site.load(places, &ssh)));
        note(format!("building {commit} in {}", site.shown()));
        if std::env::var_os(PREFIXED).is_some() {
            // On both streams: each is read by a thread of its own, and a line
            // after the marker in a stream must find the new prefix.
            crate::output::answer_line(format!("{TREE_MARKER}{}", job.tree));
            crate::output::answer_line_on_stderr(format!("{TREE_MARKER}{}", job.tree));
        }
        if let Site::Remote(remote) = &site {
            let folder = remote.local_folder();
            std::fs::create_dir_all(&folder)
                .context(|| format!("creating {}", folder.display()))?;
        }
        // Two apps whose builds write one folder take turns in a tree that
        // builds never switches (`Turns`).
        let _turns = match &site {
            Site::Local(tree) if !site.switches() => {
                Turns::take(places, repo, lane, (&site.name(), &tree.top))?
            }
            _ => Turns::default(),
        };
        let built_file = places.app_built_file(repo, &job.tree, lane);
        match build.attempt(&mut site, &job, &built_file, timing)? {
            Ended::Finished => return Ok(()),
            Ended::Left => left.push(name),
            Ended::HostFault(fault, said) => {
                crate::host::record_refusal(places, Refused::AppBuilds(fault), &name, &said)?;
                let words = fault.words(&said);
                note(format!(
                    "on host {name}, {words}, so the build failed there and the code did not cause it. {} app builds pass over the host, and {commit} builds again on another",
                    lane.word()
                ));
                if said != words {
                    note(format!("{name} said: {said}"));
                }
                left.push(name);
            }
        }
    }
}

/// The locks by which the builds of two apps take turns in one tree that
/// builds never switches: a build of an app holds its own app's lock and
/// the lock of each app that a folder of the tree's `.build-dirs` names
/// with it (a `lane` field such as `lane mac,ios`), since both apps' builds
/// write that folder. The locks are files in the tree's build root, taken in
/// the order of their names, so no two builds wait for each other. Builds
/// that share only a folder that names no app (host `target`) take no turns:
/// cargo's own lock orders them.
#[derive(Default)]
struct Turns {
    _held: Vec<std::fs::File>,
}

impl Turns {
    fn take(places: &Places, repo: &str, lane: Lane, (name, top): (&str, &Path)) -> Result<Turns> {
        let mut apps = vec![lane];
        for dir in crate::manifest::build_dirs(top)? {
            if let Some(lanes) = dir.lanes.as_ref().filter(|lanes| lanes.contains(lane)) {
                for other in lanes.all() {
                    if !apps.contains(other) {
                        apps.push(*other);
                    }
                }
            }
        }
        apps.sort_by(|a, b| a.word().cmp(b.word()));
        let root = places.checkout_root(repo, name);
        std::fs::create_dir_all(&root).context(|| format!("creating {}", root.display()))?;
        let mut held = Vec::new();
        for app in apps {
            let path = root.join(format!(".app-build-{}.lock", app.word()));
            if let Some(file) = crate::flock::try_lock_creating(&path, libc::LOCK_EX)? {
                held.push(file);
                continue;
            }
            let waiting_for = format!(
                "the {} build that runs in {} now, which writes build folders this build writes",
                app.word(),
                top.display()
            );
            note(format!("waiting for {waiting_for}"));
            held.push(crate::lock_wake::wait_for_lock(&path, &waiting_for)?);
        }
        Ok(Turns { _held: held })
    }
}

/// What the lane runs at one commit it has checked out: a branch's commit, or
/// the merge base whose runs the branch's shots compare with.
struct CommitRun<'a> {
    /// The commit (full id) and its `.app-build`.
    sha: &'a str,
    config: &'a Config,
    /// The picture folder's id for the lane's shots at the commit
    /// (`picture_tree`).
    tree: String,
    /// The lane's steps to run, then the runs of <picks>.
    names: &'a [String],
    picks: &'a [Pick],
    /// The prefixes of <picks> that select a scene shown in its window.
    windowed: &'a [(String, Access)],
    environment: &'a str,
    /// The picture folder caches every shot of <picks> for <tree>: the lane
    /// builds nothing, and its shots runs capture none.
    cached_shots: bool,
    /// The runs take every shot again (`FRESH`).
    retake: bool,
    /// Whether the commit is the one the build was asked for or its merge
    /// base.
    building: Building<'a>,
    /// The picks whose merge-base runs the shots check compares with: each
    /// prefix, or scene, that has one to compare with.
    compared: &'a [Pick],
    phase: Phase,
}

/// The scenes with findings that a probe listed, or why it could not read
/// them.
type Probed = std::result::Result<BTreeSet<String>, String>;

/// Which part of a build's work on its commit a `CommitRun` is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// All of it: the steps, the tests and the shots, which compare with the
    /// merge base's runs.
    Whole,
    /// The steps, the tests and the shots with nothing to compare with: the
    /// check lists every finding and fails no pair, and the build reads which
    /// scenes have findings (`Shooting::phase`).
    Probe,
    /// The shots check alone, after a probe took the shots, comparing each
    /// scene that had findings with the merge base's run of it.
    Final,
}

impl<'a> LaneBuild<'a> {
    /// The tree on this Mac that the build runs in: <caller>, the worktree
    /// the build was asked from, when it can be (app_site.rs `why_not_own`),
    /// else this Mac's job worktree of the repo's checkout at the commit.
    fn tree_here(&self, caller: Option<&Checkout>) -> Result<Site> {
        let commit = self.request.of.commit;
        if let Some(checkout) = caller {
            match crate::app_site::why_not_own(checkout, self.repo, commit)? {
                None => return Site::own(self.places, self.ssh, checkout, self.changed),
                Some(why) => note(format!(
                    "the build runs in a job worktree, not in {}: {why}",
                    checkout.top.display()
                )),
            }
        }
        Site::job_here(
            self.places,
            self.ssh,
            (self.repo, &self.source),
            commit,
            self.changed,
        )
    }

    /// The lane's steps at the commit, as `lane_steps` makes them from the
    /// commit's own `.app-build`.
    fn steps(&self) -> Result<Vec<Step>> {
        let commit = self.request.of.commit;
        let LaneRequest { names, picks, .. } = self.request;
        let program_of = |class: &str| {
            crate::derive::program_of(&self.source, &self.config, commit, self.lane, class)
        };
        lane_steps(
            &self.config,
            self.lane,
            names,
            picks,
            &self.windowed,
            &program_of,
        )
    }

    /// Builds the commit in <site>, whose lock <held> holds: first the run of
    /// the merge base that its shots compare with, when the cache lacks it,
    /// then the commit.
    fn attempt(
        &self,
        site: &mut Site,
        held: &AppJob,
        built_file: &Path,
        timing: &mut Timing,
    ) -> LaneResult<Ended> {
        let LaneBuild {
            places, repo, lane, ..
        } = *self;
        let commit = self.request.of.commit;
        let LaneRequest {
            names,
            picks,
            needs_only,
            fresh,
            ..
        } = self.request;
        // The host software that draws the shots keys the runs and the
        // pictures this lane makes and reads, and is read from the host now.
        let environment = match site.environment(lane)? {
            Ok(environment) => environment,
            Err(unusable) => return Ok(Ended::HostFault(AppFault::Simulator, unusable.words())),
        };
        note(format!(
            "the shots of this build are drawn in environment {environment}"
        ));
        // A lane whose steps are only what its shots need, and whose shots
        // the picture folder caches, builds nothing.
        let tree = picture_tree(&self.source, commit, &self.config, lane, &environment)?;
        let prefixes: Vec<_> = Pick::prefixes(picks).cloned().collect();
        // A shots run draws the boards it compares with Chrome, so a build
        // with shots builds nothing on a host where Chrome does not start.
        if !prefixes.is_empty() {
            let host = site.host();
            let asking = std::cell::RefCell::new(&mut *site);
            crate::host_chrome::wait_until_starts(
                &host,
                &|| asking.borrow_mut().chrome_start(self.programs),
                &|words| note(words),
                &|holds| held.holds(crate::host_chrome::STEP, holds),
                &group_run::pause_before_trying_again,
            )?;
        }
        let pictures =
            (!prefixes.is_empty()).then(|| shots_cache::AppPictures::of(places, repo, lane, &tree));
        let run = |cached_shots| {
            let mut made = BaseMade::default();
            // The prefixes of the merge base that the cache holds no run of
            // yet. When there are none, the build compares with saved runs.
            // Otherwise it checks its own shots first, and makes the merge
            // base's run of only the scenes that have findings, since a
            // scene with none passes whatever the merge base held.
            let unknown = match &self.base {
                Some(base) => self.missing_runs(base, &environment, &base.prefixes)?,
                None => Vec::new(),
            };
            let probing = !unknown.is_empty();
            if cached_shots {
                note(
                    "the picture folder caches every shot these runs take for the lane's app tree, so the lane builds nothing and takes the shots from it",
                );
                Built::clear(built_file)?;
            } else if names.is_empty() && !picks.is_empty() {
                let (wanted, head) = site.resolved_and_head(places, repo, commit)?;
                let program_of = |class: &str| {
                    crate::derive::program_of(&self.source, &self.config, commit, lane, class)
                };
                Built::allows_class_run(
                    Built::read(built_file)?.as_ref(),
                    &tests_need(&self.config, lane, picks, &program_of)?,
                    &held.tree,
                    commit,
                    &wanted,
                    &head,
                )?;
            } else {
                // The switch and the steps change what the checkout holds.
                Built::clear(built_file)?;
            }
            let CheckedOut { sha, config } = site.check_out(places, repo, commit, held)?;
            timing.commit = Some(sha.clone());
            let Some(base) = self.base.as_ref().filter(|_| probing) else {
                let run = CommitRun {
                    sha: &sha,
                    config: &config,
                    tree: tree.clone(),
                    names,
                    picks,
                    windowed: &self.windowed,
                    environment: &environment,
                    cached_shots,
                    retake: fresh,
                    building: Building::Commit { made: &made },
                    compared: picks,
                    phase: Phase::Whole,
                };
                return Ok(self.run_commit(site, held, built_file, timing, run)?);
            };
            let probe = CommitRun {
                sha: &sha,
                config: &config,
                tree: tree.clone(),
                names,
                picks,
                windowed: &self.windowed,
                environment: &environment,
                cached_shots,
                retake: fresh,
                building: Building::Commit { made: &made },
                compared: &[],
                phase: Phase::Probe,
            };
            let (ended, probed) = self.run_commit_probing(site, held, built_file, timing, probe)?;
            if ended != Ended::Finished {
                return Ok(ended);
            }
            let scenes = match probed {
                Some(Ok(scenes)) => scenes,
                Some(Err(why)) => return Err(Fail::Message(why).into()),
                None => {
                    return Err(Fail::Message(
                        "the build's probe ran no shots check, so it read no findings".to_string(),
                    )
                    .into());
                }
            };
            // A scene under a prefix whose merge-base run is saved compares
            // with it; the others need a run of the merge base only when
            // they have findings.
            let known: Vec<&shots::Prefix> = base
                .prefixes
                .iter()
                .filter(|prefix| !unknown.contains(prefix))
                .collect();
            let dirty: Vec<shots::Prefix> = scenes
                .iter()
                .filter(|scene| {
                    !known
                        .iter()
                        .any(|prefix| shots::selects(prefix.as_str(), scene))
                })
                .map(|scene| {
                    shots::Prefix::parse(scene).map_err(|error| Fail::Message(error.to_string()))
                })
                .collect::<std::result::Result<_, _>>()?;
            note(format!(
                "the probe of the shots found {} with findings outside the prefixes whose merge-base run is saved, and {} of the prefixes have no saved merge-base run: the build makes the merge base's run of only those scenes",
                crate::text::counted(dirty.len(), "scene", "scenes"),
                unknown.len()
            ));
            let dirty_picks = MergeBase::commands(lane, &dirty);
            if let Some(now) = MergeBase::of(lane, &self.source, commit, &dirty_picks)? {
                let (ended, now_made) =
                    self.ensure_base(&now, &environment, site, held, built_file, timing)?;
                if ended != Ended::Finished {
                    return Ok(ended);
                }
                made = now_made;
            }
            let mut compared: Vec<Pick> =
                MergeBase::commands(lane, &known.into_iter().cloned().collect::<Vec<_>>());
            compared.extend(dirty_picks);
            let shot_picks: Vec<Pick> = picks
                .iter()
                .filter(|pick| matches!(pick, Pick::Shots(..)))
                .cloned()
                .collect();
            Built::clear(built_file)?;
            let CheckedOut { sha, config } = site.check_out(places, repo, commit, held)?;
            let last = CommitRun {
                sha: &sha,
                config: &config,
                tree,
                names: &[],
                picks: &shot_picks,
                windowed: &self.windowed,
                environment: &environment,
                cached_shots: true,
                retake: false,
                building: Building::Commit { made: &made },
                compared: &compared,
                phase: Phase::Final,
            };
            Ok(self.run_commit(site, held, built_file, timing, last)?)
        };
        match &pictures {
            Some(pictures) => {
                let query = (needs_only && !fresh)
                    .then(|| capture_query(&self.config, lane, &prefixes))
                    .transpose()?;
                pictures.while_held(query.as_ref(), run)?
            }
            None => run(false),
        }
    }

    /// Runs what <run> says in <site>, which is on the commit <run> names:
    /// the lane's steps for it, then its test and shots runs, with the shots
    /// cache of the commit's environment (`ShotsCache::of`).
    fn run_commit(
        &self,
        site: &mut Site,
        held: &AppJob,
        built_file: &Path,
        timing: &mut Timing,
        run: CommitRun,
    ) -> Result<Ended> {
        self.run_commit_probing(site, held, built_file, timing, run)
            .map(|(ended, _)| ended)
    }

    /// `run_commit`, and for a probe (`Phase::Probe`) the scenes with
    /// findings that its check listed, or why it could not read them; None
    /// for any other phase and for a probe that ended before its check ran.
    fn run_commit_probing(
        &self,
        site: &mut Site,
        held: &AppJob,
        built_file: &Path,
        timing: &mut Timing,
        run: CommitRun,
    ) -> Result<(Ended, Option<Probed>)> {
        let LaneBuild {
            places,
            repo,
            lane,
            programs,
            ..
        } = *self;
        let CommitRun {
            sha,
            config,
            tree,
            names,
            picks,
            windowed,
            environment,
            cached_shots,
            retake,
            building,
            compared,
            phase,
        } = run;
        let at_merge_base = matches!(building, Building::Base { .. });
        let names: &[String] = if cached_shots { &[] } else { names };
        let program_of = |class: &str| {
            let program = crate::derive::program_of(&self.source, config, sha, lane, class)?;
            if let Some(program) = &program {
                note(format!(
                    "{class} is declared in the {program} sources, so the {} test line for {program} runs it",
                    lane.word()
                ));
            }
            Ok(program)
        };
        let shooting = Shooting {
            folder_caches: cached_shots,
            phase,
        };
        let steps = lane_steps_with(config, lane, names, picks, windowed, shooting, &program_of)?;
        if steps.is_empty() {
            return Err(no_lane_steps(lane));
        }
        let shots = ShotsCache::of(
            places,
            &self.source,
            repo,
            lane,
            environment,
            sha,
            tree,
            compared,
            cached_shots,
            retake,
            building,
            phase == Phase::Probe,
            &programs.builds(),
        )?;
        let from = timing.steps.len();
        let ended = self.run_steps_in(site, held, built_file, timing, steps, &shots, config);
        for step in &mut timing.steps[from..] {
            step.at_merge_base = Some(at_merge_base);
        }
        Ok((ended?, shots.probed()))
    }

    /// Runs <steps>, the lane's steps that build and then its test and shots
    /// runs, in <site> with <shots> and the settings of <config>, the
    /// `.app-build` of the commit the site is on; and ends as `left_unchanged`
    /// says.
    #[allow(clippy::too_many_arguments)]
    fn run_steps_in(
        &self,
        site: &mut Site,
        held: &AppJob,
        built_file: &Path,
        timing: &mut Timing,
        steps: Vec<Step>,
        shots: &ShotsCache,
        config: &Config,
    ) -> Result<Ended> {
        let (tests, builds): (Vec<Step>, Vec<Step>) = steps
            .into_iter()
            .partition(|step| pick_kind_of(&step.name).is_some() || is_capture(&step.name));
        let built = config.built_of(self.lane);
        let with = |results| StepsWith {
            results,
            built: &built,
            shots,
            programs: self.programs,
            watch: crate::app_platform::of(self.lane).builds_with_xcode(),
            project: self.request.of.project,
            places: self.places,
        };
        let results = config.results_of(self.lane);
        let ran = (|| {
            let mut ended = site.run_steps(held, &builds, &with(&[]), &mut timing.steps)?;
            if ended == Ended::Finished && !builds.is_empty() {
                let steps = builds.iter().map(|step| step.name.clone()).collect();
                Built {
                    commit: site.head()?,
                    steps,
                }
                .write(built_file)?;
            }
            if ended == Ended::Finished {
                ended = site.run_steps(held, &tests, &with(&results), &mut timing.steps)?;
            }
            Ok(ended)
        })();
        left_unchanged(site, built_file, ran)
    }

    /// What cached runs hold of <wanted>, the prefixes whose run at the merge
    /// base <base> in <environment> the lane is about to make, which it says.
    fn base_held(
        &self,
        base: &MergeBase,
        environment: &str,
        wanted: &[shots::Prefix],
    ) -> Result<BaseHeld> {
        let declared =
            crate::shots_declared::declared_names_in_lane(&self.source, &base.commit, self.lane)?;
        let mut saved = Vec::new();
        for prefix in wanted {
            let key = shots_cache::Key::new(
                self.repo,
                &base.commit,
                self.lane,
                environment,
                prefix.as_str(),
                crate::shots_program::versions(self.lane.platform()),
            );
            if let Some(part) = Saved::of(self.places, &key, &mut || Ok(declared.clone()))? {
                note(format!(
                    "cached runs hold part of {} at the merge base {}, so its run there shoots only the {} they lack: {}",
                    prefix.as_str(),
                    short(&base.commit),
                    crate::text::counted(part.lacking().len(), "shot", "shots"),
                    part.lacking().iter().cloned().collect::<Vec<_>>().join(" ")
                ));
                saved.push((prefix.as_str().to_string(), part));
            }
        }
        Ok(BaseHeld { saved, declared })
    }

    /// The prefixes among <prefixes> that the cache holds no run of at the
    /// merge base <base> in <environment>.
    fn missing_runs(
        &self,
        base: &MergeBase,
        environment: &str,
        prefixes: &[shots::Prefix],
    ) -> Result<Vec<shots::Prefix>> {
        let LaneBuild {
            places,
            repo,
            lane,
            programs,
            ..
        } = *self;
        let program = programs.builds();
        let mut missing = Vec::new();
        for prefix in prefixes {
            if crate::shots_compare_again::before_run(
                places,
                repo,
                &base.commit,
                lane,
                environment,
                prefix.as_str(),
                &program,
                &mut || {
                    crate::shots_declared::declared_names_in_lane(&self.source, &base.commit, lane)
                },
            )?
            .is_none()
            {
                missing.push(prefix.clone());
            }
        }
        Ok(missing)
    }

    /// Makes the cache hold the run of each shots pick of the lane at the
    /// merge base <base>, which the commit's shots compare with, in <site>:
    /// the picks of <base> that have no cached run. The lane checks the merge
    /// base out, runs the lane's `needs` steps there (none when the picture
    /// folder caches every shot the runs take), runs the missing prefixes
    /// with `--base`, taking only the shots of each that no cached run holds
    /// (`base_held`), and caches their findings, holding the lock on the merge base's runs, so another
    /// lane's process that needs the same runs waits for them and reads them
    /// from the cache. The lane then goes on with the commit in the same
    /// turn. A run of the merge base compares with nothing, so the findings
    /// it lists fail nothing. A step that builds that fails says the merge
    /// base does not build in the lane: the lane says origin/main is broken
    /// there and goes on with the commit, whose runs count each scene of the
    /// missing prefixes as one the base never rendered (`Unbuilt`). Any other
    /// step that fails without cached findings fails the build. Returns how
    /// the lane ended and what it made (`BaseMade`).
    fn ensure_base(
        &self,
        base: &MergeBase,
        environment: &str,
        site: &mut Site,
        held: &AppJob,
        built_file: &Path,
        timing: &mut Timing,
    ) -> LaneResult<(Ended, BaseMade)> {
        let LaneBuild {
            places, repo, lane, ..
        } = *self;
        let commit = self.request.of.commit;
        let missing = |prefixes: &[shots::Prefix]| self.missing_runs(base, environment, prefixes);
        let asked = missing(&base.prefixes)?;
        if asked.is_empty() {
            return Ok((Ended::Finished, BaseMade::default()));
        }
        // The cause is what the cache holds before this build, or one it
        // waits for, adds a run.
        let causes = asked
            .iter()
            .map(|prefix| {
                let cause = shots_cache::why_missed(
                    places,
                    repo,
                    &base.commit,
                    lane,
                    environment,
                    prefix.as_str(),
                    crate::shots_program::versions(lane.platform()),
                )?;
                Ok((prefix.clone(), cause))
            })
            .collect::<Result<Vec<_>>>()?;
        let _lock = lock_base_run(places, repo, lane, &base.commit, environment)?;
        let wanted = missing(&asked)?;
        let made = |unbuilt| BaseMade {
            built: causes,
            unbuilt,
        };
        if wanted.is_empty() {
            note(format!(
                "another build cached the runs at the merge base {} that these runs compare with",
                short(&base.commit)
            ));
            return Ok((Ended::Finished, made(None)));
        }
        let versions = crate::shots_program::versions(lane.platform());
        note(format!(
            "builds has no cached run of {} on {} at {}, the merge base of {} with origin/main, made in environment {environment} by shots checker {} (comparison) over {} (capture): building the merge base in this turn and running only them there",
            prefixes_of(&wanted),
            lane.word(),
            short(&base.commit),
            short(commit),
            versions.comparison,
            versions.capture
        ));
        let base_held = self.base_held(base, environment, &wanted)?;
        // The worktree the build was asked from never switches, so the merge
        // base builds in this Mac's job worktree of the repo's checkout.
        let mut base_tree;
        let base_job;
        let base_built;
        let (site, held, built_file): (&mut Site, &AppJob, &Path) = if site.switches() {
            (site, held, built_file)
        } else {
            base_tree = Site::job_here(
                places,
                self.ssh,
                (repo, &self.source),
                &base.commit,
                self.changed,
            )?;
            base_job = held.in_tree(&base_tree.name())?;
            base_built = places.app_built_file(repo, &base_job.tree, lane);
            note(format!(
                "the merge base {} builds in {}",
                short(&base.commit),
                base_tree.shown()
            ));
            (&mut base_tree, &base_job, &base_built)
        };
        Built::clear(built_file)?;
        let CheckedOut { sha, config } = site.check_out(places, repo, &base.commit, held)?;
        let tree = picture_tree(&self.source, &sha, &config, lane, environment)?;
        let pictures = shots_cache::AppPictures::of(places, repo, lane, &tree);
        let query = capture_query(&config, lane, &wanted)?;
        let selection = MergeBase::commands(lane, &wanted);
        let steps_before = timing.steps.len();
        let ran = pictures.while_held(Some(&query), |cached_shots| {
            let run = CommitRun {
                sha: &sha,
                config: &config,
                tree,
                names: &base.names,
                picks: &selection,
                windowed: &base.windowed,
                environment,
                cached_shots,
                retake: false,
                building: Building::Base { held: base_held },
                compared: &selection,
                phase: Phase::Whole,
            };
            self.run_commit(site, held, built_file, timing, run)
        })?;
        // A step that builds failing at the merge base says origin/main does
        // not build in the lane at that commit. A run that ended some other
        // way (a stop, a host fault, an error) says nothing about the base,
        // and records none.
        let broken = timing.steps[steps_before..]
            .iter()
            .position(|step| {
                step.at_merge_base == Some(true)
                    && step.kind == StepKind::Step
                    && !is_capture(&step.name)
                    && step.result.failure().is_some()
            })
            .map(|at| steps_before + at);
        let failed = match ran {
            Ok(Ended::Finished) => None,
            Ok(other) => return Ok((other, BaseMade::default())),
            // A shots run whose pairs fail it cached its findings, and a
            // capture that failed let the prefixes' runs cache theirs: what
            // matters is whether every run is cached.
            Err(Fail::Exit(code)) => {
                if let Some(at) = broken {
                    let step = &timing.steps[at];
                    let failure = crate::main_broken::Failure {
                        step: step.name.clone(),
                        excerpt: step.result.failure().and_then(|said| said.excerpt.clone()),
                    };
                    note(crate::main_broken::broken_words(
                        places,
                        &self.source,
                        repo,
                        lane.word(),
                        &base.commit,
                        &failure,
                    )?);
                    let why = format!(
                        "the merge base did not build in {}: step {} failed",
                        lane.word(),
                        failure.step
                    );
                    return Ok((
                        Ended::Finished,
                        made(Some(Unbuilt {
                            commit: base.commit.clone(),
                            why,
                        })),
                    ));
                }
                Some(format!("a step failed (exit {code})"))
            }
            Err(other) => return Err(other.into()),
        };
        if let Some(pick) = missing(&wanted)?.first() {
            let prefix = pick.as_str();
            let why = failed.unwrap_or_else(|| "it cached no findings".to_string());
            return Err(Fail::Message(format!(
                "the run of {prefix} on {} at {}, the merge base of {} with origin/main, gave nothing to compare with: {why}",
                lane.word(),
                short(&base.commit),
                short(commit)
            )).into());
        }
        if let Some(why) = failed {
            note(format!(
                "the build of the merge base failed ({why}), and builds cached the findings of its shots runs, which the runs of {} compare with",
                short(commit)
            ));
        }
        Ok((Ended::Finished, made(None)))
    }
}

/// <ran>, how the steps in <site> ended, unless they left the tree changed.
/// A step that changes a file the commit holds, or adds one that no ignore
/// rule covers, built something other than the commit, and the next build
/// would refuse the changed tree. So the build fails naming the files, after
/// it clears the record of what the tree built and, in a job worktree, puts
/// the tree back on its commit. The worktree the build was asked from keeps
/// the files as the steps left them, since builds never changes an agent's
/// files. Steps that failed fail with their own error, and the files changed
/// go to stderr.
fn left_unchanged(site: &mut Site, built_file: &Path, ran: Result<Ended>) -> Result<Ended> {
    let changed = match (site.changes(), &ran) {
        (Ok(changed), _) => changed,
        (Err(error), Ok(_)) => return Err(error),
        (Err(error), Err(_)) => {
            note(error.text());
            return ran;
        }
    };
    if changed.is_empty() {
        return ran;
    }
    Built::clear(built_file)?;
    let after = if site.switches() {
        site.put_back()?;
        "builds put the tree back on its commit"
    } else {
        "builds left them as they are; a `.gitignore` rule or a fix of the step keeps the tree unchanged"
    };
    let message = format!(
        "the steps changed these files in {}, so they did not build the commit as it is; {after}:\n  {}",
        site.shown(),
        changed.join("\n  ")
    );
    match ran {
        Ok(_) => fail!("{message}"),
        Err(error) => {
            note(message);
            Err(error)
        }
    }
}

/// The requested picks left to run and the shots comparisons the parent reused.
pub struct BuildPicks {
    pub pending: Vec<Pick>,
    cached: CachedPicks,
}

enum CachedPicks {
    Reused(Vec<(Lane, shots::Prefix)>),
    Failed(NonZeroU8),
}

impl BuildPicks {
    pub fn pending(picks: Vec<Pick>) -> Self {
        Self {
            pending: picks,
            cached: CachedPicks::Reused(Vec::new()),
        }
    }

    pub fn cached_result(&self) -> Result<()> {
        match self.cached {
            CachedPicks::Failed(code) => Err(Fail::Exit(i32::from(code.get()))),
            CachedPicks::Reused(_) => Ok(()),
        }
    }

    pub fn reused_in(&self, lane: Lane) -> impl Iterator<Item = &str> {
        let reused = match &self.cached {
            CachedPicks::Reused(picks) => picks.as_slice(),
            CachedPicks::Failed(_) => &[],
        };
        reused
            .iter()
            .filter(move |(own, _)| *own == lane)
            .map(|(_, prefix)| prefix.as_str())
    }
}

/// Prints cached findings when a passing app build of <commit> covers the
/// prefix and the cached comparison has a passing app-build verdict. Keeps
/// picks that need a comparison. A repo in no project reports each cached
/// finding and keeps the first failed status.
pub fn serve_cached(
    places: &Places,
    repo: &str,
    commit: &str,
    picks: Vec<Pick>,
    program: &Path,
    recorded: Option<&BuildRecords<'_>>,
    declarations: &mut ShotDeclarations<'_>,
) -> Result<BuildPicks> {
    let mut pending = Vec::new();
    let mut reused = Vec::new();
    let mut failed = None;
    for pick in picks {
        let Pick::Shots(lane, ref prefix) = pick else {
            pending.push(pick);
            continue;
        };
        let name = prefix.as_str();
        let Some(cached) =
            crate::shots_compare_again::lookup_newest(places, repo, commit, lane, name, program)?
        else {
            pending.push(pick);
            continue;
        };
        match (recorded, NonZeroU8::new(cached.app_exit_code())) {
            (Some(_), Some(_)) => {
                note(format!(
                    "The cache has no passing comparison for {name}, so the build runs it again."
                ));
                pending.push(pick);
                continue;
            }
            (Some(records), None) => {
                if !records.has_passing_run(lane, commit, |run| {
                    covers_prefix(run, name, (lane, commit), &mut |lane, commit| {
                        declarations.names(lane, commit)
                    })
                })? {
                    note(format!(
                        "{name} has a cached run, but no passing app build of {} ran it, so the build runs it again",
                        short(commit)
                    ));
                    pending.push(pick);
                    continue;
                }
                reused.push((lane, prefix.clone()));
            }
            (None, Some(code)) => {
                if cached.exit_code() != code.get() {
                    note(format!(
                        "The source comparison for {name} failed with exit status {code}."
                    ));
                }
                failed.get_or_insert(code);
            }
            (None, None) => {}
        }
        note("printing the cached findings instead of running (--fresh runs)");
        shot_findings::print(&cached);
        shot_findings::note_report(&cached);
    }
    Ok(BuildPicks {
        pending,
        cached: failed.map_or(CachedPicks::Reused(reused), CachedPicks::Failed),
    })
}

/// The prefixes of <picks>, joined for a line of output.
fn prefixes_of(prefixes: &[shots::Prefix]) -> String {
    prefixes
        .iter()
        .map(shots::Prefix::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The pids of the lanes' processes, one slot for each lane of the build, for
/// the signal handler to pass on to; null before `run_lanes` sets them. One
/// load gives the handler the whole slice, and it reads only atomics.
static LANE_PIDS: AtomicPtr<Box<[AtomicI32]>> = AtomicPtr::new(std::ptr::null_mut());

/// Sets <count> empty pid slots as the ones the signal handler reads, and
/// gives them back. They are never freed, since the handler may read them
/// at any time; a process runs its lanes once.
fn lane_pid_slots(count: usize) -> &'static [AtomicI32] {
    let slots: Box<[AtomicI32]> = (0..count).map(|_| AtomicI32::new(0)).collect();
    let slots = Box::into_raw(Box::new(slots));
    LANE_PIDS.store(slots, Ordering::SeqCst);
    // Leaked above, so it lives as long as the process.
    unsafe { &*slots }
}
/// The stop signal the command got and passed on to the lanes; 0 before.
static PASSED_ON: AtomicI32 = AtomicI32::new(0);

extern "C" fn pass_to_lanes(signal: libc::c_int) {
    PASSED_ON.store(signal, Ordering::SeqCst);
    send_to_lanes(signal);
}

/// `install_gate::APPS_WAKE`: an install that changes the format waits for
/// this app build, which passes the wake on to its apps' processes
/// (group_run.rs `wake_for_install`). A process that starts after the wake
/// finds the gate closed at its first reading of a host's display.
extern "C" fn wake_lanes(signal: libc::c_int) {
    send_to_lanes(signal);
}

/// Sends <signal> to each lane that has started. Async-signal-safe: a
/// handler calls it.
fn send_to_lanes(signal: libc::c_int) {
    let slots = LANE_PIDS.load(Ordering::SeqCst);
    if slots.is_null() {
        return;
    }
    // A slice `lane_pid_slots` leaked, which nothing frees or changes.
    for pid in unsafe { (*slots).iter() } {
        let pid = pid.load(Ordering::SeqCst);
        if pid > 0 {
            unsafe { libc::kill(pid, signal) };
        }
    }
}

/// How many of a lane's last lines of output the build's failure message
/// repeats.
const TAIL_LINES: usize = 30;

/// What a lane said last: its last `builds:` line and its last lines of
/// output, as printed, for the message of a build that fails.
#[derive(Default)]
struct Tail {
    last_note: String,
    lines: std::collections::VecDeque<String>,
    /// Its lines about how its tests ran (`TEST_TIMES`), as printed after
    /// `builds: `, which the build repeats when it ends.
    test_times: Vec<String>,
}

impl Tail {
    fn push(&mut self, printed: &str) {
        let text = printed.trim_end();
        if text.is_empty() {
            return;
        }
        if text.contains("builds: ") && !text.contains("cached its findings") {
            self.last_note = text.to_string();
        }
        if let Some((_, said)) = text.split_once(&format!("builds: {TEST_TIMES} of ")) {
            self.test_times.push(format!("{TEST_TIMES} of {said}"));
        }
        if self.lines.len() == TAIL_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(text.to_string());
    }
}

/// Copies <from> to <to>, each line behind <prefix>; sends on <done> at the
/// end.
fn copy_lines(
    from: impl Read,
    mut to: impl Write,
    lane: String,
    prefix: Arc<Mutex<String>>,
    tail: Arc<Mutex<Tail>>,
    done: std::sync::mpsc::Sender<()>,
) {
    let mut from = BufReader::new(from);
    let mut line = Vec::new();
    while let Ok(read) = from.read_until(b'\n', &mut line) {
        if read == 0 {
            break;
        }
        if let Some(named) = prefix_from_marker(&lane, &line) {
            *prefix.lock().expect("no panic holding it") = named;
            line.clear();
            continue;
        }
        let mut out = prefix
            .lock()
            .expect("no panic holding it")
            .clone()
            .into_bytes();
        out.extend_from_slice(&line);
        if !line.ends_with(b"\n") {
            out.push(b'\n');
        }
        let _ = to.write_all(&out);
        tail.lock()
            .expect("no panic holding it")
            .push(&String::from_utf8_lossy(&out));
        line.clear();
    }
    let _ = done.send(());
}

/// Holds the folder of this build's programs (programs.rs) for as long as the
/// value returned lives. The build's lanes run its builds, with the folder
/// first on PATH, so an install that puts other programs on PATH meanwhile
/// changes nothing the build runs. When an install replaced this program
/// after it started and before it copied it, this process has started
/// nothing yet, and runs the installed builds in its place.
pub fn pin(places: &Places) -> Result<Pinned> {
    match crate::programs::pin_this(&places.home)? {
        crate::programs::Pin::Pinned(pinned) => Ok(pinned),
        crate::programs::Pin::Replaced(why) => Err(install_gate::run_installed(&format!(
            "{why}, so this build runs the installed builds program in its place"
        ))),
    }
}

/// What a request builds: the commit, the ref the caller named it by, and the
/// project whose store records the runs (`app_timing::recording_project`),
/// None for a repo in no project.
#[derive(Clone, Copy)]
pub struct BuildOf<'a> {
    pub commit: &'a str,
    /// A lane's run records it as the ref it built (`BUILT_REF`).
    pub named: &'a str,
    pub project: Option<&'a str>,
    /// The host the run's steps run on, when the caller chose one
    /// (`--host`, `HOST`).
    pub host: Option<&'a str>,
    /// Whether the run is the person's (`--person`): its steps stand first
    /// in line and run while builds is paused (reservations.rs).
    pub person: bool,
    /// Why the build runs, which each lane's run records.
    pub purpose: Purpose,
}

/// The arguments after `builds` that start <lane>'s process for the run of
/// <of>: the flags it is given first
/// (`--built-ref`, `--project` when a project records the run, whether its steps are only what its shots need, `--fresh`),
/// then the steps <names> and the picks of <lane> in <picks>.
fn lane_words(
    repo: &str,
    lane: Lane,
    of: BuildOf,
    (needs_only, fresh): (bool, bool),
    (names, picks): (&[String], &[Pick]),
) -> Vec<String> {
    let mut words: Vec<String> = ["app-build", repo, "--lane", lane.word(), of.commit]
        .into_iter()
        .chain([BUILT_REF, of.named])
        .chain(of.project.into_iter().flat_map(|name| [PROJECT, name]))
        .chain(of.host.into_iter().flat_map(|name| [HOST, name]))
        .chain(needs_only.then_some(NEEDS_ONLY))
        .chain(fresh.then_some(FRESH))
        .map(str::to_string)
        .collect();
    if of.person {
        words.push(PERSON.to_string());
    }
    words.extend(names.iter().cloned());
    words.extend(
        picks
            .iter()
            .filter(|pick| pick.lane() == lane)
            .flat_map(pick_words),
    );
    words
}

/// How `run_lanes` runs the lanes.
#[derive(Clone, Copy)]
pub struct LanesRun<'a> {
    /// The lanes that have only the steps their shots picks need
    /// (`NEEDS_ONLY`).
    pub needs_only: &'a [Lane],
    pub fresh: bool,
    /// The command's connection uses, which must have no connection open
    /// while the lanes run.
    pub connections: Option<&'a install_gate::PerConnection>,
}

/// Runs the lanes in <lanes> at the same time, each as a process of its own
/// from the folder <pinned>; fails, naming the lanes, if any does. The lanes
/// of <needs_only> have only the steps their shots picks need (`NEEDS_ONLY`).
/// A stop signal goes on to each lane, and the command, once they have
/// ended, fails saying it stopped.
pub fn run_lanes(
    pinned: &Pinned,
    repo: &str,
    of: BuildOf,
    lanes: &[(Lane, Vec<String>)],
    picks: &BuildPicks,
    how: LanesRun,
) -> Result<()> {
    let LanesRun {
        needs_only,
        fresh,
        connections,
    } = how;
    if let Some(connections) = connections {
        connections.require_no_connection("its lanes")?;
    }
    let pids = lane_pid_slots(lanes.len());
    unsafe {
        for signal in group_run::STOP_SIGNALS {
            libc::signal(signal, pass_to_lanes as *const () as libc::sighandler_t);
        }
        libc::signal(
            install_gate::APPS_WAKE,
            wake_lanes as *const () as libc::sighandler_t,
        );
    }
    let mut running = Vec::new();
    for (at, (lane, names)) in lanes.iter().enumerate() {
        let mut command = Command::new(pinned.builds());
        command
            .args(lane_words(
                repo,
                *lane,
                of,
                (needs_only.contains(lane), fresh),
                (names, &picks.pending),
            ))
            .env(PREFIXED, "1")
            .env(
                REUSED_SHOTS,
                serde_json::to_string(&picks.reused_in(*lane).collect::<Vec<_>>())
                    .expect("shot name strings serialize"),
            )
            .env("PATH", pinned.path(std::env::var_os("PATH").as_deref()))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // The lane's steps inherit it, for their `builds cargo` runs.
        match of.project {
            Some(project) => command.env(APP_BUILD_PROJECT_VARIABLE, project),
            None => command.env_remove(APP_BUILD_PROJECT_VARIABLE),
        };
        of.purpose.pass_to(&mut command);
        let mut child = command
            .spawn()
            .context(|| format!("starting the {} lane's build", lane.word()))?;
        pids[at].store(child.id() as i32, Ordering::SeqCst);
        let (done, ended) = channel();
        // Both streams share it: it changes once the lane's process says which
        // checkout it builds in.
        let prefix = Arc::new(Mutex::new(format!("[{}] ", lane.word())));
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");
        let (out_done, err_done) = (done.clone(), done);
        let (word, out_prefix) = (lane.word().to_string(), prefix.clone());
        let err_word = word.clone();
        let tail = Arc::new(Mutex::new(Tail::default()));
        let (out_tail, err_tail) = (tail.clone(), tail.clone());
        std::thread::spawn(move || {
            copy_lines(
                stdout,
                crate::output::child_stdout(),
                word,
                out_prefix,
                out_tail,
                out_done,
            )
        });
        std::thread::spawn(move || {
            copy_lines(
                stderr,
                crate::output::child_stderr(),
                err_word,
                prefix,
                err_tail,
                err_done,
            )
        });
        running.push((*lane, child, ended, tail));
    }
    let mut failed = Vec::new();
    let mut tails = Vec::new();
    // What each lane said of how its tests ran, repeated when the build ends.
    let mut test_times: Vec<(Lane, Vec<String>)> = Vec::new();
    let mut waiting: Vec<_> = running.into_iter().collect();
    // Each lane is looked at as it ends, so a lane that fails says so while
    // the other still builds, not after it.
    while !waiting.is_empty() {
        let mut at = 0;
        while at < waiting.len() {
            let status = waiting[at]
                .1
                .try_wait()
                .context(|| format!("waiting for the {} lane's build", waiting[at].0.word()))?;
            let Some(status) = status else {
                at += 1;
                continue;
            };
            let (lane, _, ended, tail) = waiting.remove(at);
            for _ in 0..2 {
                if ended.recv_timeout(OUTPUT_GRACE) == Err(RecvTimeoutError::Timeout) {
                    break;
                }
            }
            let tail = tail.lock().expect("no panic holding it");
            if !tail.test_times.is_empty() {
                test_times.push((lane, tail.test_times.clone()));
            }
            if status.success() {
                continue;
            }
            let why = if tail.last_note.is_empty() {
                "it printed no builds: line".to_string()
            } else {
                format!("its last builds: line was {:?}", tail.last_note)
            };
            let ended = match status.code() {
                Some(code) => format!("exit {code}"),
                None => status.to_string(),
            };
            note(format!(
                "the {} lane failed ({ended}); its last lines are repeated when the build ends",
                lane.word()
            ));
            failed.push(format!("the {} lane ({ended}; {why})", lane.word()));
            tails.push((lane, tail.lines.iter().cloned().collect::<Vec<_>>()));
        }
        if !waiting.is_empty() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    for (lane, lines) in &test_times {
        for line in lines {
            note(format!("the {} lane's {line}", lane.word()));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        let mut message = match PASSED_ON.load(Ordering::SeqCst) {
            0 => format!("app-build failed in {}", failed.join(" and ")),
            signal => format!(
                "app-build stopped on {}, which ended {}",
                group_run::signal_name(signal),
                failed.join(" and ")
            ),
        };
        for (lane, lines) in tails {
            message.push_str(&format!(
                "\nthe last {} lines of the {} lane:\n{}",
                lines.len(),
                lane.word(),
                lines.join("\n")
            ));
        }
        fail!("{message}")
    }
}

/// The arguments of <argv>, the command line of a process, when it runs
/// `builds app-build` (`Build`).
fn build_args(argv: &[String]) -> Option<Result<crate::args::Args>> {
    crate::args::Args::of_process(
        crate::command::Command::AppBuild(crate::command::app_build::Build),
        argv,
    )
}

/// Returns the commit from the command line <argv> of a lane's process,
/// `builds app-build <repo> --lane <lane> <commit> ...`, which a request
/// starts for each app (`run_lanes`).
/// Returns None for any other command, and why the words do not fit when
/// they do not.
pub fn lane_requested(argv: &[String]) -> Option<Result<String>> {
    let args = match build_args(argv)? {
        Ok(args) => args,
        Err(fail) => return Some(Err(fail)),
    };
    if !args.switch("lane") {
        return None;
    }
    let [_repo, commit, ..] = args.positional() else {
        return None;
    };
    Some(Ok(commit.clone()))
}

/// Returns the repo and the ref (the branch or commit to build) from the
/// command line <argv> of a running `builds app-build <repo> <ref> ...`
/// request. Returns None for any other command, for `--list`, and for a
/// lane's process (`--lane`), which the request starts and waits for; why
/// the words do not fit when they do not.
pub fn requested(argv: &[String]) -> Option<Result<(String, String)>> {
    let args = match build_args(argv)? {
        Ok(args) => args,
        Err(fail) => return Some(Err(fail)),
    };
    if args.switch("list") || args.switch("lane") {
        return None;
    }
    let [repo, reference, ..] = args.positional() else {
        return None;
    };
    Some(Ok((repo.clone(), reference.clone())))
}

/// `builds app-build`. The floor target of <tool>'s rules is the free disk
/// under which a host takes no app build (app_place.rs `Takes`).
pub fn cmd_app_build(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    app_build(tool, args, Purpose::Check)
}

/// `cmd_app_build` for a build that runs for <purpose>. A lane's process
/// takes the purpose from the request that started it instead.
pub fn app_build(tool: &Tool, args: &crate::args::Args, purpose: Purpose) -> Result<()> {
    let places = &tool.places;
    let usage = || crate::fail::Fail::Message(args.command().usage_text());
    let [repo, rest @ ..] = args.positional() else {
        return Err(usage());
    };
    if args.switch("list") {
        let top = local_source(places, repo)?;
        let file = top.join(CONFIG);
        let text =
            std::fs::read_to_string(&file).context(|| format!("reading {}", file.display()))?;
        let config = parse_config(&text)?;
        for step in &config.steps {
            let ci_only = if step.ci_only { " (CI only)" } else { "" };
            crate::output::answer_line(format!(
                "{} {} {}{ci_only}",
                step.lane.word(),
                step.name,
                step.command.join(" ")
            ));
        }
        for picker in &config.pickers {
            let named =
                crate::app_config::lane_and_program_word(picker.lane, picker.program.as_deref());
            let place = if picker.opens_windows {
                " (opens windows)"
            } else {
                ""
            };
            crate::output::answer_line(format!(
                "{named} {} <{}> {}{place}",
                picker.kind.flag(),
                picker.kind.what(),
                picker.command.join(" ")
            ));
        }
        return Ok(());
    }
    let [commit, names @ ..] = rest else {
        return Err(usage());
    };
    let flag = args.value("project")?;
    if let Some(word) = args.value("lane")? {
        let named = args.require("built-ref")?;
        // The request that started the lane chose the project, and a claim
        // that changed while the lane queued does not change it. A lane run
        // by hand chooses it as a request does.
        let project = match flag {
            Some(_) => crate::lists::store::project_named(places, repo, flag)?,
            None => crate::app_timing::recording_project(places, repo, named, None)?,
        };
        let lanes = config_at(places, repo, commit)?.lanes;
        let mut picks = picks_of(args, &lanes)?;
        let lane = Lane::parse_in_or_fail(&lanes, word)?;
        if !picks.is_empty() {
            picks.retain(|pick| pick.lane() == lane);
            if names.is_empty() && picks.is_empty() {
                return Err(no_lane_steps(lane));
            }
        }
        let reused_shots: Vec<String> = match std::env::var(REUSED_SHOTS) {
            Ok(value) => serde_json::from_str(&value)
                .context(|| format!("reading the lane's reused shots from {REUSED_SHOTS}"))?,
            Err(std::env::VarError::NotPresent) => Vec::new(),
            Err(error) => fail!("reading {REUSED_SHOTS}: {error}"),
        };
        let reused_shots = reused_shots
            .iter()
            .map(|prefix| {
                shots::Prefix::parse(prefix).context(|| "reading a reused shots prefix".to_string())
            })
            .collect::<Result<Vec<_>>>()?;
        // A lane that its build started runs from the build's folder, which
        // holds its programs already; a lane run by hand copies them there.
        // The lane copies the folder to each host it runs a step on.
        let pinned = pin(places)?;
        // A lane's process always says why it ended badly: a bare exit status
        // from a path that noted nothing would reach the parent as no output.
        let request = LaneRequest {
            of: BuildOf {
                commit,
                named,
                project: project.as_deref(),
                host: args.value("host")?,
                person: args.switch("person"),
                purpose: Purpose::of_this_lane(),
            },
            names,
            picks: &picks,
            reused_shots: &reused_shots,
            needs_only: args.switch("needs-only"),
            fresh: args.switch("fresh"),
        };
        return match run_lane(tool, repo, lane, request, &pinned) {
            Err(Fail::Exit(code)) => {
                note(format!(
                    "the {} lane's build failed (exit {code})",
                    lane.word()
                ));
                Err(Fail::Exit(code))
            }
            other => other,
        };
    }
    // Before anything builds, so that a build with nowhere to record fails
    // at once.
    let project = crate::app_timing::recording_project(places, repo, commit, flag)?;
    if let Some(name) = args.value("host")? {
        crate::host::named(places, name)?;
    }
    if names.is_empty() {
        // No step named: the diff chooses them (derive.rs).
        return crate::derive::derive_and_run(
            places,
            args,
            (project.as_deref(), purpose),
            tool.connections,
        );
    }
    let host = args.value("host")?;
    let picks = picks_of(args, &config_at(places, repo, commit)?.lanes)?;
    let plan = explicit_plan(places, repo, commit, names, picks)?;
    let pinned = pin(places)?;
    run_lanes(
        &pinned,
        repo,
        BuildOf {
            commit: &plan.commit,
            named: commit,
            project: project.as_deref(),
            host,
            person: args.switch("person"),
            purpose,
        },
        &plan.lanes,
        &BuildPicks::pending(plan.picks),
        LanesRun {
            needs_only: &[],
            fresh: args.switch("fresh"),
            connections: tool.connections,
        },
    )
}

/// What an app build with named steps or picks builds: the one commit its ref
/// named when the plan was made, and the lanes with the steps to run there.
struct ExplicitPlan {
    commit: String,
    lanes: Vec<(Lane, Vec<String>)>,
    picks: Vec<Pick>,
}

/// Resolves <git_ref> once, checks <names> and <picks> against `.app-build`
/// and the declared shots at that commit, and returns the plan to build that
/// commit, so a branch that moves meanwhile changes nothing the lanes build.
fn explicit_plan(
    places: &Places,
    repo: &str,
    git_ref: &str,
    names: &[String],
    picks: Vec<Pick>,
) -> Result<ExplicitPlan> {
    let (top, commit, config) = commit_and_config(places, repo, git_ref)?;
    for name in names {
        step_named(&config, name)?;
    }
    require_pickers(&config, &picks)?;
    crate::shots_declared::refuse_undeclared(&top, &commit, &picks)?;
    // The lanes the steps or picks are in: those with a step named, or with
    // any step when none is named and no pick is, each with its own names.
    let lanes: Vec<(Lane, Vec<String>)> = config
        .lanes
        .iter()
        .copied()
        .map(|lane| (lane, names_in(&config, lane, names)))
        .filter(|(lane, own)| {
            let picks_here = picks.iter().any(|pick| pick.lane() == *lane);
            if names.is_empty() && picks.is_empty() {
                config.steps.iter().any(|step| step.lane == *lane)
            } else {
                !own.is_empty() || picks_here
            }
        })
        .collect();
    if lanes.is_empty() {
        fail!("{CONFIG} names no step");
    }
    Ok(ExplicitPlan {
        commit,
        lanes,
        picks,
    })
}

#[cfg(test)]
#[path = "app_build_tests.rs"]
mod tests;
