//! Review records with nothing left to land.
//!
//! A review landing stays open until its change ends (record.sql). `builds
//! land` ends it as landed when the push leaves the branch nothing to land.
//! Work also leaves a branch without that call: someone lands it another way,
//! or deletes the branch. `close` reads each open landing of a project against
//! the repo's clone on this Mac, which holds the branch of every worktree, and
//! ends the ones that have nothing left, so that health and the dashboard list
//! only the reviews that still hold work:
//!
//!   - landed, when every commit the branch holds is on origin/main by patch
//!     (`side_git::waiting_to_land`), or the branch is gone and the commit
//!     the last review read is on origin/main. A review recorded under any
//!     other key than a branch's or an audit's (a detached key, `key.rs`, or a
//!     name such as `sweep-run-1`) has no branch: it ends landed when the
//!     commit its last review read is on origin/main, and otherwise stays
//!     open. The landing takes the last
//!     review's run as the run that covered the commits.
//!   - abandoned, when the branch is gone, no ref and no detached worktree
//!     holds the commit the last review read, no open item names the branch,
//!     and origin/main lacks the commit. The landing keeps its runs, findings
//!     and settles, and counts as landed nowhere.
//!
//! A landing whose branch still holds commits to land, or that an item keeps,
//! stays open. `builds fix` runs `close` (fixes.rs).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::checkout::{file_name, worktree_list};
use crate::fail::{Fail, Result};
use crate::git::branch_exists;
use crate::lists::Stamp;
use crate::lists::store::Store;
use crate::output::note;
use crate::review::record::{self, LandingRow};
use crate::side_git::{ask, waiting_to_land};
use boards::{git, git_text};

/// How an open landing ends.
#[derive(Debug, PartialEq, Eq)]
enum End {
    /// Every commit is on origin/main.
    Landed,
    /// Nothing holds the commits, and origin/main lacks them.
    Abandoned(String),
}

/// Ends each open landing of <store> whose change has nothing left to land,
/// as the module says. <mains> are the repos' main checkouts, and <named> the
/// repo and branch of each place an open item keeps. Returns one line for
/// each landing it ended and each landing it could not read.
pub fn close(
    store: &Store,
    stamp: &Stamp,
    mains: &[PathBuf],
    named: &BTreeSet<(String, String)>,
) -> Result<Vec<String>> {
    let (open, runs) = {
        let db = store.open_existing()?;
        let open: Vec<LandingRow> = record::all_landings(&db)?
            .into_iter()
            .filter(LandingRow::is_open)
            .collect();
        let mut runs = Vec::new();
        for landing in &open {
            runs.push(last_review(&db, landing)?);
        }
        (open, runs)
    };
    let mut lines = Vec::new();
    for (landing, run) in open.into_iter().zip(runs) {
        let change = if let Some(branch) = landing.key.strip_prefix("branch:") {
            Change::Branch(branch)
        } else if super::audit_item::name_of(&landing.key).is_some() {
            // An audit's findings end it (audit_item.rs), never its commit.
            continue;
        } else {
            Change::Commit
        };
        let words = format!(
            "review landing {} ({}, {})",
            landing.id, landing.repo, landing.key
        );
        let Some(main) = mains.iter().find(|main| file_name(main) == landing.repo) else {
            lines.push(format!(
                "could not judge {words}: this Mac has no main checkout of repo {}",
                landing.repo
            ));
            continue;
        };
        let Some(run) = run else {
            lines.push(format!(
                "could not judge {words}: it has no last review run to read"
            ));
            continue;
        };
        let ended = match end_of(main, change, &run.head, |branch| {
            named.contains(&(landing.repo.clone(), branch.to_string()))
        }) {
            Ok(Some(end)) => end,
            Ok(None) => continue,
            Err(error) => {
                lines.push(format!("could not judge {words}: {}", error.text()));
                continue;
            }
        };
        let written = store.write(
            stamp,
            &format!("review ended {}", landing.id),
            |db| match &ended {
                End::Landed => record::record_landed(db, landing.id, run.id, stamp.at),
                End::Abandoned(why) => record::record_abandoned(db, landing.id, why, stamp.at),
            },
        );
        lines.push(match (written, ended) {
            (Ok(()), End::Landed) => {
                format!("closed {words} as landed: its commits are all on origin/main")
            }
            (Ok(()), End::Abandoned(why)) => format!("closed {words} as abandoned: {why}"),
            (Err(error), _) => format!("could not close {words}: {}", error.text()),
        });
    }
    Ok(lines)
}

/// The run of <landing>'s last review, else its latest review run.
pub(super) fn last_review(
    db: &rusqlite::Connection,
    landing: &LandingRow,
) -> Result<Option<record::RunRow>> {
    let runs = record::runs_of_landing(db, landing.id)?;
    Ok(match landing.reviewed_run {
        Some(reviewed) => runs.into_iter().find(|run| run.id == reviewed),
        None => runs.into_iter().rev().find(|run| run.kind == "review"),
    })
}

/// What a review landing's key names.
#[derive(Clone, Copy)]
enum Change<'a> {
    /// A branch of this name.
    Branch(&'a str),
    /// The commit its last review read, with no branch.
    Commit,
}

/// How <change> ends in the repo at <main>, whose last review read <head>, or
/// None when it still holds work. <kept> says whether an open item names a
/// branch.
fn end_of(
    main: &Path,
    change: Change,
    head: &str,
    kept: impl Fn(&str) -> bool,
) -> Result<Option<End>> {
    let unlanded = |rev: &str| -> Result<bool> {
        Ok(!waiting_to_land(main, rev)
            .map_err(Fail::Message)?
            .is_empty())
    };
    let branch = match change {
        Change::Branch(branch) => branch,
        Change::Commit => {
            return Ok(
                (crate::git::commit_exists(main, head)? && !unlanded(head)?).then_some(End::Landed)
            );
        }
    };
    let kept = kept(branch);
    if branch_exists(main, branch)? {
        return Ok((!unlanded(&format!("refs/heads/{branch}"))?).then_some(End::Landed));
    }
    if kept {
        return Ok(None);
    }
    if crate::git::commit_exists(main, head)? {
        if !unlanded(head)? {
            return Ok(Some(End::Landed));
        }
        if is_held(main, head)? {
            return Ok(None);
        }
    }
    Ok(Some(End::Abandoned(format!(
        "branch {branch} is gone from {}, nothing holds the commits the last review read, and no item keeps them",
        file_name(main)
    ))))
}

/// Whether a branch, remote branch or detached worktree holds <commit>.
fn is_held(main: &Path, commit: &str) -> Result<bool> {
    let refs = git_text(
        git(main).args([
            "for-each-ref",
            "--contains",
            commit,
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ]),
        "list the refs that hold a commit",
    )?;
    if !refs.trim().is_empty() {
        return Ok(true);
    }
    for listed in worktree_list(main)? {
        if listed.is_gone()? {
            note(format!(
                "git lists the worktree {}, whose folder is gone; it holds no commit of a review",
                listed.top.display()
            ));
            continue;
        }
        if listed.branch.is_none()
            && ask(
                &listed.top,
                &["merge-base", "--is-ancestor", commit, "HEAD"],
            )
            .map_err(Fail::Message)?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "ended_tests.rs"]
mod tests;
