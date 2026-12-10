//! The words that tell an agent who takes up work again on a branch that its
//! build base (build_base.rs) has moved past to rebase the branch on the base
//! before its first build or test run, so its builds reuse the cache of the
//! builds on that base. `builds agent resume` puts them in the message it
//! writes for the agent, and `builds item take` prints them for each worktree
//! it takes the items in.

use std::path::Path;

use crate::build_base::{Plan, plan};
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::Result;
use crate::places::Places;
use boards::{git, git_text};

/// Where the branch <branch> of the worktree <top> belongs, once it fetched
/// origin: the build base, or origin/main when the branch holds commits
/// past the base (build_base.rs `plan`). Fails with what git said.
pub fn belongs(places: &Places, top: &Path, branch: &str) -> Result<Plan> {
    git_text(git(top).args(["fetch", "-q", "origin"]), "fetch origin")?;
    let Some(checkout) = Checkout::at(top)? else {
        fail!("{} is in no git checkout", top.display());
    };
    plan(places, &checkout.repo(), top, branch)
}

/// What tells the agent to rebase the branch <branch> of the worktree
/// <worktree> as <plan> says; None when it lacks nothing of its target.
pub fn line(worktree: &str, branch: &str, plan: &Plan) -> Option<String> {
    if plan.lacking == 0 {
        return None;
    }
    let short = crate::shots_compare_again::short(&plan.target);
    let lacking = crate::text::counted(plan.lacking, "commit", "commits");
    Some(if plan.moves_base {
        format!(
            "Branch {branch} in {worktree} holds commits of origin/main past the build base and lacks {lacking} of origin/main ({short}): rebase it on origin/main before your first build or test run, so its builds reuse the cache of main's builds; `builds app-build` then moves the build base there."
        )
    } else {
        format!(
            "Branch {branch} in {worktree} lacks {lacking} of the build base ({short}): rebase it on {short} before your first build or test run, so its builds reuse the cache of the builds on that base."
        )
    })
}

/// The lines for each worktree of <places>, as (worktree, branch), whose
/// branch exists and lacks commits of its target.
pub fn lines<'a>(
    stored: &Places,
    places: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Vec<String>> {
    let mut said = Vec::new();
    for (worktree, branch) in places {
        let plan = belongs(stored, Path::new(worktree), branch)?;
        said.extend(line(worktree, branch, &plan));
    }
    Ok(said)
}

/// The lines for the worktrees an agent last worked in, <places>, as
/// (worktree, branch): `lines` for each branch that exists, and for a branch
/// that no longer exists, as one whose item was dropped, a line that says
/// so.
pub fn resumed_lines<'a>(
    stored: &Places,
    places: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<Vec<String>> {
    let mut said = Vec::new();
    for (worktree, branch) in places {
        if crate::git::branch_exists(Path::new(worktree), branch)? {
            said.extend(lines(stored, [(worktree, branch)])?);
        } else {
            said.push(format!(
                "Branch {branch} of {worktree} no longer exists, so builds could not say how many commits of its base it lacks."
            ));
        }
    }
    Ok(said)
}

#[cfg(test)]
#[path = "restart_rebase_tests.rs"]
mod tests;
