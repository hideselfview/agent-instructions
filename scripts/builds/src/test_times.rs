//! How well a run of tests ran: each test's time, the steps inside it, and
//! the waits that stalled it, read from the lines a test step prints.
//!
//! xcodebuild prints, for each XCTest test, `Test Case '-[Class test]'
//! started.`, then a line `t =    34.10s <activity>` as each activity of the
//! test starts (`t` is seconds since the test started), then `Test Case
//! '-[Class test]' passed (45.321 seconds).` An activity lasts until the next
//! line's `t`, or until the test ends. A newer xcodebuild adds `on '<runner>'`
//! after `passed` or `failed`. Swift Testing prints `✔ Test "name" passed
//! after 0.054 seconds.` for each test and `✔ Suite Name passed after 2.4
//! seconds.` for each suite, with `✘` and `failed` for one that failed, and
//! no steps. `TestTimes` reads these lines as they pass
//! through (app_build.rs), and a repo's `test-time` line sets the limits a
//! test and a step of it must stay under (app_config.rs `TestLimits`).
//!
//! A wait for an app to idle or for an event is a stall when it lasts
//! `STALL_SECONDS` or more, in a test that passed as in one that failed: the
//! app answered late, or never sent what the test waited for and the wait
//! ran to its own timeout.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::app_config::{TestLimits, show_duration};
use crate::fail::{Context, Result};
use crate::group_run::EachLine;

/// How long an idle wait or an event wait may last before the run reports it.
pub const STALL_SECONDS: f64 = 3.0;

/// How far past its limit a test that has not ended runs before the run is
/// stopped: the time xcodebuild may take to print the line that ends a test
/// that is within its limit, which `breaches` then reads.
pub const OVERRUN_MARGIN: Duration = Duration::from_secs(30);

/// How many of the slowest tests and steps a report lists.
const LISTED: usize = 5;

/// One activity of a test and how long it lasted.
#[derive(Clone, Debug, PartialEq)]
pub struct StepTime {
    pub activity: String,
    pub seconds: f64,
}

/// What a run's output says of the activities inside a test.
#[derive(Clone, Debug, PartialEq)]
pub enum Steps {
    /// The kind of run prints none (Swift Testing, nextest, a JUnit report),
    /// so a limit on a step has nothing to check.
    NotReported,
    /// The run prints them, and the test's start line was not read.
    Missing,
    Read(Vec<StepTime>),
}

impl Steps {
    /// The activities read, none for a test that has none to read.
    pub fn read(&self) -> &[StepTime] {
        match self {
            Steps::Read(steps) => steps,
            Steps::NotReported | Steps::Missing => &[],
        }
    }
}

/// One test of a run.
#[derive(Clone, Debug, PartialEq)]
pub struct TestTime {
    /// The class and the test, as the run printed them (`Class test`).
    pub name: String,
    pub seconds: f64,
    pub passed: bool,
    /// True for a Swift Testing suite, whose time is its tests' together: a
    /// suite has the limit of a test only when a `test-time` line names it.
    pub is_suite: bool,
    pub steps: Steps,
}

impl TestTime {
    /// The name as a report says it: a suite's with `suite` before it.
    fn label(&self) -> String {
        if self.is_suite {
            format!("suite {}", self.name)
        } else {
            self.name.clone()
        }
    }

    /// The activity that lasted longest.
    fn slowest_step(&self) -> Option<&StepTime> {
        self.steps
            .read()
            .iter()
            .max_by(|a, b| a.seconds.total_cmp(&b.seconds))
    }
}

/// The test that has started and not ended.
struct Running {
    name: String,
    /// When this process read the start line.
    started: std::time::Instant,
    /// Each activity's start, in seconds since the test started.
    activities: Vec<(f64, String)>,
}

#[derive(Default)]
struct Read {
    running: Option<Running>,
    tests: Vec<TestTime>,
    /// The lines that end a Swift Testing test with a time that is no number.
    unread: Vec<String>,
}

/// Reads the lines of a test step, from both streams. Clones share what they
/// read.
#[derive(Clone, Default)]
pub struct TestTimes(Arc<Mutex<Read>>);

impl TestTimes {
    /// Reads one line, without its newline.
    pub fn line(&self, text: &str) {
        self.line_at(text, std::time::Instant::now());
    }

    /// `line`, with <now> the time the line came.
    fn line_at(&self, text: &str, now: std::time::Instant) {
        let mut read = self.0.lock().expect("no panic holding it");
        let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{200b}');
        match swift_testing_end(text) {
            Ok(Some(ended)) => {
                read.tests.push(ended);
                return;
            }
            Ok(None) => {}
            Err(why) => {
                read.unread.push(why);
                return;
            }
        }
        if let Some(rest) = test_case(text) {
            match rest {
                CaseLine::Started(name) => {
                    read.running = Some(Running {
                        name,
                        started: now,
                        activities: Vec::new(),
                    });
                }
                CaseLine::Ended {
                    name,
                    passed,
                    seconds,
                } => {
                    let running = read.running.take().filter(|running| running.name == name);
                    let activities = running.map(|running| running.activities);
                    read.tests.push(TestTime {
                        name,
                        seconds,
                        passed,
                        is_suite: false,
                        steps: activities.map_or(Steps::Missing, |activities| {
                            Steps::Read(durations(activities, seconds))
                        }),
                    });
                }
            }
        } else if let Some((at, activity)) = activity(text)
            && let Some(running) = &mut read.running
        {
            running.activities.push((at, activity));
        }
    }

    /// The reader a run gives each line of the step's output to.
    pub fn each_line(&self) -> EachLine {
        let read = self.clone();
        Arc::new(move |text: &str| read.line(text))
    }

    /// Why each line that ends a test could not be read, in the order they
    /// came.
    pub fn unread(&self) -> Vec<String> {
        self.0.lock().expect("no panic holding it").unread.clone()
    }

    /// The test that began and has not ended, when it has run past its limit
    /// by `OVERRUN_MARGIN`: a test that waits on something that never comes
    /// prints nothing more, and the run's own limit on quiet is longer than
    /// the time any test of the line may take. Only the run's output tells
    /// when a test began, so a kind of run that prints no start line (Swift
    /// Testing, nextest, a JUnit report) is never named here.
    pub fn overrun(&self, limits: &TestLimits) -> Option<String> {
        self.overrun_at(limits, std::time::Instant::now())
    }

    /// `overrun` as of <now>.
    fn overrun_at(&self, limits: &TestLimits, now: std::time::Instant) -> Option<String> {
        let read = self.0.lock().expect("no panic holding it");
        let running = read.running.as_ref()?;
        let limit = limits.for_test(&running.name);
        let ran = now.saturating_duration_since(running.started);
        (ran > limit + OVERRUN_MARGIN).then(|| {
            format!(
                "{} began {:.0} s ago and has not ended, past the limit of {} a test",
                running.name,
                ran.as_secs_f64(),
                show_duration(limit)
            )
        })
    }

    /// The tests the step ran, in the order they ended.
    pub fn tests(&self) -> Vec<TestTime> {
        self.0.lock().expect("no panic holding it").tests.clone()
    }
}

/// The tests that the JUnit reports in <folder> (Gradle's `test-results`)
/// name, from the reports a step wrote at or after <since> (seconds since
/// 1970): an older report is an earlier run's. A test has no steps. A folder
/// that does not exist has no reports.
pub fn junit_tests(folder: &Path, since: i64) -> Result<Vec<TestTime>> {
    let mut tests = Vec::new();
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(tests),
        Err(error) => {
            return Err(error).context(|| format!("listing {}", folder.display()));
        }
    };
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", folder.display()))?
            .path();
        if path.is_dir() {
            tests.extend(junit_tests(&path, since)?);
            continue;
        }
        if path.extension().is_none_or(|extension| extension != "xml") {
            continue;
        }
        let written = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .context(|| format!("reading the time of {}", path.display()))?
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since_epoch| since_epoch.as_secs() as i64);
        if written < since {
            continue;
        }
        let text =
            std::fs::read_to_string(&path).context(|| format!("reading {}", path.display()))?;
        tests.extend(
            junit_cases(&text).context(|| format!("reading the tests in {}", path.display()))?,
        );
    }
    tests.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(tests)
}

/// The `<testcase>` elements of the JUnit report <text>.
pub fn junit_cases(text: &str) -> Result<Vec<TestTime>> {
    let mut cases = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("<testcase ") {
        rest = &rest[at + "<testcase ".len()..];
        let Some(end) = rest.find('>') else { break };
        let (attributes, after) = rest.split_at(end);
        let Some(name) = attribute(attributes, "name") else {
            crate::fail!("a testcase has no name: <testcase {attributes}");
        };
        let Some(time) = attribute(attributes, "time") else {
            crate::fail!("the testcase {name} has no time");
        };
        let seconds: f64 = time
            .parse()
            .context(|| format!("the time {time:?} of the testcase {name}"))?;
        let name = match attribute(attributes, "classname") {
            Some(class) => format!("{class} {name}"),
            None => name,
        };
        // A self-closing element has no failure inside it.
        let body = if attributes.ends_with('/') {
            ""
        } else {
            after.split("</testcase>").next().unwrap_or("")
        };
        cases.push(TestTime {
            name,
            seconds,
            passed: !body.contains("<failure") && !body.contains("<error"),
            is_suite: false,
            steps: Steps::NotReported,
        });
    }
    Ok(cases)
}

/// The value of <name> in the attributes <text> of an element.
fn attribute(text: &str, name: &str) -> Option<String> {
    let start = text.find(&format!("{name}=\""))? + name.len() + 2;
    let value = &text[start..];
    Some(value[..value.find('"')?].to_string())
}

/// What a `Test Case` line says.
enum CaseLine {
    Started(String),
    Ended {
        name: String,
        passed: bool,
        seconds: f64,
    },
}

/// <text> as a `Test Case '<name>' ...` line; the name is the class and the
/// test without the `-[` and `]` around them.
fn test_case(text: &str) -> Option<CaseLine> {
    let rest = text
        .strip_prefix("Test Case '")
        .or_else(|| text.strip_prefix("Test case '"))?;
    let (name, after) = rest.split_once('\'')?;
    let name = name
        .strip_prefix("-[")
        .and_then(|name| name.strip_suffix(']'))
        .unwrap_or(name)
        .to_string();
    let after = after.trim();
    if after.starts_with("started") {
        return Some(CaseLine::Started(name));
    }
    let passed = if after.starts_with("passed") {
        true
    } else if after.starts_with("failed") {
        false
    } else {
        return None;
    };
    let (_, timed) = after.rsplit_once('(')?;
    let seconds = timed.strip_suffix(" seconds).")?.trim().parse().ok()?;
    Some(CaseLine::Ended {
        name,
        passed,
        seconds,
    })
}

/// <text> as a line of Swift Testing's output that ends a test or a suite:
/// `✔ Test "name" passed after 0.054 seconds.`, `✔ Suite Name passed after
/// 2.4 seconds.`, or `✘ Test "name" failed after 0.2 seconds with 1 issue.`.
/// A parameterized test ends with one line for all its cases (`with 3 test
/// cases passed after ...`), which is the line read; the lines of its cases
/// (`Test case passing ...`) and of the whole run (`Test run with ...`) are
/// not. Swift Testing prints no steps.
fn swift_testing_end(text: &str) -> std::result::Result<Option<TestTime>, String> {
    let (passed, rest) = if let Some(rest) = text.strip_prefix('✔') {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix('✘') {
        (false, rest)
    } else {
        return Ok(None);
    };
    let rest = rest.trim_start();
    let (is_suite, rest) = match rest.strip_prefix("Suite ") {
        Some(rest) => (true, rest),
        None => match rest.strip_prefix("Test ") {
            Some(rest) => (false, rest),
            None => return Ok(None),
        },
    };
    let word = if passed {
        " passed after "
    } else {
        " failed after "
    };
    let Some((name, timed)) = rest.rsplit_once(word) else {
        return Ok(None);
    };
    let name = match name.rfind(" with ") {
        Some(at) if name[at..].ends_with(" test cases") => &name[..at],
        _ => name,
    };
    // A test is a quoted display name or a function (`name()`); a suite is
    // either too, or a bare type name.
    let quoted = name.len() >= 2 && name.starts_with('"') && name.ends_with('"');
    if !(quoted || is_suite || name.ends_with(')')) {
        return Ok(None);
    }
    let name = if quoted {
        &name[1..name.len() - 1]
    } else {
        name
    };
    let time = timed
        .split_once(" seconds")
        .map_or(timed, |(time, _)| time)
        .trim();
    let Ok(seconds) = time.parse() else {
        return Err(format!(
            "the line {text:?} ends a test with the time {time:?}, which is no number of seconds"
        ));
    };
    Ok(Some(TestTime {
        name: name.to_string(),
        seconds,
        passed,
        is_suite,
        steps: Steps::NotReported,
    }))
}

/// <text> as an activity line, `t =    34.10s <activity>`: when it started
/// and what it is.
fn activity(text: &str) -> Option<(f64, String)> {
    let rest = text.strip_prefix("t =")?.trim_start();
    let (at, activity) = rest.split_once("s ")?;
    Some((at.trim().parse().ok()?, activity.trim().to_string()))
}

/// How long each of <activities> lasted in a test of <total> seconds.
fn durations(activities: Vec<(f64, String)>, total: f64) -> Vec<StepTime> {
    let ends: Vec<f64> = activities
        .iter()
        .skip(1)
        .map(|(at, _)| *at)
        .chain(std::iter::once(total))
        .collect();
    activities
        .into_iter()
        .zip(ends)
        .map(|((at, activity), end)| StepTime {
            activity,
            seconds: (end - at).max(0.0),
        })
        .collect()
}

/// Whether <activity> is a wait for an app to idle or for an event.
fn is_stalling_kind(activity: &str) -> bool {
    let lower = activity.to_lowercase();
    lower.starts_with("wait") && (lower.contains("idle") || lower.contains("event"))
}

/// A line of nextest's output that ends a test: `PASS [   1.810s] (137/137)
/// crate::bin/crate a::b`, or the same with `FAIL`, `TIMEOUT`, `SIGSEGV` or
/// `SIGABRT` for a test that did not pass.
pub struct NextestEnd<'a> {
    pub passed: bool,
    /// The text between the brackets: the test's time, `1.810s`.
    pub time: &'a str,
    /// The line's last word.
    pub name: &'a str,
}

/// The test <line> ends, when it is a nextest line that ends one. A line
/// that reports no end (`SLOW [> 60.000s]`, `START`) is none.
pub fn nextest_end(line: &str) -> Option<NextestEnd<'_>> {
    let line = line.trim();
    let (word, rest) = line.split_once(" [")?;
    let passed = match word {
        "PASS" => true,
        "FAIL" | "TIMEOUT" | "SIGSEGV" | "SIGABRT" => false,
        _ => return None,
    };
    let (time, after) = rest.split_once(']')?;
    Some(NextestEnd {
        passed,
        time: time.trim(),
        name: after.split_whitespace().last()?,
    })
}

/// The test a line of nextest's output ends, with its time; None for a line
/// that ends no test. nextest prints no steps. A line that ends a test with
/// a time that is no number is an error.
pub fn nextest_line(line: &str) -> Result<Option<TestTime>> {
    let Some(end) = nextest_end(line) else {
        return Ok(None);
    };
    let seconds = end
        .time
        .strip_suffix('s')
        .and_then(|time| time.trim().parse().ok());
    let Some(seconds) = seconds else {
        crate::fail!(
            "nextest's line {:?} ends a test with the time {:?}, which is no number of seconds",
            line.trim(),
            end.time
        );
    };
    Ok(Some(TestTime {
        name: end.name.to_string(),
        seconds,
        passed: end.passed,
        is_suite: false,
        steps: Steps::NotReported,
    }))
}

/// The lines that rank the slowest of <tests>, each named a <word>.
fn slowest(word: &str, mut tests: Vec<&TestTime>) -> Vec<String> {
    tests.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
    tests
        .iter()
        .take(LISTED)
        .enumerate()
        .map(|(rank, test)| {
            format!(
                "slowest {word} {}: {:.1} s {}{}",
                rank + 1,
                test.seconds,
                test.name,
                if test.passed { "" } else { " (failed)" }
            )
        })
        .collect()
}

/// What <tests> say of how the run went, one line each: the totals, the
/// slowest tests and steps ranked, each test whose steps were not read, and
/// each stall.
pub fn report(tests: &[TestTime]) -> Vec<String> {
    if tests.is_empty() {
        return Vec::new();
    }
    let (suites, tests): (Vec<&TestTime>, Vec<&TestTime>) =
        tests.iter().partition(|test| test.is_suite);
    if tests.is_empty() {
        return Vec::new();
    }
    let total: f64 = tests.iter().map(|test| test.seconds).sum();
    let mut lines = vec![format!("{} tests ran in {total:.1} s in all", tests.len())];
    lines.extend(slowest("test", tests.clone()));
    lines.extend(slowest("suite", suites));
    let mut steps: Vec<(&TestTime, &StepTime)> = tests
        .iter()
        .flat_map(|test| test.steps.read().iter().map(move |step| (*test, step)))
        .collect();
    steps.sort_by(|a, b| b.1.seconds.total_cmp(&a.1.seconds));
    for (rank, (test, step)) in steps.iter().take(LISTED).enumerate() {
        lines.push(format!(
            "slowest step {}: {:.1} s {}: {}",
            rank + 1,
            step.seconds,
            test.name,
            step.activity
        ));
    }
    for test in tests {
        if test.steps == Steps::Missing {
            lines.push(format!(
                "{} has no step times: its start line was not read",
                test.name
            ));
        }
        for step in test
            .steps
            .read()
            .iter()
            .filter(|step| is_stalling_kind(&step.activity) && step.seconds >= STALL_SECONDS)
        {
            lines.push(format!(
                "stall: {} waited {:.1} s in {:?}, {} seconds or more",
                test.name, step.seconds, step.activity, STALL_SECONDS
            ));
        }
    }
    lines
}

/// How <tests> go past <limits>, one line each: a test over the limit of a
/// test names its slowest step, and a step over the limit of a step names its
/// test.
pub fn breaches(tests: &[TestTime], limits: &TestLimits) -> Vec<String> {
    let seconds = |limit: Duration| limit.as_secs_f64();
    let mut lines = Vec::new();
    for test in tests {
        // A suite takes its tests' times together, so only a limit that names
        // it applies.
        let per_test = if test.is_suite {
            let Some(own) = limits.own_for(&test.name) else {
                continue;
            };
            own
        } else {
            limits.for_test(&test.name)
        };
        if test.seconds > seconds(per_test) {
            let slowest = test.slowest_step().map_or(String::new(), |step| {
                format!(
                    "; its slowest step was {:?}, {:.1} s",
                    step.activity, step.seconds
                )
            });
            lines.push(format!(
                "{} took {:.1} s, past the limit of {} a test{slowest}",
                test.label(),
                test.seconds,
                show_duration(per_test)
            ));
        }
        if let Some(per_step) = limits.per_step {
            let steps = match &test.steps {
                Steps::NotReported => continue,
                Steps::Missing => {
                    lines.push(format!(
                        "{} has no step times in the run's output, so the limit of {} a step could not be checked",
                        test.name,
                        show_duration(per_step)
                    ));
                    continue;
                }
                Steps::Read(steps) => steps,
            };
            for step in steps.iter().filter(|step| step.seconds > seconds(per_step)) {
                lines.push(format!(
                    "{} step {:?} took {:.1} s, past the limit of {} a step",
                    test.name,
                    step.activity,
                    step.seconds,
                    show_duration(per_step)
                ));
            }
        }
    }
    lines
}

#[cfg(test)]
#[path = "test_times_tests.rs"]
mod tests;
