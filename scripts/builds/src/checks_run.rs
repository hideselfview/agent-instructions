//! `builds checks run`, what the pre-commit hook calls. In a Bazel repo (a
//! repo whose top holds MODULE.bazel) it runs the hook of bazel_checks.rs,
//! which runs every check through Bazel. In any other repo it picks the lines
//! of the repo's `.checks` (checks.rs) that the staged files match and runs
//! them, and `builds land` runs the `whole` lines on a landing's result
//! (`run_whole`).
//!
//! Every picked `fix` runs first, one at a time in file order, and then every
//! picked `check` at the same time, since the checks only read the tree the
//! fixes left. Every line runs even after one fails; the run fails at the end
//! if any did. `run` keeps a program's output and shows it only when the
//! program fails. A `fix` that changed a file has that file staged again
//! (`run` refuses a staged file that also has unstaged changes before any
//! line runs).
//!
//! git runs here with the environment the hook has, so it reads and writes the
//! index the commit uses. The programs get none of git's own variables: a
//! linked worktree's `GIT_DIR` breaks SwiftPM's package clones.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::args::Args;
use crate::checks::{CONFIG, Kind, Line, Machine, Planned, parse, plan};
use crate::clock::Moment;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::output::note;
use boards::{git, git_text};

/// The worktree `builds checks run <args>` runs the pre-commit hook's checks
/// in: the one <args> name, else the current directory.
pub fn run_worktree(args: &Args) -> &Path {
    args.positional()
        .first()
        .map_or(Path::new("."), |worktree| Path::new(worktree.as_str()))
}

/// `builds checks run`: the hook's checks, through Bazel in a Bazel repo.
pub fn cmd_run(machine: Machine, args: &Args) -> Result<()> {
    let top = top_of(run_worktree(args))?;
    if crate::bazel_checks::is_bazel_repo(&top) {
        crate::bazel_checks::hook(&top)
    } else {
        run_staged(machine, &top)
    }
}

fn top_of(dir: &Path) -> Result<PathBuf> {
    let text = git_text(
        git(dir).args(["rev-parse", "--show-toplevel"]),
        &format!("find the top of {}", dir.display()),
    )?;
    Ok(PathBuf::from(text.trim()))
}

fn load(top: &Path) -> Result<Vec<Line>> {
    let file = top.join(CONFIG);
    parse(&std::fs::read_to_string(&file).context(|| format!("reading {}", file.display()))?)
}

fn z_list(text: &str) -> Vec<String> {
    text.split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// `git diff --cached --name-only --diff-filter=ACMR`.
pub fn staged(top: &Path) -> Result<Vec<String>> {
    let text = git_text(
        git(top).args([
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--diff-filter=ACMR",
        ]),
        "list the staged files",
    )?;
    Ok(z_list(&text))
}

/// Which of <files> have changes in the working tree that are not staged.
pub(crate) fn unstaged_among(top: &Path, files: &[String]) -> Result<Vec<String>> {
    let text = git_text(
        git(top)
            .args(["diff", "--name-only", "-z", "--"])
            .args(files),
        "list the unstaged changes",
    )?;
    Ok(z_list(&text))
}

struct Ran {
    ok: bool,
    took: Duration,
    /// What it printed, stdout then stderr.
    output: String,
}

/// The variable that marks a check of a hook run, which a `builds tool` the
/// check runs reads: it builds no tool (built_tools.rs).
pub const HOOK_CHECK_VARIABLE: &str = "BUILDS_HOOK_CHECK";

/// Runs <planned> in <top> and keeps its output, marked as a check of a hook
/// run (`HOOK_CHECK_VARIABLE`) when <in_hook>.
fn execute(top: &Path, planned: &Planned, in_hook: bool) -> Result<Ran> {
    let (program, args) = planned.argv.split_first().expect("a line has a program");
    let path = if program.contains('/') {
        top.join(program)
    } else {
        PathBuf::from(program)
    };
    let mut command = Command::new(path);
    command.args(args).current_dir(top).stdin(Stdio::null());
    crate::checkout::without_git_variables(&mut command)?;
    if in_hook {
        command.env(HOOK_CHECK_VARIABLE, "1");
    }
    let started = Moment::now();
    Ok(match command.output() {
        Ok(output) => Ran {
            ok: output.status.success(),
            took: started.elapsed(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        },
        Err(error) => Ran {
            ok: false,
            took: started.elapsed(),
            output: format!("could not run {program}: {error}\n"),
        },
    })
}

fn seconds(took: Duration) -> String {
    format!("{:.1}s", took.as_secs_f64())
}

/// Runs the checks and fixes of `.checks` that the staged files pick.
pub fn run_staged(machine: Machine, top: &Path) -> Result<()> {
    let started = Moment::now();
    let lines = load(top)?;
    let staged = staged(top)?;
    let partly = unstaged_among(top, &staged)?;
    if !partly.is_empty() {
        fail!(
            "refusing to run: {} staged and also changed in the working tree after staging: {}. The checks read the working tree, so they would not check what is committed; stage the rest of each file or put it aside (git add -p, git restore -p), then commit again",
            if partly.len() == 1 {
                "this file is"
            } else {
                "these files are"
            },
            partly.join(", ")
        );
    }
    let picked = plan(
        machine,
        top,
        &lines,
        &[Kind::Check, Kind::Fix],
        &staged,
        false,
        Some("HEAD"),
    )?;
    if picked.is_empty() {
        return Ok(());
    }
    run_lines(top, &picked, started)
}

/// Runs <picked> in <top>: the fixes first, one at a time in file order,
/// staging again the files they change, then every check at the same time.
/// Fails, naming the lines that failed, when any did.
fn run_lines(top: &Path, picked: &[Planned], started: Moment) -> Result<()> {
    let mut failed: Vec<&str> = Vec::new();
    // Run the fixes first, one at a time in file order. A fix may rewrite
    // files, and the checks then read what it left.
    for planned in picked {
        if planned.line.kind != Kind::Fix {
            continue;
        }
        let mut before: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for file in &planned.files {
            before.push((file.clone(), contents(top, file)?));
        }
        let ran = execute(top, planned, true)?;
        let mut changed: Vec<&str> = Vec::new();
        for (file, was) in &before {
            if contents(top, file)? != *was {
                changed.push(file);
            }
        }
        if ran.ok && !changed.is_empty() {
            git_text(
                git(top).args(["add", "--"]).args(&changed),
                "stage the files a fix changed",
            )?;
        }
        finish_line(planned, ran, &mut failed);
    }
    // Then run every check at the same time, since the checks only read the
    // tree. Each check measures its own time, and the results print in file
    // order.
    let checks: Vec<&Planned> = picked
        .iter()
        .filter(|planned| planned.line.kind == Kind::Check)
        .collect();
    let ran_all: Vec<Result<Ran>> = std::thread::scope(|scope| {
        let handles: Vec<_> = checks
            .iter()
            .map(|planned| scope.spawn(move || execute(top, planned, true)))
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a check's thread does not panic"))
            .collect()
    });
    for (planned, ran) in checks.iter().zip(ran_all) {
        finish_line(planned, ran?, &mut failed);
    }
    note(format!(
        "{} run, {} failed, {}",
        picked.len(),
        failed.len(),
        seconds(started.elapsed())
    ));
    if failed.is_empty() {
        Ok(())
    } else {
        Err(Fail::Message(format!("failed: {}", failed.join(", "))))
    }
}

/// The bytes of <file> under <top>, or None when there is no such file.
/// Fails, naming the file, when it cannot be read.
fn contents(top: &Path, file: &str) -> Result<Option<Vec<u8>>> {
    let path = top.join(file);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => fail!("reading {}: {error}", path.display()),
    }
}

/// Prints how <planned> ran, with its output, and adds its name to <failed>
/// when it failed.
fn finish_line<'a>(planned: &'a Planned, ran: Ran, failed: &mut Vec<&'a str>) {
    let name = planned.line.name.as_str();
    let kind = planned.line.kind.word();
    if ran.ok {
        note(format!("{kind} {name}: ok, {}", seconds(ran.took)));
    } else {
        note(format!("{kind} {name}: FAILED, {}", seconds(ran.took)));
        crate::output::pass_through(&ran.output);
        failed.push(name);
    }
}

/// A `whole` check that failed in `run_whole`, with what it printed.
pub struct WholeFailure {
    pub name: String,
    pub output: String,
}

/// Runs every `whole` line of the repo's `.checks` on the tree at <top>,
/// whatever changed, all at the same time, printing each one's name, result and
/// time to <out>. Every line runs even after one fails. A repo with no `.checks` has none to run.
pub fn run_whole(
    machine: Machine,
    top: &Path,
    out: &mut crate::output::Report,
) -> Result<Vec<WholeFailure>> {
    if !top.join(CONFIG).is_file() {
        return Ok(Vec::new());
    }
    let started = Moment::now();
    let lines = load(top)?;
    let picked: Vec<Planned> = plan(machine, top, &lines, &[Kind::Check], &[], true, None)?
        .into_iter()
        .filter(|planned| planned.line.whole)
        .collect();
    // The checks only read the tree, so they run at the same time; each one's
    // time is its own, and the results print in file order.
    let ran_all: Vec<Result<Ran>> = std::thread::scope(|scope| {
        let handles: Vec<_> = picked
            .iter()
            .map(|planned| scope.spawn(move || execute(top, planned, false)))
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a check's thread does not panic"))
            .collect()
    });
    let mut failed = Vec::new();
    for (planned, ran) in picked.iter().zip(ran_all) {
        let ran = ran?;
        out.say(format!(
            "whole {}: {}, {}",
            planned.line.name,
            if ran.ok { "ok" } else { "FAILED" },
            seconds(ran.took)
        ));
        if !ran.ok {
            failed.push(WholeFailure {
                name: planned.line.name.clone(),
                output: ran.output,
            });
        }
    }
    out.say(format!(
        "{} whole checks run, {} failed, {}",
        picked.len(),
        failed.len(),
        seconds(started.elapsed())
    ));
    Ok(failed)
}

#[cfg(test)]
#[path = "checks_run_tests.rs"]
mod tests;
