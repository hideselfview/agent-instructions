//! The shots a run checks.
//!
//! An app's shots test takes the mac, ios and android shots with the harness
//! the checker holds (harness.rs), as `builds shots take` runs it through
//! Bazel: it writes each shot into its folder as `<name>@<file word>.png` and
//! `<name>@<file word>.json`, the file word being the platform's, and the run
//! collects the selected shots from that folder (`collect`).
//!
//! A web app has no harness: its `shots-stage` line names the command that
//! serves each shot's page, and the checker takes the shot itself (web.rs).

pub(crate) mod web;

use crate::declared::Declared;
use crate::names::{App, Apps, Name, Prefix};
use crate::shots::Shot;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub(crate) enum CaptureError {
    #[error("the repo's .shots has no shots-stage line for the app {0}")]
    NoCommand(String),
    #[error("cannot prepare {0}: {1}")]
    Directory(PathBuf, std::io::Error),
    #[error("the prefix '{0}' selects no declared shot")]
    UnknownPrefix(String),
    #[error("no declared {0} shot is selected")]
    NothingSelected(String),
    #[error(transparent)]
    Harness(#[from] crate::harness::HarnessError),
    #[error("cannot take shots in Chrome: {0}")]
    Chrome(String),
    #[error("the capture is incomplete:\n{}", .0.join("\n"))]
    Incomplete(Vec<String>),
}

/// The declared shots of `app` a run takes: all of them when no prefix is
/// given, else those a prefix of that app starts. A prefix that starts no
/// declared shot fails the run, except in the run of a merge base (<base>),
/// where the branch may add the shots the prefix names: there it selects
/// none, and the run has no pairs.
pub(crate) fn selected(
    declared: &[Name],
    app: &App,
    prefixes: &[Prefix],
    base: bool,
) -> Result<Vec<Name>, CaptureError> {
    for prefix in prefixes {
        if !declared.iter().any(|name| prefix.matches(name)) {
            if !base {
                return Err(CaptureError::UnknownPrefix(prefix.as_str().to_string()));
            }
            crate::log::note(format_args!(
                "the prefix '{}' starts no declared shot at the merge base, so the run takes none for it",
                prefix.as_str()
            ));
        }
    }
    let selected: Vec<Name> = declared
        .iter()
        .filter(|name| name.app() == app)
        .filter(|name| prefixes.is_empty() || prefixes.iter().any(|p| p.matches(name)))
        .cloned()
        .collect();
    if selected.is_empty() {
        if !base {
            return Err(CaptureError::NothingSelected(app.name.clone()));
        }
        crate::log::note(format_args!(
            "no declared {} shot is selected at the merge base, so the run has no pairs",
            app.name
        ));
    }
    Ok(selected)
}

/// Why a shot is left out of a run given no `--windows`.
pub(crate) const TAKES_FOCUS: &str = "not taken here (takes the keyboard focus)";

/// The shots of `app` that `prefixes` select, split into those this run
/// takes and those it leaves out because they take the keyboard focus and the
/// run was not given `--windows`.
#[derive(Debug)]
pub(crate) struct Taken {
    /// The shots the run took: for a capture, those that wrote a usable shot.
    pub(crate) names: Vec<Name>,
    pub(crate) not_taken: Vec<Name>,
    /// The shots the harness was to write and wrote no usable shot of, with
    /// why; each fails the run, and the run still checks `names`.
    pub(crate) failed: Vec<Failed>,
}

/// Prints a line for each of the shots <failed>.
pub(crate) fn print_failed(failed: &[Failed]) {
    for failed in failed {
        crate::log::outcome(format_args!("FAIL {}: {}", failed.name, failed.why));
    }
}

/// A selected shot a capture wrote no usable files of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failed {
    pub(crate) name: Name,
    pub(crate) why: String,
}

pub(crate) fn taken(
    declared: &[Declared],
    app: &App,
    prefixes: &[Prefix],
    windows: bool,
    base: bool,
) -> Result<Taken, CaptureError> {
    let all: Vec<Name> = declared.iter().map(|d| d.name.clone()).collect();
    let chosen = selected(&all, app, prefixes, base)?;
    let (names, not_taken) = chosen.into_iter().partition(|name| {
        windows
            || !declared
                .iter()
                .any(|d| &d.name == name && d.marks.takes_focus)
    });
    Ok(Taken {
        names,
        not_taken,
        failed: Vec::new(),
    })
}

const EXTENSIONS: [&str; 2] = ["png", "json"];

/// The file in which the ios harness's UI test names the scene it shoots
/// (ShotRunner.swift `progressFile`), and which it finds at its start when
/// xcodebuild started it again after its process ended.
pub(crate) const IOS_PROGRESS_FILE: &str = "ios-capture-progress";

/// Empties `out` of `app`'s shot files and of the ios harness's progress
/// file, so a capture starts from nothing and the completeness check sees
/// only what this run wrote. The folder is shared by every branch built in a
/// checkout; what another branch left behind would otherwise read as
/// undeclared, and a progress file a stopped capture left would read as a
/// restart of this one.
pub(crate) fn clear(out: &Path, app: &App, apps: &Apps) -> Result<(), CaptureError> {
    std::fs::create_dir_all(out).map_err(|e| CaptureError::Directory(out.to_path_buf(), e))?;
    let progress = out.join(IOS_PROGRESS_FILE);
    match std::fs::remove_file(&progress) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(CaptureError::Directory(progress, e));
        }
        _ => {}
    }
    let entries =
        std::fs::read_dir(out).map_err(|e| CaptureError::Directory(out.to_path_buf(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| CaptureError::Directory(out.to_path_buf(), e))?;
        let file = entry.file_name().to_string_lossy().into_owned();
        if Name::from_file_name(app, apps, &file).is_some() {
            std::fs::remove_file(entry.path())
                .map_err(|e| CaptureError::Directory(entry.path(), e))?;
        }
    }
    Ok(())
}

/// Copies the shots of `app` that `prefixes` select (all when empty) from
/// `from`, the folder the app's shots test wrote, into `out`, which it empties
/// of shots first. Without `windows`, a shot that takes the keyboard focus is
/// left out and said on stderr. Returns the shots collected, those `from`
/// holds no usable files of (each fails the run), and those left out.
#[allow(clippy::too_many_arguments)]
pub(crate) fn collect(
    from: &Path,
    declared: &[Declared],
    app: &App,
    apps: &Apps,
    prefixes: &[Prefix],
    windows: bool,
    base: bool,
    out: &Path,
) -> Result<Taken, CaptureError> {
    let taken = taken(declared, app, prefixes, windows, base)?;
    for name in &taken.not_taken {
        crate::log::note(format_args!("{name}: {TAKES_FOCUS}"));
    }
    clear(out, app, apps)?;
    let declared_here: Vec<Name> = declared
        .iter()
        .map(|d| d.name.clone())
        .filter(|n| n.app() == app)
        .collect();
    let stray = undeclared_problems(from, app, apps, &declared_here)?;
    if !stray.is_empty() {
        return Err(CaptureError::Incomplete(stray));
    }
    let mut failed = Vec::new();
    let mut names = Vec::new();
    for name in taken.names {
        let problems = scene_problems(from, &name);
        if !problems.is_empty() {
            let why = problems.join("; ");
            failed.push(Failed { name, why });
            continue;
        }
        for extension in EXTENSIONS {
            let file = name.file_name(extension);
            std::fs::copy(from.join(&file), out.join(&file))
                .map_err(|e| CaptureError::Directory(from.join(&file), e))?;
        }
        names.push(name);
    }
    Ok(Taken {
        names,
        not_taken: taken.not_taken,
        failed,
    })
}

/// Compares what a capture wrote with what it was to write, both ways: every
/// selected shot wrote its PNG and its element list, which read back and agree
/// with each other, and `out` holds no shot file of `app` that no harness
/// declares.
pub(crate) fn check_complete(
    out: &Path,
    app: &App,
    apps: &Apps,
    selected: &[Name],
    declared: &[Name],
) -> Result<(), CaptureError> {
    let mut problems: Vec<String> = selected
        .iter()
        .flat_map(|name| scene_problems(out, name))
        .collect();
    problems.extend(undeclared_problems(out, app, apps, declared)?);
    problems.sort();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(CaptureError::Incomplete(problems))
    }
}

/// What is wrong with the files `name`'s shot wrote into `out`: a file
/// missing, or files that do not read back or disagree.
fn scene_problems(out: &Path, name: &Name) -> Vec<String> {
    let mut problems = Vec::new();
    for extension in EXTENSIONS {
        let file = name.file_name(extension);
        if !out.join(&file).is_file() {
            problems.push(format!("missing: the harness wrote no {file}"));
        }
    }
    if !problems.is_empty() {
        return problems;
    }
    match Shot::load(out, name) {
        Ok(shot) => problems.extend(
            shot.problems(name)
                .into_iter()
                .map(|problem| format!("inconsistent: {name}: {problem}")),
        ),
        Err(e) => problems.push(format!("unreadable: {name}: {e}")),
    }
    problems
}

/// The shot files of `app` in `out` that no harness declares.
fn undeclared_problems(
    out: &Path,
    app: &App,
    apps: &Apps,
    declared: &[Name],
) -> Result<Vec<String>, CaptureError> {
    let mut problems = Vec::new();
    let entries =
        std::fs::read_dir(out).map_err(|e| CaptureError::Directory(out.to_path_buf(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| CaptureError::Directory(out.to_path_buf(), e))?;
        let file = entry.file_name().to_string_lossy().into_owned();
        match Name::from_file_name(app, apps, &file) {
            None => {}
            Some(Ok(name)) if declared.contains(&name) => {}
            Some(_) => problems.push(format!("undeclared: {file} is no declared shot")),
        }
    }
    problems.sort();
    Ok(problems)
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;
