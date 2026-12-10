//! A repo's `.app-build`: what only the repo knows about building its apps,
//! one field per line. `builds build-app` (build_app.rs)
//! reads a platform's lines, `builds app-build` (app_build.rs) the `step`
//! lines:
//!
//! ```text
//! mac build ./bae-macos/run.sh --no-open
//! mac app bae-macos/bae/.build/runApp/Build/Products/Debug/bae.app
//! mac bundle fm.bae.desktop
//! android build ./bae-android/run.sh
//! step mac macos ./bae-macos/run.sh --no-open
//! step android android ./bae-android/compile-all.sh
//! limit macos 90m
//! test mac ./bae-macos/test.sh --run-only {class}
//! test android ./bae-android/test-class.sh {class}
//! shots mac builds shots run --app mac --select {select}
//! ```
//!
//! A line starting with `#` is a comment.
//!
//! An `app <name> <platform>` line names an app and its platform, which the
//! shots checker reads (`boards::app_build`): builds checks the line and
//! otherwise skips it. An app named for a platform needs no line.
//!
//! A `test <lane> <command>` line, at most one per lane, is the command that
//! runs test classes, `{class}` in a word standing for a class:
//! `builds app-build <repo> <ref> --test <lane> <Class>` runs it, so a class
//! needs no step of its own. builds runs the line once for all of a build's
//! classes that the line runs, and copies the word that holds `{class}` once
//! for each class: `--tests *{class}` becomes `--tests *A *B`, so a repo whose
//! program needs a flag before each class wraps the program in a script that
//! adds the flags. A `shots <lane> <command>` line is the same for a
//! selection of screenshots, `{select}` standing for the prefix of their
//! names: `--shots <lane> <prefix>` runs it, once for each prefix. The line
//! runs the shots checker's `run` (`builds shots run`): builds adds `--before
//! <findings.json>` to it when it compares the run with another
//! (shot_findings.rs).
//!
//! Every line whose keyword starts with `shots-` holds a screenshot
//! setting for the shots checker that `builds shots` runs, which reads
//! those lines itself (scripts/shots/src/settings.rs): this parser skips them.
//! A `results <app> <path>...` line names folders of the tree (relative to
//! it) that an app's run of tests or screenshots writes and agents read: when
//! the app's build runs on another Mac (app_remote.rs), a run of `--test` or
//! `--shots` copies them back to this Mac after it ends, passed or failed. An
//! app may have several such lines.
//!
//! A `built <app> <path>...` line names folders of the tree that an app's
//! build steps write and its steps in the simulator read (bae's built app and
//! tests). When the build runs on a Mac that keeps no simulator devices
//! (host.rs `keeps_simulators`), those steps run on this Mac in a copy of the
//! tree at the same commit, and builds first copies
//! these folders there from the host, sending only the files that changed
//! (app_build.rs `DeviceCopy`). A lane may have several such lines.
//!
//! A `test-time <lane>[:<program>] <time> [<step time>]` line sets how long a
//! test of that test line may take, and how long a step of a test may take; a
//! `test-time <lane>[:<program>] <part of a test's name> <time>` line gives
//! the tests whose name has that part their own time. A test or step past its
//! time fails the step that ran it (test_times.rs).
//!
//! Each step and each test line has a place, the Macs it may run on
//! (`app_place::Where`): any Mac that takes app builds, unless a line says
//! otherwise. A `here <step>...` line names steps that run only on this Mac,
//! never on a host (app_remote.rs): the signed macOS app for the person, whose
//! signing identity only this Mac has. An `opens-windows <lane>[:<program>]...`
//! line names test lines whose runs open windows (bae's UI tests). A `shots`
//! line that passes `--windows` opens windows too, with no `opens-windows`
//! line, but only a run whose prefix starts a scene shown in its window
//! (shots_declared.rs). Each run that opens windows holds its host's window
//! lock while it runs (window_lock.rs), on this Mac as on a host. An app's build
//! goes to a Mac where all its steps may run.
//!
//! A `simulator <app> <device type id>` line names the device type
//! (`com.apple.CoreSimulator.SimDeviceType.iPhone-17`) of the iOS simulator
//! device that the test and shots runs of an app on a platform that uses the
//! simulator (app_platform.rs) run in (simulator.rs). Such an app with a
//! `test` or `shots` line has one, and no other app has one. A
//! `no-simulator <lane>:<program>...` line names test lines of such an app
//! whose runs take no device: they run the app on the Mac itself, as bae's
//! iOS hosted tests run the iPhone app on the Mac.
//!
//! A `ci-only <step>...` line names steps that only CI runs, such as a whole
//! test suite: `builds app-build` refuses such a step when a caller names it,
//! leaves it out when it runs every step of a lane, and refuses an `on` or
//! `needs` line that names it. A lane's full set of shots needs no step: the
//! lane's `shots` line runs it (`--all-shots`, app_build.rs).
//!
//! Three kinds of line let `builds app-build` with no step named (derive.rs) choose the steps of a
//! branch, so no caller names one:
//!
//! ```text
//! on bae-macos/ macos-tests
//! on bae-bridge/ macos-tests android-bridge android
//! needs mac macos-tests
//! sources mac bae-macos BaeKit
//! sources mac:shots bae-macos/bae/baeShots
//! test mac:shots ./bae-macos/test.sh --bundle baeShots {class}
//! ```
//!
//! An `on <pattern> <step>...` line says that a changed path matching the
//! pattern needs those steps (a pattern ending in `/` or naming a path
//! matches the paths under or at it; one starting with `*` matches the paths
//! ending in the rest). A `needs <lane>[:<program>] <step>...` line names the
//! steps that build what a test line runs: the `test <lane>:<program>`
//! line's, else the lane's default line's and those of each named line with
//! no needs line of its own. A test run builds the steps of its line first in
//! the same run, and a shots run the `needs <lane>:shots` steps, else the
//! `needs <lane>` steps when the branch changes nothing the lane's `on` lines
//! match. A `needs-tests <pattern>
//! <Class>...` line names the test classes a changed path matching the
//! pattern needs: `builds app-build` runs them, and `builds land` refuses a
//! branch no passing app build of which ran them (app_landing.rs). A `sources
//! <lane> <path>...` line
//! names the folders that declare the lane's tests, to find the lane of a
//! test class.
//!
//! A step belongs to an app (`mac` or `android`, lane.rs), named first: it
//! runs in that app's build.
//!
//! A step may go `DEFAULT_STEP_LIMIT`, or the time a `limit <step>
//! <duration>` line gives it (`90s`, `30m`, `2h`), without printing a line.
//! Each line it prints starts the time again, so a step that compiles slowly
//! on a loaded host runs on and only a step that hangs is stopped. A shots run
//! has its kind's limit and, for each scene it takes, the time of one scene more (`Scenes`):
//! its limit grows with its work, so a whole lane's run is not cut off at the
//! limit of a run of one screen's shots, and a run that hangs still is.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::app_place::Where;
use crate::fail;
use crate::fail::Result;
use crate::group_run::{Keep, Within};
use crate::lane::Lane;
use boards::app_build::Apps;
use boards::{git, git_text};

pub const CONFIG: &str = ".app-build";

/// How long a step may print nothing unless its `limit` line says otherwise.
/// Past it the step is killed and the build fails, so the lock goes on to the next in
/// line. A hung macOS test once held the lock for 33 minutes with five builds
/// waiting. Steps measured on this machine ran well under ten minutes warm
/// (an Xcode build, a Gradle compile); a cold bridge build for a platform,
/// not measured, is the longest a step legitimately runs, and this leaves it
/// room.
pub const DEFAULT_STEP_LIMIT: Duration = Duration::from_secs(45 * 60);

/// A repo's `.app-build`.
#[derive(Debug, PartialEq, Eq)]
pub struct Config {
    /// The apps of the repo: each one an `app` line names, and each app
    /// named for a platform that any other line names, in the platforms'
    /// order.
    pub lanes: Vec<Lane>,
    /// The `<app> build|app|bundle` lines, one app's lines together, in the
    /// order the apps first appear.
    pub test_apps: Vec<TestApp>,
    /// What `builds app-build` runs, in the order written.
    pub steps: Vec<Step>,
    /// How each lane runs test classes and one selection of shots: at most
    /// one test line per lane and program, and one shots line per lane.
    pub pickers: Vec<Picker>,
    /// The mac apps whose capture leases the host display only for scenes
    /// with windows (`shared-shot-display <app>`).
    pub shared_shot_display: Vec<Lane>,
    /// The folders each lane's runs of tests and screenshots write, from the
    /// `results` lines, in the order written.
    pub results: Vec<(Lane, String)>,
    /// The folders each lane's steps in the simulator read that its build
    /// steps write, from the `built` lines, in the order written.
    pub built: Vec<(Lane, String)>,
    /// The `on` lines: which changed paths need which steps.
    pub rules: Vec<Rule>,
    /// The `needs` lines: the steps that build what each test line runs,
    /// which a pick builds first (derive.rs `plan`).
    pub needs: Vec<Needs>,
    /// The `needs-tests` lines: the test classes a changed path needs.
    pub tests: Vec<TestRule>,
    /// The `sources` lines: the folders that declare the lane's tests.
    pub sources: Vec<Source>,
    /// The `simulator` lines: each lane's simulator device type.
    pub simulators: Vec<(Lane, String)>,
}

/// A `needs <lane>[:<program>] <step>...` line: the steps that build what the
/// lane's test line for <program> runs (the default line's for None, which a
/// shots run of the lane builds too).
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Needs {
    pub lane: Lane,
    pub program: Option<String>,
    pub steps: Vec<String>,
}

/// The pattern of an `on` or `needs-tests` line: a path or folder to match
/// changed paths against.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Pattern(String);

impl Pattern {
    /// Does the changed path <path> (relative to the repo's top) match? A
    /// pattern ending in `/` or naming a path matches the paths under or at
    /// it; one starting with `*` matches the paths ending in the rest.
    pub fn matches(&self, path: &str) -> bool {
        match self.0.strip_prefix('*') {
            Some(ending) => path.ends_with(ending),
            None => path.starts_with(&self.0),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A `needs-tests <pattern> <Class>...` line: a changed path matching the
/// pattern needs these test classes run.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct TestRule {
    pub pattern: Pattern,
    pub classes: Vec<String>,
}

/// An `on <pattern> <step>...` line.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Rule {
    pub pattern: Pattern,
    pub steps: Vec<String>,
}

impl Rule {
    /// Does the changed path <path> match the rule's pattern?
    pub fn matches(&self, path: &str) -> bool {
        self.pattern.matches(path)
    }
}

impl Config {
    /// The lines that say how to build <lane>'s test app, when it has them.
    pub fn test_app_of(&self, lane: Lane) -> Option<&TestApp> {
        self.test_apps.iter().find(|install| install.lane == lane)
    }

    /// The device type of the simulator device <lane>'s runs use, when its
    /// platform uses the simulator and it has a `test` or `shots` line.
    pub fn simulator_of(&self, lane: Lane) -> Option<&str> {
        self.simulators
            .iter()
            .find(|(own, _)| *own == lane)
            .map(|(_, device_type)| device_type.as_str())
    }

    /// The folders of <lane>'s checkout that its picks write.
    pub fn results_of(&self, lane: Lane) -> Vec<String> {
        self.results
            .iter()
            .filter(|(own, _)| *own == lane)
            .map(|(_, path)| path.clone())
            .collect()
    }

    /// The folders of <lane>'s checkout that its steps in the simulator read
    /// from its build steps.
    pub fn built_of(&self, lane: Lane) -> Vec<String> {
        self.built
            .iter()
            .filter(|(own, _)| *own == lane)
            .map(|(_, path)| path.clone())
            .collect()
    }

    /// The test classes the changed paths <changed> need: those of each
    /// `needs-tests` line whose pattern matches one of them, in the order the
    /// lines and classes are written, each once.
    pub fn classes_needed(&self, changed: &[String]) -> Vec<String> {
        let mut classes: Vec<String> = Vec::new();
        for rule in &self.tests {
            if !changed.iter().any(|path| rule.pattern.matches(path)) {
                continue;
            }
            for class in &rule.classes {
                if !classes.contains(class) {
                    classes.push(class.clone());
                }
            }
        }
        classes
    }

    /// The names of the steps of <lane>'s `needs <lane>` lines, in the order
    /// the steps are written: what its default test line and its shots runs
    /// need built.
    pub fn needs_of(&self, lane: Lane) -> Vec<String> {
        self.needs_line(lane, None)
    }

    /// The steps of <lane>'s `needs <lane>:shots` lines, in the order the steps
    /// are written: what the lane's shots runs take the shots of. The shots
    /// line runs from what they built, so a lane that names them compiles
    /// before it takes a device.
    pub fn shots_needs(&self, lane: Lane) -> Vec<String> {
        self.needs_line(lane, Some("shots"))
    }

    /// The steps that build what <lane>'s test line for <program> runs (the
    /// default line for None), in the order the steps are written: those of
    /// its own `needs <lane>:<program>` lines, else the lane's.
    pub fn test_line_needs(&self, lane: Lane, program: Option<&str>) -> Vec<String> {
        let own = self.needs_line(lane, program);
        if own.is_empty() {
            self.needs_of(lane)
        } else {
            own
        }
    }

    fn needs_line(&self, lane: Lane, program: Option<&str>) -> Vec<String> {
        self.steps
            .iter()
            .filter(|step| {
                self.needs.iter().any(|needs| {
                    needs.lane == lane
                        && needs.program.as_deref() == program
                        && needs.steps.contains(&step.name)
                })
            })
            .map(|step| step.name.clone())
            .collect()
    }

    /// The lane's default picker of <kind>: the line with no program.
    pub fn picker(&self, lane: Lane, kind: PickKind) -> Option<&Picker> {
        self.picker_in(lane, kind, None)
    }

    /// The lane's picker of <kind> for the named <program> (a `test
    /// <lane>:<program>` line), or the default one when <program> is None.
    pub fn picker_in(&self, lane: Lane, kind: PickKind, program: Option<&str>) -> Option<&Picker> {
        self.pickers
            .iter()
            .find(|picker| picker.is(lane, kind, program))
    }
}

/// A `sources <lane>[:<program>] <folder>...` line's folder: where the lane's
/// test classes are declared, and the program (a named `test` line) that runs
/// the classes declared there; None for the lane's default program.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Source {
    pub lane: Lane,
    pub program: Option<String>,
    pub folder: String,
}

/// <word> (`mac`, or `mac:shots` for a named program of the lane) as the lane
/// and the program.
fn lane_and_program(apps: &Apps, word: &str) -> Option<(Lane, Option<String>)> {
    match word.split_once(':') {
        None => Some((Lane::parse_in(apps, word)?, None)),
        Some((lane, program)) => {
            let plain = !program.is_empty()
                && program
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            plain.then(|| Some((Lane::parse_in(apps, lane)?, Some(program.to_string()))))?
        }
    }
}

/// The test lines that the line <line> of <keyword> (`opens-windows`,
/// `no-simulator`) names in <field>: each by its app, with a program after a
/// colon for a named one.
fn named_test_lines(
    apps: &Apps,
    line: &str,
    keyword: &str,
    field: &str,
) -> Result<Vec<(Lane, Option<String>)>> {
    let named = words(field);
    if named.is_empty() {
        fail!("{CONFIG}: the {keyword} line names no test line");
    }
    let mut tests = Vec::with_capacity(named.len());
    for word in named {
        let Some(test) = lane_and_program(apps, &word) else {
            fail!(
                "{CONFIG}: {line:?}: the {keyword} line names test lines by app, with a program after a colon for a named one, not {word:?}"
            );
        };
        tests.push(test);
    }
    Ok(tests)
}

/// The test line of <lane> for <program> among <pickers>, which a line of
/// <keyword> (`opens-windows`, `no-simulator`, `test-time`) names; fails when
/// there is none.
fn named_picker<'a>(
    pickers: &'a mut [Picker],
    keyword: &str,
    lane: Lane,
    program: Option<&str>,
) -> Result<&'a mut Picker> {
    match pickers
        .iter_mut()
        .find(|picker| picker.is(lane, PickKind::Class, program))
    {
        Some(picker) => Ok(picker),
        None => {
            let named = lane_and_program_word(lane, program);
            fail!("{CONFIG}: {keyword} names {named}, which has no `test {named}` line")
        }
    }
}

/// The word `lane_and_program` reads: `mac` for <lane>'s default program,
/// `mac:shots` for the named <program>.
pub fn lane_and_program_word(lane: Lane, program: Option<&str>) -> String {
    match program {
        Some(program) => format!("{}:{program}", lane.word()),
        None => lane.word().to_string(),
    }
}

/// Is <word> the name of a test type, as `--test` and a `needs-tests` line
/// give one: letters, digits and underscores?
pub fn is_class_name(word: &str) -> bool {
    !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What a command-line flag picks to run through a `.app-build` line of the
/// lane, in place of a step of its own.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum PickKind {
    /// `--test <lane> <Class>`, run by the `test` line.
    Class,
    /// `--shots <lane> <prefix>`, run by the `shots` line.
    Shots,
}

impl PickKind {
    pub const ALL: [PickKind; 2] = [PickKind::Class, PickKind::Shots];

    /// The `.app-build` line that runs it.
    pub fn line(self) -> &'static str {
        match self {
            PickKind::Class => "test",
            PickKind::Shots => "shots",
        }
    }

    /// The command-line flag that picks it.
    pub fn flag(self) -> &'static str {
        match self {
            PickKind::Class => "--test",
            PickKind::Shots => "--shots",
        }
    }

    /// What the flag's argument is called in messages.
    pub fn what(self) -> &'static str {
        match self {
            PickKind::Class => "class",
            PickKind::Shots => "prefix",
        }
    }

    /// The text in the line's command that the argument takes the place of.
    pub fn placeholder(self) -> &'static str {
        match self {
            PickKind::Class => "{class}",
            PickKind::Shots => "{select}",
        }
    }

    /// How long one run may take, as the limit of a step: the time the
    /// per-class and per-area steps in bae's `.app-build` had. A run of a
    /// test line has this limit however many classes it runs.
    pub fn limit(self) -> Duration {
        match self {
            PickKind::Class => Duration::from_secs(10 * 60),
            PickKind::Shots => Duration::from_secs(20 * 60),
        }
    }

    /// How long one scene of a run may take, which the run's limit adds for
    /// each scene it takes (`Scenes`). None for a kind whose runs have no
    /// scenes.
    pub fn scene_time(self) -> Option<Duration> {
        match self {
            PickKind::Class => None,
            PickKind::Shots => Some(Duration::from_secs(6)),
        }
    }

    /// The start of the name a run goes by in messages and the dashboard's
    /// step lines: `test Foo`, `shots mac.welcome.`.
    pub fn step_prefix(self) -> &'static str {
        match self {
            PickKind::Class => "test ",
            PickKind::Shots => "shots ",
        }
    }

    /// The class or shots prefix in a step name of this kind.
    pub fn argument_of_step(self, name: &str) -> Option<&str> {
        name.strip_prefix(self.step_prefix())
    }
}

/// A `test` or `shots` `<lane> <program> [<args>...]` line: the command, as for
/// `Step`, that runs picks of the lane (the classes of a run, or one shots
/// prefix), with the kind's placeholder where each argument goes.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Picker {
    pub lane: Lane,
    pub kind: PickKind,
    /// The named program of a `test <lane>:<program>` line; None for the
    /// lane's default.
    pub program: Option<String>,
    pub command: Vec<String>,
    /// True for a test line an `opens-windows` line names and for a shots
    /// line that passes `--windows`: its runs open windows, so each holds its
    /// host's window lock while it runs (window_lock.rs). A shots run opens
    /// one only when its prefix starts a scene shown in its window
    /// (`Step::window`).
    pub opens_windows: bool,
    /// True for a test line a `no-simulator` line names: its runs run the
    /// app on the Mac itself, so they take no simulator device even in a
    /// lane that has one.
    pub no_simulator: bool,
    /// The limits of a `test-time` line for this line: how long a test and a
    /// step of a test may take (test_times.rs).
    pub limits: Option<TestLimits>,
    /// The build tool its runs run, from the `runs` line that names the line;
    /// `Tool::Script` when none does (`Tool`).
    pub tool: Tool,
}

/// The time a test may take and the time a step of it may take, from a
/// `test-time <app>[:<program>] <test> [<step>]` line (`60s`, `10s`, `4s`):
/// a test or a step that takes longer fails the step that ran it
/// (test_times.rs `breaches`).
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct TestLimits {
    pub per_test: Duration,
    pub per_step: Option<Duration>,
    /// The time a named test may take in place of `per_test`, from a
    /// `test-time <app>[:<program>] <part of the test's name> <time>` line.
    pub own: Vec<(String, Duration)>,
}

impl TestLimits {
    /// The time the test called `name` may take.
    pub fn for_test(&self, name: &str) -> Duration {
        self.own_for(name).unwrap_or(self.per_test)
    }

    /// The time a `test-time` line gives the test called `name` by name, or
    /// None when no line names it.
    pub fn own_for(&self, name: &str) -> Option<Duration> {
        self.own
            .iter()
            .find(|(part, _)| name.contains(part.as_str()))
            .map(|(_, time)| *time)
    }
}

impl Picker {
    /// Is it the <lane>'s line of <kind> for <program> (None: the lane's
    /// default line)?
    pub fn is(&self, lane: Lane, kind: PickKind, program: Option<&str>) -> bool {
        self.lane == lane && self.kind == kind && self.program.as_deref() == program
    }

    /// The command for <args>: `command_for` copies each word that holds the
    /// placeholder once for each of <args>, in order, and puts that argument
    /// in place of the placeholder. Each argument stays one argument, which no
    /// shell reads.
    pub fn command_for(&self, args: &[&str]) -> Vec<String> {
        let placeholder = self.kind.placeholder();
        self.command
            .iter()
            .flat_map(|word| {
                if word.contains(placeholder) {
                    args.iter()
                        .map(|arg| word.replace(placeholder, arg))
                        .collect()
                } else {
                    vec![word.clone()]
                }
            })
            .collect()
    }

    /// The command that runs all of <args> in one run, for a line whose
    /// placeholder stands after a flag (`--select {select}`): the flag and
    /// each argument, once for each of <args>, in order, where `command_for`
    /// puts every argument after one flag. A word that holds the placeholder
    /// beside other text (`--select={select}`) is copied for each argument.
    /// Fails for a line whose placeholder stands after no flag, which no
    /// repetition can say.
    pub fn command_repeating(&self, args: &[&str]) -> Result<Vec<String>> {
        let placeholder = self.kind.placeholder();
        let mut command: Vec<String> = Vec::new();
        for word in &self.command {
            if word == placeholder {
                let flag = command.pop().filter(|flag| flag.starts_with('-'));
                let Some(flag) = flag else {
                    fail!(
                        "{CONFIG}: the {} line for {} puts {placeholder} after no flag, so one run cannot name several of them",
                        self.kind.line(),
                        self.lane.word()
                    );
                };
                for arg in args {
                    command.extend([flag.clone(), arg.to_string()]);
                }
            } else if word.contains(placeholder) {
                command.extend(args.iter().map(|arg| word.replace(placeholder, arg)));
            } else {
                command.push(word.clone());
            }
        }
        Ok(command)
    }
}

/// The `<app> build`, `<app> app` and `<app> bundle` lines of one app.
#[derive(Debug, PartialEq, Eq)]
pub struct TestApp {
    pub lane: Lane,
    /// The build's program, relative to the checkout when it names a path,
    /// and its arguments. For an app on the android platform, the program
    /// also installs the app wherever it should go.
    pub build: Vec<String>,
    /// The `app` and `bundle` lines, which an app on the mac platform has and
    /// an app on the android platform does not.
    pub copied: Option<CopiedApp>,
}

/// The app that a build copies out of its checkout.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct CopiedApp {
    /// The built app, relative to the checkout.
    pub app: String,
    /// The app's bundle id, to quit the one running.
    pub bundle: String,
}

/// The build lines of one app as they are read, before the app is whole.
struct TestAppLines {
    lane: Lane,
    build: Vec<String>,
    app: Option<String>,
    bundle: Option<String>,
}

impl TestAppLines {
    /// The test app the lines make, or an error that names the lines the
    /// app's platform needs.
    fn whole(self) -> Result<TestApp> {
        use crate::app_platform::Install;
        let install = crate::app_platform::of(self.lane).install();
        let needs = match install {
            Install::CopiedApp => "build, app and bundle lines".to_string(),
            Install::OnDevice => "a build line, and no more".to_string(),
            Install::None => format!(
                "no build, app or bundle line: an app on the {} platform has no build-app",
                self.lane.platform().word()
            ),
        };
        let copied = match (install, self.app, self.bundle) {
            (Install::CopiedApp, Some(app), Some(bundle)) => Some(CopiedApp { app, bundle }),
            (Install::OnDevice, None, None) => None,
            _ => fail!("{CONFIG}: {} needs {needs}", self.lane.word()),
        };
        if self.build.is_empty() {
            fail!("{CONFIG}: {} needs {needs}", self.lane.word());
        }
        Ok(TestApp {
            lane: self.lane,
            build: self.build,
            copied,
        })
    }
}

/// A `step <lane> <name> <program> [<args>...]` line: a program, relative to
/// the checkout when it names a path. No shell reads it: a step that needs one is
/// a script in the repo.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Step {
    pub name: String,
    pub lane: Lane,
    pub command: Vec<String>,
    /// From the step's `limit` line; `DEFAULT_STEP_LIMIT` without one.
    pub limit: Option<Duration>,
    /// The scenes the step's run takes, when the run has any: its limit grows
    /// with their number.
    pub scenes: Option<Scenes>,
    /// Where it may run: `Where::Here` for a step a `here` line names, else
    /// `Where::Anywhere`.
    pub place: Where,
    /// The host display access the step needs, if any.
    pub window: Option<crate::window_lock::Access>,
    /// True for a step a `ci-only` line names: only CI runs it, and
    /// `builds app-build` refuses it.
    pub ci_only: bool,
    /// The device type of the host's iOS simulator device that the step's
    /// run uses, when it runs in the simulator: it holds the host's
    /// simulator lock and gets the device builds keeps (simulator.rs).
    pub simulator: Option<String>,
    /// What reading a test run's times needs; None for a step that runs no
    /// tests.
    pub tests: Option<TestRun>,
    /// The build tool the step runs, from the `runs` line that names it;
    /// `Tool::Script` when none does.
    pub tool: Tool,
}

/// The build tool an app build's step runs, which a `runs <tool> <name>...`
/// line of `.app-build` names for a step, a test line (`test:android:core`)
/// or a shots line (`shots:android`) (`runs_word`), since builds cannot tell it from a step's
/// command: a script such as `./bae-bridge/build-android.sh` may run cargo,
/// Gradle or xcodebuild. A step that no runs line names runs a script of no
/// build tool. The tool names the job a step counts as in the lines that name
/// the jobs that wait (reservations.rs `Job`), and a Gradle step's hold
/// measures the Gradle daemons it uses (step_meter.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Cargo,
    Xcodebuild,
    Gradle,
    /// A script that runs none of the build tools, such as a check.
    Script,
}

impl Tool {
    const ALL: [Tool; 4] = [Tool::Cargo, Tool::Xcodebuild, Tool::Gradle, Tool::Script];

    pub fn word(self) -> &'static str {
        match self {
            Tool::Cargo => "cargo",
            Tool::Xcodebuild => "xcodebuild",
            Tool::Gradle => "gradle",
            Tool::Script => "script",
        }
    }

    fn parse(word: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|tool| tool.word() == word)
    }

    /// The job a step that runs this tool is, for the lines that name the
    /// jobs that wait (reservations.rs `Job`).
    pub fn job(self) -> crate::reservations::Job {
        use crate::reservations::Job;
        match self {
            Tool::Cargo => Job::Cargo,
            Tool::Xcodebuild => Job::Xcodebuild,
            Tool::Gradle => Job::Gradle,
            Tool::Script => Job::Run,
        }
    }
}

/// The word of a `runs` line that names <picker>: `test:android:core` for a
/// test line, `shots:android` for a shots line. The prefix keeps them apart
/// from the steps, which a runs line names by their own names: bae has a
/// step and a test line both called `android`.
fn runs_word(picker: &Picker) -> String {
    match picker.kind {
        PickKind::Class => format!(
            "test:{}",
            lane_and_program_word(picker.lane, picker.program.as_deref())
        ),
        PickKind::Shots => format!("shots:{}", picker.lane.word()),
    }
}

/// What a step that runs tests gives for reading how well they ran
/// (test_times.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestRun {
    /// How long a test and a step of a test may take; None for a test line
    /// with no `test-time` line.
    pub limits: Option<TestLimits>,
    /// The folders of the checkout that the run's JUnit reports go in
    /// (Gradle's `test-results`), from the lane's `results` lines: where the
    /// run reads each test's time when its output has none.
    pub reports: Vec<String>,
}

impl Step {
    /// The limit of the step before its scenes: what a run of no scene may take.
    pub fn limit(&self) -> Duration {
        self.limit.unwrap_or(DEFAULT_STEP_LIMIT)
    }
}

/// What a run's work is, for a step whose run takes scenes: how to count them
/// and how long each may take.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Scenes {
    /// The command that prints the number of scenes the step's run takes,
    /// run in the checkout where the step runs.
    pub count: Vec<String>,
    /// How long one scene may take (`PickKind::scene_time`).
    pub each: Duration,
}

impl Scenes {
    /// The limit of a run that takes <scenes> scenes: <base> and the time of
    /// one scene for each of them. Fails for a count too large to be one.
    pub fn limit_for(&self, base: Duration, scenes: usize) -> Result<Duration> {
        u32::try_from(scenes)
            .ok()
            .and_then(|count| self.each.checked_mul(count))
            .and_then(|time| base.checked_add(time))
            .ok_or_else(|| {
                crate::fail::Fail::Message(format!("{scenes} scenes is not a count of scenes"))
            })
    }
}

/// The command that counts the scenes of the run <command> makes: the same
/// command with `scenes` in place of `run`, for a command of the checker
/// (`builds shots run ...`); None for any other program, whose run is not
/// counted.
pub fn counting(command: &[String]) -> Option<Vec<String>> {
    match command {
        [builds, shots, run, rest @ ..] if shots == "shots" && run == "run" => {
            let mut count = vec![builds.clone(), shots.clone(), "scenes".to_string()];
            count.extend(rest.iter().cloned());
            Some(count)
        }
        _ => None,
    }
}

/// The number a counting command printed, <said>.
pub fn parse_scene_count(said: &str) -> Result<usize> {
    match said.trim().parse() {
        Ok(count) => Ok(count),
        Err(_) => fail!("the command that counts a run's scenes printed {said:?}, not a number"),
    }
}

/// The number of scenes <count> prints when it runs in the checkout <top>.
pub fn count_scenes(top: &Path, count: &[String]) -> Result<usize> {
    let said = crate::host::output_of(start_of(top, count)?, &count.join(" "))
        .map_err(crate::fail::Fail::Message)?;
    parse_scene_count(&said)
}

/// <text> (`90s`, `30m`, `2h`) as a time.
fn parse_duration(text: &str) -> Option<Duration> {
    let (digits, unit) = text.split_at(text.len().saturating_sub(1));
    let n: u64 = digits.parse().ok().filter(|n| *n > 0)?;
    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return None,
    };
    Some(Duration::from_secs(n * seconds))
}

/// <limit> as `.app-build` writes it and a message should: whole hours,
/// minutes or seconds.
pub fn show_duration(limit: Duration) -> String {
    let seconds = limit.as_secs();
    match seconds {
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

fn words(value: &str) -> Vec<String> {
    value.split_whitespace().map(str::to_string).collect()
}

/// The `.app-build` of the commit <rev> in the repository at <top>, or None
/// when the commit has none.
pub fn config_of(top: &Path, rev: &str) -> Result<Option<Config>> {
    if run_git(top, &["ls-tree", "--name-only", rev, "--", CONFIG])?.is_empty() {
        return Ok(None);
    }
    config_in(top, rev).map(Some)
}

/// The repo's `.app-build` at <commit>, read from the git repository at <top>
/// without touching a checkout's tree.
pub fn config_in(top: &Path, commit: &str) -> Result<Config> {
    parse_config(&run_git(top, &["show", &format!("{commit}:{CONFIG}")])?)
}

pub fn parse_config(text: &str) -> Result<Config> {
    let apps = Apps::read(text).map_err(|error| crate::fail::Fail::Message(error.text()))?;
    let mut lanes: Vec<Lane> = apps.named().map(|app| Lane::of(&app)).collect();
    let mut installs: Vec<TestAppLines> = Vec::new();
    let mut steps: Vec<Step> = Vec::new();
    let mut pickers: Vec<Picker> = Vec::new();
    let mut limits: Vec<(String, Duration)> = Vec::new();
    let mut results: Vec<(Lane, String)> = Vec::new();
    let mut built: Vec<(Lane, String)> = Vec::new();
    let mut here: Vec<String> = Vec::new();
    // The `runs` lines: each word with the tool its line names.
    let mut runs: Vec<(Tool, String)> = Vec::new();
    let mut ci_only: Vec<String> = Vec::new();
    let mut stored: Vec<(String, crate::step_store::Stored)> = Vec::new();
    let mut windowed: Vec<(Lane, Option<String>)> = Vec::new();
    // The test lines `no-simulator` lines name.
    let mut unsimulated: Vec<(Lane, Option<String>)> = Vec::new();
    let mut test_times: Vec<(Lane, Option<String>, TestLimits)> = Vec::new();
    // The `test-time` lines that name a test: line, part of the name, time.
    let mut own_times: Vec<(Lane, Option<String>, String, Duration)> = Vec::new();
    let mut shared_shot_display: Vec<Lane> = Vec::new();
    let mut rules: Vec<Rule> = Vec::new();
    let mut needs: Vec<Needs> = Vec::new();
    let mut tests: Vec<TestRule> = Vec::new();
    let mut sources: Vec<Source> = Vec::new();
    let mut simulators: Vec<(Lane, String)> = Vec::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let (platform, field) = line.split_once(' ').unwrap_or((line, ""));
        let (name, value) = field.trim().split_once(' ').unwrap_or((field.trim(), ""));
        let value = value.trim();
        match (platform, name) {
            (app, "build" | "app" | "bundle") if Lane::parse_in(&apps, app).is_some() => {
                let lane = Lane::parse_in(&apps, app).expect("the guard found the lane");
                let at = match installs.iter().position(|install| install.lane == lane) {
                    Some(at) => at,
                    None => {
                        installs.push(TestAppLines {
                            lane,
                            build: Vec::new(),
                            app: None,
                            bundle: None,
                        });
                        installs.len() - 1
                    }
                };
                let install = &mut installs[at];
                match name {
                    "build" => install.build = words(value),
                    "app" => install.app = Some(value.to_string()),
                    _ => install.bundle = Some(value.to_string()),
                }
            }
            ("step", _) => {
                let mut words = field.split_whitespace().map(str::to_string);
                let (Some(lane), Some(name)) = (words.next(), words.next()) else {
                    fail!("{CONFIG}: a step needs a lane, a name and a command");
                };
                let command = words.collect::<Vec<_>>();
                let Some(lane) = Lane::parse_in(&apps, &lane) else {
                    fail!("{CONFIG}: {line:?}: a step starts with its app, not {lane:?}");
                };
                if command.is_empty() {
                    fail!("{CONFIG}: step {name} names no command");
                }
                if steps.iter().any(|step| step.name == name) {
                    fail!("{CONFIG}: step {name} is named twice");
                }
                steps.push(Step {
                    name,
                    lane,
                    command,
                    limit: None,
                    scenes: None,
                    place: Where::Anywhere,
                    window: None,
                    ci_only: false,
                    simulator: None,
                    tests: None,
                    // A `runs` line that names the step sets it below.
                    tool: Tool::Script,
                });
            }
            ("runs", _) => {
                let Some(tool) = Tool::parse(name) else {
                    fail!(
                        "{CONFIG}: {line:?}: a runs line starts with a build tool ({}), not {name:?}",
                        Tool::ALL.map(Tool::word).join(", ")
                    );
                };
                let named = words(value);
                if named.is_empty() {
                    fail!("{CONFIG}: the runs line for {name} names nothing");
                }
                for word in named {
                    if runs.iter().any(|(_, other)| *other == word) {
                        fail!("{CONFIG}: two runs lines name {word}");
                    }
                    runs.push((tool, word));
                }
            }
            (keyword @ ("test" | "shots"), _) => {
                let kind = if keyword == "test" {
                    PickKind::Class
                } else {
                    PickKind::Shots
                };
                let placeholder = kind.placeholder();
                let Some((lane, program)) = lane_and_program(&apps, name) else {
                    fail!(
                        "{CONFIG}: {line:?}: a {keyword} line starts with its app (and for test, a program after a colon), not {name:?}"
                    );
                };
                if program.is_some() && kind != PickKind::Class {
                    fail!("{CONFIG}: {line:?}: only a test line names a program");
                }
                let command = words(value);
                if command.is_empty() {
                    fail!("{CONFIG}: the {keyword} line for {name} names no command");
                }
                if !command.iter().any(|word| word.contains(placeholder)) {
                    fail!(
                        "{CONFIG}: the {keyword} line for {name} has no {placeholder} for the {} to go in",
                        kind.what()
                    );
                }
                if pickers
                    .iter()
                    .any(|picker| picker.is(lane, kind, program.as_deref()))
                {
                    fail!("{CONFIG}: two {keyword} lines for {name}");
                }
                // A shots line that passes --windows opens a window for each
                // shot.
                let opens_windows =
                    kind == PickKind::Shots && command.iter().any(|word| word == "--windows");
                pickers.push(Picker {
                    lane,
                    kind,
                    program,
                    command,
                    opens_windows,
                    no_simulator: false,
                    limits: None,
                    // A `runs` line that names the line sets it below.
                    tool: Tool::Script,
                });
            }
            ("shared-shot-display", _) => {
                let lane = Lane::parse_in(&apps, name)
                    .filter(|lane| lane.platform() == boards::app_build::Platform::Mac);
                match lane {
                    Some(lane) if value.is_empty() && !shared_shot_display.contains(&lane) => {
                        shared_shot_display.push(lane)
                    }
                    _ => fail!(
                        "{CONFIG}: use one `shared-shot-display <app>` line for each app on the mac platform"
                    ),
                }
            }
            (keyword, _) if keyword.starts_with("shots-") => {}
            ("app", _) => {}
            ("on", _) => {
                let mut named = words(field);
                if named.len() < 2 {
                    fail!("{CONFIG}: {line:?} needs a pattern and a step");
                }
                let pattern = named.remove(0);
                rules.push(Rule {
                    pattern: Pattern(pattern),
                    steps: named,
                });
            }
            ("needs-tests", _) => {
                let mut named = words(field);
                if named.len() < 2 {
                    fail!("{CONFIG}: {line:?} needs a pattern and a test class");
                }
                let pattern = named.remove(0);
                if let Some(bad) = named.iter().find(|class| !is_class_name(class)) {
                    fail!(
                        "{CONFIG}: {line:?}: {bad:?} is no test type name (letters, digits and underscores)"
                    );
                }
                tests.push(TestRule {
                    pattern: Pattern(pattern),
                    classes: named,
                });
            }
            ("needs", _) => {
                let Some((lane, program)) = lane_and_program(&apps, name) else {
                    fail!(
                        "{CONFIG}: {line:?}: a needs line starts with its app, optionally with a test line's name after a colon, not {name:?}"
                    );
                };
                let named = words(value);
                if named.is_empty() {
                    fail!("{CONFIG}: the needs line for {name} names no step");
                }
                needs.push(Needs {
                    lane,
                    program,
                    steps: named,
                });
            }
            ("sources", _) => {
                let Some((lane, program)) = lane_and_program(&apps, name) else {
                    fail!(
                        "{CONFIG}: {line:?}: a sources line starts with its app, optionally with a program after a colon, not {name:?}"
                    );
                };
                let paths = words(value);
                if paths.is_empty() {
                    fail!("{CONFIG}: the sources line for {name} names no folder");
                }
                for path in paths {
                    if path.starts_with('/') || path.split('/').any(|part| part == "..") {
                        fail!(
                            "{CONFIG}: sources path {path:?} must be a folder inside the checkout"
                        );
                    }
                    sources.push(Source {
                        lane,
                        program: program.clone(),
                        folder: path,
                    });
                }
            }
            ("here", _) => {
                let named = words(field);
                if named.is_empty() {
                    fail!("{CONFIG}: a here line names no step");
                }
                here.extend(named);
            }
            ("ci-only", _) => {
                let named = words(field);
                if named.is_empty() {
                    fail!("{CONFIG}: a ci-only line names no step");
                }
                ci_only.extend(named);
            }
            ("opens-windows", _) => {
                windowed.extend(named_test_lines(&apps, line, platform, field)?);
            }
            ("no-simulator", _) => {
                unsimulated.extend(named_test_lines(&apps, line, platform, field)?);
            }
            ("test-time", _) => {
                let Some((lane, program)) = lane_and_program(&apps, name) else {
                    fail!(
                        "{CONFIG}: {line:?}: a test-time line starts with its app, with a program after a colon for a named test line, not {name:?}"
                    );
                };
                let value_words = words(value);
                let times: Vec<Option<Duration>> = value_words
                    .iter()
                    .map(|word| parse_duration(word))
                    .collect();
                match (value_words.as_slice(), times.as_slice()) {
                    ([part, _], [None, Some(time)]) => {
                        own_times.push((lane, program, part.to_string(), *time))
                    }
                    _ => {
                        let limits = match times.as_slice() {
                            [Some(per_test)] => TestLimits {
                                per_test: *per_test,
                                per_step: None,
                                own: Vec::new(),
                            },
                            [Some(per_test), Some(per_step)] => TestLimits {
                                per_test: *per_test,
                                per_step: Some(*per_step),
                                own: Vec::new(),
                            },
                            _ => fail!(
                                "{CONFIG}: {line:?} needs a test line and either the time a test may take with optionally the time a step may take (`test-time mac:ui 10s 4s`), or part of a test's name and the time that test may take (`test-time mac:ui testScroll 20s`)"
                            ),
                        };
                        if test_times.iter().any(|(other, other_program, _)| {
                            *other == lane && *other_program == program
                        }) {
                            fail!("{CONFIG}: test line {name} has two test-time lines");
                        }
                        test_times.push((lane, program, limits));
                    }
                }
            }
            (kind @ ("results" | "built"), _) => {
                let Some(lane) = Lane::parse_in(&apps, name) else {
                    fail!("{CONFIG}: {line:?}: a {kind} line starts with its app, not {name:?}");
                };
                let paths = words(value);
                if paths.is_empty() {
                    fail!("{CONFIG}: the {kind} line for {name} names no folder");
                }
                for path in paths {
                    if path.starts_with('/') || path.split('/').any(|part| part == "..") {
                        fail!(
                            "{CONFIG}: {kind} path {path:?} must be a folder inside the checkout"
                        );
                    }
                    match kind {
                        "results" => results.push((lane, path)),
                        _ => built.push((lane, path)),
                    }
                }
            }
            ("simulator", _) => {
                let Some(lane) = Lane::parse_in(&apps, name) else {
                    fail!("{CONFIG}: {line:?}: a simulator line starts with its app, not {name:?}");
                };
                if !crate::app_platform::of(lane).uses_simulator() {
                    fail!(
                        "{CONFIG}: {line:?}: {name} runs on the {} platform, which uses no simulator",
                        lane.platform().word()
                    );
                }
                if value.is_empty()
                    || value.contains(char::is_whitespace)
                    || !value.starts_with(crate::simulator::DEVICE_TYPE_PREFIX)
                {
                    fail!(
                        "{CONFIG}: {line:?}: a simulator line names its app and one device type id, {}<type>",
                        crate::simulator::DEVICE_TYPE_PREFIX
                    );
                }
                if simulators.iter().any(|(own, _)| *own == lane) {
                    fail!("{CONFIG}: two simulator lines for {name}");
                }
                simulators.push((lane, value.to_string()));
            }
            ("stored", _) => {
                let mut words = value.split_whitespace().map(str::to_string);
                let Some(kind) = words.next() else {
                    fail!(
                        "{CONFIG}: {line:?} needs a step, inputs, outputs, env or deps, and their words"
                    );
                };
                let at = match stored.iter().position(|(step, _)| step == name) {
                    Some(at) => at,
                    None => {
                        stored.push((name.to_string(), crate::step_store::Stored::default()));
                        stored.len() - 1
                    }
                };
                if let Err(why) = stored[at].1.add(&kind, words.collect()) {
                    fail!("{CONFIG}: {line:?} {why}");
                }
            }
            ("limit", _) => {
                let Some(limit) = parse_duration(value) else {
                    fail!("{CONFIG}: {line:?} needs a step and a time like 90s, 30m or 2h");
                };
                if limits.iter().any(|(step, _)| step == name) {
                    fail!("{CONFIG}: step {name} has two limits");
                }
                limits.push((name.to_string(), limit));
            }
            _ => fail!("{CONFIG}: no field in {line:?}"),
        }
    }
    for (name, declared) in stored {
        if let Some(lacks) = declared.lacks() {
            fail!("{CONFIG}: step {name} has `stored` lines but no `stored {name} {lacks}` line");
        }
        match steps.iter_mut().find(|step| step.name == name) {
            Some(step) => step.command = declared.wrap(&step.name, &step.command),
            None => fail!("{CONFIG}: stored lines for step {name}, which {CONFIG} does not name"),
        }
    }
    for (name, limit) in limits {
        match steps.iter_mut().find(|step| step.name == name) {
            Some(step) => step.limit = Some(limit),
            None => fail!("{CONFIG}: limit for step {name}, which {CONFIG} does not name"),
        }
    }
    for name in &here {
        match steps.iter_mut().find(|step| step.name == *name) {
            Some(step) => step.place = Where::Here,
            None => fail!("{CONFIG}: here names step {name}, which {CONFIG} does not name"),
        }
    }
    for step in steps.iter_mut() {
        if let Some((tool, _)) = runs.iter().find(|(_, word)| *word == step.name) {
            step.tool = *tool;
        }
    }
    for picker in pickers.iter_mut() {
        let word = runs_word(picker);
        if let Some((tool, _)) = runs.iter().find(|(_, named)| *named == word) {
            picker.tool = *tool;
        }
    }
    for (_, word) in &runs {
        let known = steps.iter().any(|step| step.name == *word)
            || pickers.iter().any(|picker| runs_word(picker) == *word);
        if !known {
            fail!(
                "{CONFIG}: a runs line names {word}, which is no step, test line or shots line of {CONFIG}"
            );
        }
    }
    for name in &ci_only {
        match steps.iter_mut().find(|step| step.name == *name) {
            Some(step) => step.ci_only = true,
            None => fail!("{CONFIG}: ci-only names step {name}, which {CONFIG} does not name"),
        }
    }
    for (lane, program) in windowed {
        named_picker(&mut pickers, "opens-windows", lane, program.as_deref())?.opens_windows = true;
    }
    for (lane, program) in unsimulated {
        if !simulators.iter().any(|(own, _)| *own == lane) {
            let named = lane_and_program_word(lane, program.as_deref());
            fail!(
                "{CONFIG}: no-simulator names {named}, whose app has no `simulator` line, so its runs take no device already"
            );
        }
        named_picker(&mut pickers, "no-simulator", lane, program.as_deref())?.no_simulator = true;
    }
    for (lane, program, part, time) in own_times {
        let named = lane_and_program_word(lane, program.as_deref());
        match test_times
            .iter_mut()
            .find(|(other, other_program, _)| *other == lane && *other_program == program)
        {
            Some((_, _, limits)) => limits.own.push((part, time)),
            None => fail!(
                "{CONFIG}: test-time names a test of {named}, which has no `test-time {named}` line with the time a test of it may take"
            ),
        }
    }
    for (lane, program, limits) in test_times {
        named_picker(&mut pickers, "test-time", lane, program.as_deref())?.limits = Some(limits);
    }
    for step in rules
        .iter()
        .flat_map(|rule| rule.steps.iter())
        .chain(needs.iter().flat_map(|needs| needs.steps.iter()))
    {
        let Some(known) = steps.iter().find(|known| known.name == *step) else {
            fail!("{CONFIG}: a rule names step {step}, which {CONFIG} does not name");
        };
        if known.ci_only {
            fail!(
                "{CONFIG}: a rule names step {step}, which a ci-only line names, so no app build may run it"
            );
        }
    }
    for Needs {
        lane,
        program,
        steps: named,
    } in &needs
    {
        let word = lane_and_program_word(*lane, program.as_deref());
        for name in named {
            if steps
                .iter()
                .any(|step| step.name == *name && step.lane != *lane)
            {
                fail!(
                    "{CONFIG}: the needs line for {word} names step {name}, which is in the other lane"
                );
            }
        }
        if program.is_some()
            && !pickers
                .iter()
                .any(|picker| picker.is(*lane, PickKind::Class, program.as_deref()))
        {
            fail!("{CONFIG}: a needs line for {word}, which has no `test {word}` line");
        }
    }
    for source in &sources {
        if let Some(program) = &source.program
            && !pickers
                .iter()
                .any(|picker| picker.is(source.lane, PickKind::Class, Some(program)))
        {
            let named = lane_and_program_word(source.lane, Some(program));
            fail!("{CONFIG}: sources for {named}, which has no `test {named}` line");
        }
    }
    for picker in &pickers {
        let lane = picker.lane;
        if crate::app_platform::of(lane).uses_simulator()
            && !simulators.iter().any(|(own, _)| *own == lane)
        {
            fail!(
                "{CONFIG}: {} has a {} line and no `simulator {} <device type id>` line to name the simulator device its runs use",
                lane.word(),
                picker.kind.line(),
                lane.word()
            );
        }
    }
    let installs = installs
        .into_iter()
        .map(TestAppLines::whole)
        .collect::<Result<Vec<_>>>()?;
    let mut mentioned: Vec<Lane> = steps.iter().map(|step| step.lane).collect();
    mentioned.extend(pickers.iter().map(|picker| picker.lane));
    mentioned.extend(results.iter().map(|(lane, _)| *lane));
    mentioned.extend(built.iter().map(|(lane, _)| *lane));
    mentioned.extend(needs.iter().map(|needs| needs.lane));
    mentioned.extend(sources.iter().map(|source| source.lane));
    mentioned.extend(installs.iter().map(|install| install.lane));
    mentioned.extend(simulators.iter().map(|(lane, _)| *lane));
    lanes.extend(mentioned);
    lanes.sort();
    lanes.dedup();
    Ok(Config {
        lanes,
        test_apps: installs,
        steps,
        pickers,
        shared_shot_display,
        results,
        built,
        rules,
        needs,
        tests,
        sources,
        simulators,
    })
}

/// Runs git in <top>, failing with what it said.
pub fn run_git(top: &Path, args: &[&str]) -> Result<String> {
    git_args(top, None, args, |mut command, what| {
        Ok(git_text(&mut command, what)?)
    })
}

/// Runs git in the tree <top>, with the index file <index> when given.
pub fn git_in(top: &Path, index: Option<&str>, args: &[&str]) -> Result<String> {
    git_args(top, index, args, |mut command, what| {
        Ok(git_text(&mut command, what)?)
    })
}

fn git_args(
    top: &Path,
    index: Option<&str>,
    args: &[&str],
    run: impl FnOnce(Command, &str) -> Result<String>,
) -> Result<String> {
    let mut command = git(top);
    command.args(args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    run(command, &format!("git {}", args.join(" ")))
}

/// The full id of the commit <rev> names in the repository at <top>.
pub fn resolve(top: &Path, rev: &str) -> Result<String> {
    resolve_with(rev, |args| run_git(top, args))
}

fn resolve_with(rev: &str, git: impl FnOnce(&[&str]) -> Result<String>) -> Result<String> {
    Ok(
        git(&["rev-parse", "--verify", &format!("{rev}^{{commit}}")])?
            .trim()
            .to_string(),
    )
}

/// Checks <commit> out in the job worktree <top> over whatever the steps of
/// an earlier build left there, and deletes the files git neither tracks nor
/// ignores. A switch cut short leaves the worktree half switched, which the
/// next build's switch or claim (remote.rs `claim_script`) replaces whole.
pub fn switch_to(top: &Path, commit: &str) -> Result<()> {
    run_git(top, &["checkout", "-q", "--detach", "--force", commit])?;
    run_git(top, &["clean", "-q", "-f", "-d"]).map(|_| ())
}

/// A commit a tree was switched to, and the `.app-build` it holds.
pub struct CheckedOut {
    pub sha: String,
    pub config: Config,
}

/// The process that runs <command> in the checkout <top>.
fn start_of(top: &Path, command: &[String]) -> Result<Command> {
    let Some((program, args)) = command.split_first() else {
        fail!("{CONFIG}: a command names no program");
    };
    let path = if program.contains('/') {
        top.join(program)
    } else {
        PathBuf::from(program)
    };
    let mut start = Command::new(path);
    start.args(args).current_dir(top);
    Ok(start)
}

/// Runs <command> in the checkout <top>, in a process group of its own, with
/// the <variables> (`NAME`, value) in its environment.
pub fn run_command_with(
    top: &Path,
    command: &[String],
    variables: &[(&'static str, String)],
) -> Result<Within> {
    let mut start = start_of(top, command)?;
    start.envs(variables.iter().map(|(name, value)| (*name, value)));
    crate::group_run::run_in_group_keeping(start, &command[0], None, Keep::default())
}

/// `run_command_with`, passing the command's output on as it arrives and keeping
/// what <keep> asks for, with <xcode_settings> as the file Xcode reads its
/// settings from (xcode_cache.rs), and with the <variables> (`NAME`, value) in its
/// environment. The command runs under the `builds programs hold` of the
/// folder <programs>, whose process the job's environment marks
/// (programs.rs).
#[allow(clippy::too_many_arguments)]
pub fn run_command_keeping(
    top: &Path,
    command: &[String],
    limit: Option<Duration>,
    keep: Keep,
    xcode_settings: &Path,
    variables: &[(&'static str, String)],
    programs: &Path,
) -> Result<Within> {
    let held = crate::programs::held_by(&programs.to_string_lossy(), command);
    let mut start = start_of(top, &held)?;
    start.env(crate::xcode_cache::ENV, xcode_settings);
    start.envs(variables.iter().map(|(name, value)| (*name, value)));
    crate::group_run::run_in_group_keeping(start, &command[0], limit, keep)
}

#[cfg(test)]
#[path = "app_config_tests.rs"]
mod tests;
