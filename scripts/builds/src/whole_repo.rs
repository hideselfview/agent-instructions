//! No agent builds or tests the whole repo: `builds bazel` refuses an agent's
//! build, test or run of a target pattern that covers every package, such as
//! `//...`. The person's commands pass. `--affected` picks what the branch's
//! changes alter (affected.rs), and its targets are labels, never a pattern.

use std::path::{Path, PathBuf};

use crate::ack::agent::{Caller, Session};
use crate::bazel::Verb;
use crate::command::Command;
use crate::fail;
use crate::fail::Result;

/// The names of the file that makes its folder a package.
pub(crate) const PACKAGE_FILES: [&str; 2] = ["BUILD.bazel", "BUILD"];

/// Fails when an agent's `builds bazel` of <words> names a pattern that
/// covers every package of the workspace.
pub fn gate(command: Command, words: &[String], session: &Session) -> Result<()> {
    if command != Command::Bazel {
        return Ok(());
    }
    // A word that names no verb builds nothing: `cmd_bazel` refuses it.
    match words
        .split_first()
        .map(|(verb, rest)| (Verb::of(verb), rest))
    {
        Some((Ok(verb), rest)) if verb.executes() => {
            require_part(&crate::args::current_dir()?, verb, rest, || {
                session.caller()
            })
        }
        _ => Ok(()),
    }
}

/// Fails when a target word of <args>, the words after <verb> in <dir>, covers
/// every package and an agent runs the command. <caller> reads that agent, and
/// runs only for a word that names every target of its packages.
fn require_part(
    dir: &Path,
    verb: Verb,
    args: &[String],
    caller: impl FnOnce() -> Result<Option<Caller>>,
) -> Result<()> {
    // The words after the `--` of a run are the program's arguments; those of
    // a build or test are targets.
    let words: Vec<&String> = args
        .iter()
        .take_while(|word| verb != Verb::Run || *word != "--")
        .filter(|word| !word.starts_with('-') && Pattern::of(word, "").is_some())
        .collect();
    if words.is_empty() || caller()?.is_none() {
        return Ok(());
    }
    let top = PathBuf::from(crate::git::text(dir, &["rev-parse", "--show-toplevel"])?.trim_end());
    let folder = crate::git::text(dir, &["rev-parse", "--show-prefix"])?;
    let packages = packages(&top)?;
    let whole = words.into_iter().find(|word| {
        Pattern::of(word, folder.trim_end()).is_some_and(|pattern| pattern.covers_all(&packages))
    });
    match whole {
        Some(word) => fail!(
            "builds bazel refuses {word}: it covers every package of the repo. Build and test only what you change, with named targets or --affected."
        ),
        None => Ok(()),
    }
}

/// A target pattern of this repo that names every target of its packages.
struct Pattern {
    /// The package, relative to the workspace's top; empty for the top.
    package: String,
    /// Whether the pattern also names every package under `package`.
    recursive: bool,
}

impl Pattern {
    /// The pattern <word> is in <folder>, the folder under the workspace's top
    /// that Bazel runs in, or None when it names single targets or another
    /// repo.
    fn of(word: &str, folder: &str) -> Option<Pattern> {
        // `@//` and `@@//` name this repo.
        let local = word.trim_start_matches('@');
        let (absolute, body) = match local.strip_prefix("//") {
            Some(body) => (true, body),
            None if local.len() < word.len() => return None,
            None => (false, word),
        };
        let (path, target) = match body.split_once(':') {
            Some((path, target)) => (path, Some(target)),
            None => (body, None),
        };
        let wildcard = target.is_some_and(|name| ["all", "all-targets", "*"].contains(&name));
        let (path, recursive) = match path.strip_suffix("...") {
            Some(under) if under.is_empty() || under.ends_with('/') => (under, true),
            _ => (path, false),
        };
        if !(wildcard || recursive && target.is_none()) {
            return None;
        }
        let from = if absolute { "" } else { folder };
        let package: Vec<&str> = [from, path]
            .into_iter()
            .flat_map(|part| part.split('/'))
            .filter(|part| !part.is_empty())
            .collect();
        Some(Pattern {
            package: package.join("/"),
            recursive,
        })
    }

    /// Whether the pattern names every one of <packages>. `//...` does,
    /// whatever the packages are.
    fn covers_all(&self, packages: &[String]) -> bool {
        self.recursive && self.package.is_empty()
            || !packages.is_empty() && packages.iter().all(|package| self.covers(package))
    }

    fn covers(&self, package: &str) -> bool {
        package == self.package
            || self.recursive
                && package
                    .strip_prefix(&self.package)
                    .is_some_and(|under| under.starts_with('/'))
    }
}

/// The files Bazel ignores under <top>: the folders its `.bazelignore`
/// names, relative to <top>.
fn ignored(top: &Path) -> Result<Vec<String>> {
    let file = top.join(".bazelignore");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if crate::fail::gone(&error) => return Ok(Vec::new()),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    Ok(text
        .lines()
        .map(|line| line.trim().trim_end_matches('/'))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect())
}

/// The packages of the workspace at <top>: the folder of each BUILD file that
/// git tracks or leaves untracked, outside what `.bazelignore` names.
fn packages(top: &Path) -> Result<Vec<String>> {
    let listing = crate::git::text(
        top,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let ignored: Vec<PathBuf> = ignored(top)?.into_iter().map(PathBuf::from).collect();
    Ok(crate::git::nul_list(&listing)
        .iter()
        .map(Path::new)
        .filter(|file| {
            file.file_name()
                .is_some_and(|name| PACKAGE_FILES.iter().any(|known| name == *known))
                // A deleted BUILD file that git still tracks is no package.
                && top.join(file).is_file()
                && !ignored.iter().any(|folder| file.starts_with(folder))
        })
        .filter_map(Path::parent)
        .map(|folder| folder.to_string_lossy().into_owned())
        .collect())
}

#[cfg(test)]
#[path = "whole_repo_tests.rs"]
mod tests;
