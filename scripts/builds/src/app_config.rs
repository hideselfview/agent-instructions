//! A repo's `.app-build`: what only the repo knows about its apps, one field
//! per line. builds runs no app build now: Bazel builds and tests the apps
//! (`builds bazel`). The file stays a checked whole, so builds refuses one with
//! a malformed line, and its lines are read by:
//!
//!   - landing's coverage check (app_landing.rs, derive.rs), which reads the
//!     `step`, `on`, `needs-tests` and `sources` lines to tell which lanes and
//!     test classes a branch's paths need of the app builds that ran it;
//!   - the shots commands and `builds simulator run`, which read the `app`
//!     lines (`boards::app_build`, shots_declared.rs) and the `simulator`
//!     lines (simulator_run.rs), while the shots checker reads the lines whose
//!     keyword starts with `shots-` itself (scripts/shots/src/settings.rs),
//!     which this parser skips.
//!
//! The other lines (`build`, `bundle`, `test`, `shots`, `limit`, `test-time`,
//! `results`, `built`, `here`, `opens-windows`, `no-simulator`, `ci-only`,
//! `needs`, `runs`) told the removed app builds how to build, test and place
//! each step; builds still checks them until the repos drop them. A line starting with `#` is a
//! comment.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use boards::app_build::Apps;
use boards::{git, git_text};

pub const CONFIG: &str = ".app-build";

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
    /// The `.app-build` line that runs it.
    pub fn line(self) -> &'static str {
        match self {
            PickKind::Class => "test",
            PickKind::Shots => "shots",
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
    /// step of a test may take.
    pub limits: Option<TestLimits>,
    /// The build tool its runs run, from the `runs` line that names the line;
    /// `Tool::Script` when none does (`Tool`).
    pub tool: Tool,
}

/// The time a test may take and the time a step of it may take, from a
/// `test-time <app>[:<program>] <test> [<step>]` line (`60s`, `10s`, `4s`):
/// a test or a step that took longer failed the step that ran it.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct TestLimits {
    pub per_test: Duration,
    pub per_step: Option<Duration>,
    /// The time a named test may take in place of `per_test`, from a
    /// `test-time <app>[:<program>] <part of the test's name> <time>` line.
    pub own: Vec<(String, Duration)>,
}

impl TestLimits {}

impl Picker {
    /// Is it the <lane>'s line of <kind> for <program> (None: the lane's
    /// default line)?
    pub fn is(&self, lane: Lane, kind: PickKind, program: Option<&str>) -> bool {
        self.lane == lane && self.kind == kind && self.program.as_deref() == program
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

/// What a step that ran tests gave for reading how well they ran.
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

impl Step {}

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

impl Scenes {}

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

/// The full id of <git_ref> and the repo's `.app-build` at it, read without
/// touching a tree, with the folder of the repo's checkout they were read
/// from.
pub fn commit_and_config(
    places: &crate::places::Places,
    repo: &str,
    git_ref: &str,
) -> Result<(PathBuf, String, Config)> {
    let top = crate::checkout::fetched_local_source(places, repo)?;
    let commit = resolve(&top, git_ref)?;
    let config = config_in(&top, &commit)?;
    Ok((top, commit, config))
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
        if !steps.iter().any(|step| step.name == *name) {
            fail!("{CONFIG}: here names step {name}, which {CONFIG} does not name");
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

#[cfg(test)]
#[path = "app_config_tests.rs"]
mod tests;
