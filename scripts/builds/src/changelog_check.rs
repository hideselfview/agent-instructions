//! `builds checks changelog`: the check of the commit hook that refuses a
//! commit that changes the text `builds ack` shows agents (the workflow help
//! and the lists overview) and adds no entry to the help changelog
//! (help-changelog.txt).
//!
//! An entry is one line, written by hand by whoever makes the change:
//! `Before: <what agents did>. Now: <what they do now>.` An existing agent's
//! `builds ack` shows it the entries it lacks in place of the changed
//! sections (ack/text.rs `Text::unread`).

use std::path::Path;

use crate::args::Args;
use crate::fail;
use crate::fail::Result;
use boards::{git, git_text};

/// The files whose text `builds ack` shows agents, from the repo's top.
const ACKNOWLEDGED: [&str; 2] = [
    "scripts/builds/src/workflow-help.txt",
    "scripts/builds/src/lists/lists-overview.txt",
];

/// The help changelog, from the repo's top.
const CHANGELOG: &str = "scripts/builds/src/help-changelog.txt";

/// Whether <line> has the form of an entry.
pub fn is_entry(line: &str) -> bool {
    line.strip_prefix("Before: ")
        .and_then(|rest| rest.split_once(" Now: "))
        .is_some_and(|(before, now)| {
            !before.trim().trim_end_matches('.').trim().is_empty()
                && !now.trim().trim_end_matches('.').trim().is_empty()
                && !line.contains('\n')
        })
}

/// What refuses a commit that stages <staged> and adds <added> to the
/// changelog, or None when the commit may go on.
pub fn refusal(staged: &[String], added: &[String]) -> Option<String> {
    let changed: Vec<&str> = ACKNOWLEDGED
        .into_iter()
        .filter(|file| staged.iter().any(|name| name == file))
        .collect();
    if changed.is_empty() {
        return None;
    }
    let added: Vec<&String> = added
        .iter()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if let Some(wrong) = added.iter().find(|line| !is_entry(line.trim())) {
        return Some(format!(
            "{CHANGELOG} must hold one line for each entry, `Before: <what agents did>. Now: <what they do now>.`, and this line does not: {wrong}"
        ));
    }
    if added.is_empty() {
        return Some(format!(
            "this commit changes {}, which `builds ack` shows every agent, and adds no entry to {CHANGELOG}. Write one line there, by hand: `Before: <what agents did>. Now: <what they do now>.`",
            changed.join(" and ")
        ));
    }
    None
}

/// `builds checks changelog [<worktree>]`.
pub fn cmd(args: &Args) -> Result<()> {
    let worktree = args
        .positional()
        .first()
        .map_or(Path::new("."), |worktree| Path::new(worktree.as_str()));
    let top = git_text(
        git(worktree).args(["rev-parse", "--show-toplevel"]),
        "find the top of the worktree",
    )?;
    let top = Path::new(top.trim());
    let staged = git_text(
        git(top).args(["diff", "--cached", "--name-only", "--diff-filter=ACMR"]),
        "list the staged files",
    )?;
    let staged: Vec<String> = staged.lines().map(str::to_string).collect();
    let diff = git_text(
        git(top).args([
            "diff",
            "--cached",
            "--unified=0",
            "--no-color",
            "--",
            CHANGELOG,
        ]),
        "read the staged changes of the help changelog",
    )?;
    let added: Vec<String> = diff
        .lines()
        .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
        .map(|line| line[1..].to_string())
        .collect();
    match refusal(&staged, &added) {
        Some(why) => fail!("{why}"),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "changelog_check_tests.rs"]
mod tests;
