//! The rebase that `builds app-build <repo> <branch>` makes before it picks
//! its commit: a branch that a worktree has checked out and that lacks
//! commits of the repo's build base (build_base.rs) is rebased onto the base
//! in that worktree, so builds that start close together share the stored
//! steps whose keys cover the commit they build on (`stored` lines of
//! `.app-build`). A branch that holds commits of origin/main past the base
//! needs a newer one: the build base moves to origin/main, after the branch
//! is on it. A clean rebase keeps every line the branch adds and removes, so
//! it keeps the branch's review.

use std::path::Path;

use crate::checkout::{Checkout, worktree_list};
use crate::commit_gate::Of;
use crate::fail;
use crate::fail::Result;
use crate::git::short;
use crate::output::note;
use crate::places::Places;
use boards::{git, git_text};

/// What the rebase of a branch did.
#[derive(Debug, PartialEq, Eq)]
pub enum Rebase {
    /// <reference> names no branch that a worktree has checked out, or the
    /// branch is on the build base already: the build takes it as it is.
    Untouched,
    /// The rebase did not run, for the reason given; the build takes the
    /// branch as it is and the build base stays.
    Skipped(String),
    /// The branch is on the build base, at <commit>, and <brought> commits of
    /// it came in with the rebase. <moved> says the branch held commits of
    /// origin/main past the old base, so the build base moved to <base>.
    Rebased {
        brought: usize,
        commit: String,
        base: String,
        moved: bool,
    },
}

/// Puts the branch <reference> of the repo <repo>, whose checkout <source> is
/// in, on the build base in the worktree that has it checked out, and says
/// what it did on stderr. A conflict aborts the rebase, leaves the branch as
/// it was and the base where it was, and fails with what the agent does next.
pub fn rebase_onto_base(places: &Places, repo: &str, source: &Path, reference: &str) -> Result<()> {
    match rebase(places, repo, source, reference)? {
        Rebase::Untouched => {}
        Rebase::Skipped(why) => note(format!(
            "builds did not rebase {reference} onto the build base: {why}, so it builds {reference} as it is"
        )),
        Rebase::Rebased {
            brought,
            commit,
            base,
            moved,
        } => {
            if moved {
                note(format!(
                    "{reference} holds commits of origin/main past the old build base, so builds moved the build base to {}",
                    short(&base)
                ));
            }
            if brought == 0 {
                note(format!(
                    "build base {}: {reference} is on it; building {}.",
                    short(&base),
                    short(&commit)
                ));
            } else {
                note(format!(
                    "build base {}: rebased {reference} onto it, which brought in {}; building {}. The rebase kept every line the branch changes, so the branch keeps its review.",
                    short(&base),
                    crate::text::counted(brought, "commit", "commits"),
                    short(&commit)
                ));
            }
        }
    }
    Ok(())
}

/// `rebase_onto_base`, returning what it did.
pub fn rebase(places: &Places, repo: &str, source: &Path, reference: &str) -> Result<Rebase> {
    // main is the person's checkout, which no agent changes.
    if reference == "main" || !crate::git::branch_exists(source, reference)? {
        return Ok(Rebase::Untouched);
    }
    let Some(top) = worktree_list(source)?
        .into_iter()
        .find(|listed| listed.branch.as_deref() == Some(reference))
        .map(|listed| listed.top)
    else {
        return Ok(Rebase::Untouched);
    };
    git_text(git(&top).args(["fetch", "-q", "origin"]), "fetch origin")?;
    let plan = crate::build_base::plan(places, repo, &top, reference)?;
    if plan.lacking == 0 && !plan.moves_base {
        return Ok(Rebase::Untouched);
    }
    // Held across the rebase, so no build of the branch starts or runs in the
    // worktree while its files change.
    let mut gates = Vec::new();
    if plan.lacking > 0 {
        if let Some(why) = refusal_to_rebase(&top)? {
            return Ok(Rebase::Skipped(why));
        }
        let tip = crate::app_config::resolve(&top, reference)?;
        let what = format!("the rebase of {reference} (process {})", std::process::id());
        // A build runs in this worktree when it builds the tip, whatever ref
        // it was asked for, so the commit's gate is held too.
        for lane in lanes_at(&top, &tip)? {
            for taken in [
                crate::commit_gate::try_take(places, repo, lane, Of::Branch(reference), &what)?,
                crate::commit_gate::try_take(places, repo, lane, Of::Commit(&tip), &what)?,
            ] {
                match taken {
                    Ok(gate) => gates.push(gate),
                    Err(holder) => {
                        return Ok(Rebase::Skipped(format!(
                            "a {} build of {reference} runs ({holder})",
                            lane.word()
                        )));
                    }
                }
            }
        }
        let output = git(&top)
            .args(["rebase", &plan.target])
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|error| fail::Fail::Message(format!("running git to rebase: {error}")))?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let left = match git_text(git(&top).args(["rebase", "--abort"]), "abort the rebase") {
                Ok(_) => {
                    "builds aborted the rebase, and left the branch and the build base as they were"
                        .to_string()
                }
                Err(error) => format!("builds could not abort the rebase: {error}"),
            };
            fail!(
                "the build refused: {reference} lacks {} of {} and rebasing it conflicts ({said}). {left}. Next: in {}, run `git fetch origin && git rebase origin/main` on {reference}, resolve the conflicts, review the branch again for the lines the resolution changed, and run the build again.",
                crate::text::counted(plan.lacking, "commit", "commits"),
                if plan.moves_base {
                    "origin/main"
                } else {
                    "the build base"
                },
                top.display()
            );
        }
    }
    let base = if plan.moves_base {
        crate::build_base::move_to_main(places, repo, &top)?
    } else {
        plan.target
    };
    let commit = git_text(
        git(&top).args(["rev-parse", "HEAD"]),
        "read the rebased commit",
    )?;
    Ok(Rebase::Rebased {
        brought: plan.lacking,
        commit: commit.trim().to_string(),
        base,
        moved: plan.moves_base,
    })
}

/// The apps that the repo of <top> builds at <commit>: none when the commit
/// has no `.app-build`, so no app build runs there.
fn lanes_at(top: &Path, commit: &str) -> Result<Vec<crate::lane::Lane>> {
    Ok(crate::app_config::config_of(top, commit)?.map_or_else(Vec::new, |config| config.lanes))
}

/// Why the worktree <top> takes no rebase: a rebase, merge, cherry-pick or
/// revert is in progress there, or it has changes not committed; None when
/// it takes one.
fn refusal_to_rebase(top: &Path) -> Result<Option<String>> {
    let Some(checkout) = Checkout::at(top)? else {
        fail!("{} is in no git checkout", top.display());
    };
    if let Some(operation) = checkout.operation_in_progress() {
        return Ok(Some(format!(
            "{operation} is in progress in {}",
            top.display()
        )));
    }
    let changed = git_text(
        git(top).args(["status", "--porcelain"]),
        "list the files not committed",
    )?;
    Ok(
        (!changed.trim().is_empty())
            .then(|| format!("{} has changes not committed", top.display())),
    )
}

#[cfg(test)]
#[path = "app_build_rebase_tests.rs"]
mod tests;
