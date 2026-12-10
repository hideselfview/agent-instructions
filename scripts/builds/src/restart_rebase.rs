//! The words that tell an agent who takes up work again on a branch that
//! origin/main has moved past to rebase the branch on origin/main before its
//! first build or test run, so its builds reuse the cache of main's builds.
//! `builds agent resume` puts them in the message it writes for the agent,
//! and `builds item take` prints them for each worktree it takes the items
//! in.

use std::path::Path;

use crate::fail;
use crate::fail::Result;
use boards::{git, git_text};

/// How many commits of origin/main the branch <branch> of the worktree
/// <top> lacks, once it fetched origin. Fails with what git said.
pub fn lacking(top: &Path, branch: &str) -> Result<usize> {
    git_text(git(top).args(["fetch", "-q", "origin"]), "fetch origin")?;
    let count = git_text(
        git(top).args([
            "rev-list",
            "--count",
            &format!("refs/heads/{branch}..refs/remotes/origin/main"),
        ]),
        "count the commits of origin/main that the branch lacks",
    )?;
    match count.trim().parse() {
        Ok(lacking) => Ok(lacking),
        Err(_) => fail!(
            "git rev-list --count printed {count:?} in {}",
            top.display()
        ),
    }
}

/// What tells the agent to rebase the branch <branch> of the worktree
/// <worktree>, which lacks <lacking> commits of origin/main; None when it
/// lacks none.
pub fn line(worktree: &str, branch: &str, lacking: usize) -> Option<String> {
    (lacking > 0).then(|| {
        format!(
            "Branch {branch} in {worktree} lacks {} of origin/main: rebase it on origin/main before your first build or test run, so its builds reuse the cache of main's builds.",
            crate::text::counted(lacking, "commit", "commits")
        )
    })
}

/// The lines for each worktree of <places>, as (worktree, branch), whose
/// branch exists and lacks commits of origin/main.
pub fn lines<'a>(places: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Vec<String>> {
    let mut said = Vec::new();
    for (worktree, branch) in places {
        said.extend(line(
            worktree,
            branch,
            lacking(Path::new(worktree), branch)?,
        ));
    }
    Ok(said)
}

/// The lines for the worktrees an agent last worked in, <places>, as
/// (worktree, branch): `lines` for each branch that exists, and for a branch
/// that no longer exists, as one whose item was dropped, a line that says
/// so.
pub fn resumed_lines<'a>(
    places: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Vec<String>> {
    let mut said = Vec::new();
    for (worktree, branch) in places {
        if crate::git::branch_exists(Path::new(worktree), branch)? {
            said.extend(lines([(worktree, branch)])?);
        } else {
            said.push(format!(
                "Branch {branch} of {worktree} no longer exists, so builds could not say how many commits of origin/main it lacks."
            ));
        }
    }
    Ok(said)
}

#[cfg(test)]
#[path = "restart_rebase_tests.rs"]
mod tests;
