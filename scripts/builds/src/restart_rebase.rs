//! The words that tell an agent who takes up work again on a branch that
//! origin/main has moved past to rebase the branch on origin/main before its
//! first build or test run. `builds agent resume` puts them in the message it
//! writes for the agent, and `builds item take` prints them for each worktree
//! it takes the items in.

use std::path::Path;

use crate::fail::Result;
use boards::{git, git_text};

/// The commits of origin/main that a branch lacks.
#[derive(Debug, PartialEq, Eq)]
pub struct Behind {
    /// origin/main's commit.
    pub main: String,
    /// How many commits of <main> the branch lacks.
    pub lacking: usize,
}

/// How far the branch <branch> of the worktree <top> is behind origin/main,
/// once it fetched origin. Fails with what git said.
pub fn behind(top: &Path, branch: &str) -> Result<Behind> {
    git_text(git(top).args(["fetch", "-q", "origin"]), "fetch origin")?;
    let main = crate::git::text(top, &["rev-parse", "--verify", "origin/main^{commit}"])?
        .trim()
        .to_string();
    let range = format!("refs/heads/{branch}..{main}");
    let count = crate::git::text(top, &["rev-list", "--count", &range])?;
    let Ok(lacking) = count.trim().parse() else {
        crate::fail!(
            "git rev-list --count printed {count:?} in {}",
            top.display()
        );
    };
    Ok(Behind { main, lacking })
}

/// What tells the agent to rebase the branch <branch> of the worktree
/// <worktree>, which is <behind> origin/main; None when it lacks nothing.
pub fn line(worktree: &str, branch: &str, behind: &Behind) -> Option<String> {
    if behind.lacking == 0 {
        return None;
    }
    let short = crate::git::short(&behind.main);
    let lacking = crate::text::counted(behind.lacking, "commit", "commits");
    Some(format!(
        "Branch {branch} in {worktree} lacks {lacking} of origin/main ({short}): rebase it on origin/main before your first build or test run."
    ))
}

/// The lines for each worktree of <places>, as (worktree, branch), whose
/// branch exists and lacks commits of origin/main.
pub fn lines<'a>(places: impl IntoIterator<Item = (&'a str, &'a str)>) -> Result<Vec<String>> {
    let mut said = Vec::new();
    for (worktree, branch) in places {
        let behind = behind(Path::new(worktree), branch)?;
        said.extend(line(worktree, branch, &behind));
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
