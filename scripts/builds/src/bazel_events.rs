//! What Bazel's event file of an invocation says of it so far (bazel.rs
//! gives each invocation `--build_event_json_file`): Bazel writes one JSON
//! event per line as the build goes, and the dashboard reads the file of each
//! running invocation (daemon/actions.rs).
//!
//! The file names the top-level targets as Bazel configures and completes
//! them, each failed action, and each test's summary. It counts the actions
//! only in the text of Bazel's progress lines, `[771 / 1,391] Compiling ...`,
//! which Bazel adds to the file with its other events: while no other event
//! comes, as when one action runs alone, the count stays at its last value.
//! The same line says how many actions wait for the scheduler: its `(N
//! actions, M running)` counts the started actions and those that run, and
//! the rest wait; the event file has no event for an action's scheduling.
//! It says how many actions ran remotely and how many the cache answered only
//! in its last event (`buildMetrics`), after which builds deletes the file,
//! so the dashboard shows neither; nor does it time a target or an action
//! while it runs. The targets configured and not yet done are those the run
//! still builds or tests.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fail;
use crate::fail::Result;

/// What an invocation's event file says of it so far.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    /// The top-level targets Bazel configured, those done, and those of
    /// them that failed. A target is done when Bazel completes it, and a
    /// test target when its test's summary comes.
    pub targets: usize,
    pub targets_done: usize,
    pub targets_failed: usize,
    /// The top-level targets configured and not yet done, in the order
    /// Bazel configured them.
    pub open: Vec<String>,
    /// The actions done and of how many, as Bazel's last progress line
    /// counts them; None before its first.
    pub actions: Option<(u64, u64)>,
    /// How many of the actions that Bazel's last progress line counts as
    /// started wait for the scheduler rather than run: the line's
    /// `(N actions, M running)` gives N - M, and a line with no such count
    /// that starts its action with `[Sched]` gives 1. 0 before the first line.
    pub waiting: u64,
    /// How many of those actions run: the line's M of `(N actions, M running)`,
    /// and for a line with no such count, 0 when it starts its action with
    /// `[Sched]` and 1 otherwise, since the line then shows one action that
    /// runs alone. 0 before the first line.
    pub running: u64,
    /// Each failed action and test: its label and what failed.
    pub failures: Vec<String>,
}

impl Progress {
    /// Counts <target> done, and failed when <failed>, unless it was done
    /// already, as a test target that failed to build is before its summary.
    fn done(&mut self, target: &str, failed: bool) {
        let before = self.open.len();
        self.open.retain(|open| open != target);
        if self.open.len() < before {
            self.targets_done += 1;
            self.targets_failed += usize::from(failed);
        }
    }
}

/// What the event file at <path> says so far; None when Bazel has written
/// none yet.
pub fn read(path: &Path) -> Result<Option<Progress>> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text).map(Some),
        Err(error) if crate::fail::gone(&error) => Ok(None),
        Err(error) => fail!("reading {}: {error}", path.display()),
    }
}

/// Reads the events of <text>. A last line with no newline is one Bazel is
/// still writing, which the next read takes.
pub fn parse(text: &str) -> Result<Progress> {
    let mut progress = Progress::default();
    let whole = match text.rfind('\n') {
        Some(end) => &text[..=end],
        None => "",
    };
    let mut progress_text = String::new();
    for (at, line) in whole.lines().enumerate() {
        let event: Value = match serde_json::from_str(line) {
            Ok(event) => event,
            Err(error) => fail!("Bazel's event {} is not JSON: {error}", at + 1),
        };
        let id = &event["id"];
        if let Some(target) = id.get("targetConfigured") {
            progress.targets += 1;
            progress.open.push(label(target).to_string());
        } else if let Some(target) = id.get("targetCompleted") {
            if event["completed"]["success"] != Value::Bool(true) {
                progress.done(label(target), true);
                if event.get("aborted").is_some() {
                    progress
                        .failures
                        .push(format!("{}: aborted", label(target)));
                }
            } else if !has_test_summary(&event) {
                progress.done(label(target), false);
            }
        } else if let Some(action) = id.get("actionCompleted") {
            if event["action"]["success"] != Value::Bool(true) {
                let what = event["action"]["failureDetail"]["message"]
                    .as_str()
                    .unwrap_or("failed");
                progress.failures.push(format!("{}: {what}", label(action)));
            }
        } else if let Some(test) = id.get("testSummary") {
            let status = event["testSummary"]["overallStatus"]
                .as_str()
                .unwrap_or("NO_STATUS");
            let failed = !matches!(status, "PASSED" | "FLAKY");
            progress.done(label(test), failed);
            if failed {
                progress
                    .failures
                    .push(format!("{}: test {status}", label(test)));
            }
        } else if id.get("progress").is_some()
            && let Some(stderr) = event["progress"]["stderr"].as_str()
        {
            progress_text.push_str(stderr);
        }
    }
    let plain = without_escapes(&progress_text);
    if let Some(line) = plain
        .split(['\n', '\r'])
        .rev()
        .find(|line| counts(line).is_some())
    {
        progress.actions = counts(line);
        progress.waiting = waiting(line);
        progress.running = running(line);
    }
    Ok(progress)
}
/// Where the file at <path>, a finished invocation's event file, says each
/// test it ran keeps its outputs, relative to Bazel's output path: the
/// label's `testlogs` folder in the configuration it ran in. A test's
/// undeclared outputs are in its `test.outputs` folder.
pub fn test_folders(path: &Path) -> Result<Vec<(String, PathBuf)>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => fail!("reading {}: {error}", path.display()),
    };
    test_folders_in(&text)
}

fn test_folders_in(text: &str) -> Result<Vec<(String, PathBuf)>> {
    let mut configurations = std::collections::BTreeMap::new();
    let mut tests = Vec::new();
    for (at, line) in text.lines().enumerate() {
        let event: Value = match serde_json::from_str(line) {
            Ok(event) => event,
            Err(error) => fail!("Bazel's event {} is not JSON: {error}", at + 1),
        };
        let id = &event["id"];
        if let Some(configuration) = id.get("configuration") {
            if let Some(mnemonic) = event["configuration"]["mnemonic"].as_str() {
                configurations.insert(configuration["id"].to_string(), mnemonic.to_string());
            }
        } else if let Some(test) = id.get("testResult") {
            tests.push((
                label(test).to_string(),
                test["configuration"]["id"].to_string(),
            ));
        }
    }
    tests.sort();
    tests.dedup();
    tests
        .into_iter()
        .map(|(label, configuration)| {
            let Some(mnemonic) = configurations.get(&configuration) else {
                fail!("Bazel's events name no configuration of {label}");
            };
            let Some((package, name)) = label
                .strip_prefix("//")
                .and_then(|label| label.split_once(':'))
            else {
                fail!("{label} is no label of the main repository");
            };
            let folder = [mnemonic.as_str(), "testlogs", package, name]
                .into_iter()
                .collect();
            Ok((label, folder))
        })
        .collect()
}

/// Whether <event>, a target's completion, announces its test's summary, so
/// the target is done only when the summary comes.
fn has_test_summary(event: &Value) -> bool {
    event["children"].as_array().is_some_and(|children| {
        children
            .iter()
            .any(|child| child.get("testSummary").is_some())
    })
}

/// The label an event's id names.
fn label(id: &Value) -> &str {
    id["label"].as_str().unwrap_or("a target")
}

/// How many actions wait for the scheduler by the progress line <line>, as
/// `[4 / 9] Executing genrule //:a; 11s ... (5 actions, 1 running)`: the 5
/// actions Bazel counts as started less the 1 that runs, 4. A line that
/// counts no actions shows one action, which waits when the line says
/// `[Sched]`.
fn waiting(line: &str) -> u64 {
    match action_counts(line) {
        Some((started, running)) => started.saturating_sub(running),
        None => u64::from(line.contains("[Sched]")),
    }
}

/// The actions started and those that run by the progress line <line>'s tail:
/// (5, 1) for `(5 actions, 1 running)`, and (8, 8) for `(8 actions
/// running)`, which Bazel writes when every action runs.
fn action_counts(line: &str) -> Option<(u64, u64)> {
    let (_, tail) = line.rsplit_once('(')?;
    if let Some((actions, _)) = tail.split_once(" actions running)") {
        let all = number(actions)?;
        return Some((all, all));
    }
    let (actions, tail) = tail.split_once(" actions, ")?;
    let (running, _) = tail.split_once(" running)")?;
    Some((number(actions)?, number(running)?))
}

/// How many actions run by the progress line <line>: the 1 of `(5 actions, 1
/// running)`, or the 8 of `(8 actions running)`. A line that counts no actions shows one action, which runs
/// unless the line says `[Sched]`.
fn running(line: &str) -> u64 {
    match action_counts(line) {
        Some((_, running)) => running,
        None => u64::from(!line.contains("[Sched]")),
    }
}

/// The counts of `[771 / 1,391] Compiling X; 33s remote ... (64 actions, 20
/// running)`: (771, 1391).
fn counts(line: &str) -> Option<(u64, u64)> {
    let rest = line.trim().strip_prefix('[')?;
    let (counts, _) = rest.split_once("] ")?;
    let (done, total) = counts.split_once(" / ")?;
    Some((number(done)?, number(total)?))
}

/// The number in <text>, which Bazel writes with commas between thousands.
fn number(text: &str) -> Option<u64> {
    text.replace(',', "").parse::<u64>().ok()
}

/// <text> without the escape sequences of Bazel's terminal output, such as
/// `\x1b[1A\x1b[K`.
fn without_escapes(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain
}

#[cfg(test)]
#[path = "bazel_events_tests.rs"]
mod tests;
