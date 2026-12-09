//! Free side worktrees: ones nobody holds and no work is left in. `builds new`
//! hands one out before adding another, and `builds fix` and `builds prune`
//! retire them, so they don't pile up. A new worktree costs seconds, because
//! `builds new` fills its host `target` with a clone of a warm checkout's
//! (warm.rs), so a free worktree keeps nothing worth a wait.
//!
//! A side worktree is free when it has no claim, no agent that builds started
//! still runs in it, and nothing keeps it
//! (kept.rs): no item of any project runs or is kept in it, its tree is
//! clean and has no scratch board, no `git commit` runs there, origin/main has every commit on its
//! HEAD, and no branch it left since its last claim began holds work that
//! only that branch has. `builds release` removes a claim on less: another
//! branch's copy of a commit on HEAD is enough for it, since the worktree
//! stays on its branch. Landing rebases, so `side_git` compares commits by
//! patch (`git cherry`), not by hash. main is no side worktree, so it is
//! never free: the person's builds stay warm in
//! them.

use std::path::Path;

use crate::checkout::{Checkout, Root};
use crate::claim::Claim;
use crate::fail;
use crate::fail::Result;
use crate::health::places_of;
use crate::lists::Lists;
use crate::output::note;
use crate::procs::{BUILD_NAMES, GitCommits, Processes, build_processes};
use crate::prune::Run;
use crate::tool::Tool;
use crate::worktree::{Retired, retire_checkout};

/// The worktrees and folders where an agent that builds started still runs,
/// in any project. An agent keeps running after it lands, to write its
/// report, and `builds release` has by then removed its claim, so the claim
/// alone does not say that the agent still works in the folder.
pub(crate) fn occupied_folders(tool: &Tool) -> Result<Vec<String>> {
    let running = crate::claude_sessions::running_sessions(&tool.places)?;
    let mut folders = Vec::new();
    if running.is_empty() {
        return Ok(folders);
    }
    for store in crate::lists::store::stores(&tool.places)? {
        let Some(conn) = crate::db::open_reader(&store.database())? else {
            fail!(
                "{} lost its schema or its file while builds read the running agents",
                store.database().display()
            );
        };
        for agent in crate::agent_record::read_all(&conn)? {
            if !running.iter().any(|run| run.session_id == agent.session) {
                continue;
            }
            folders.extend(agent.folders().map(str::to_string));
        }
    }
    Ok(folders)
}

/// Does an agent run in <checkout>, given <occupied>, the folders where agents
/// run?
pub(crate) fn is_occupied(checkout: &Checkout, occupied: &[String]) -> bool {
    let top = checkout.top.to_string_lossy();
    occupied.iter().any(|folder| *folder == *top)
}

/// Is the side worktree <checkout> free, given <every> project's lists,
/// <commits>, the `git commit`s that run, and <occupied>, the folders where
/// agents run?
fn is_free(
    checkout: &Checkout,
    every: &[Lists],
    commits: &GitCommits,
    occupied: &[String],
) -> Result<bool> {
    Ok(Claim::read(&checkout.claim_file())?.is_none()
        && !is_occupied(checkout, occupied)
        && crate::kept::read(every, checkout, commits)?.is_empty())
}

/// The first free side worktree of <main>'s repo, by path; origin/main must be
/// fetched. Nothing here changes a worktree, so a worktree it passes over
/// stays as it was.
pub fn find_free(tool: &Tool, main: &Path) -> Result<Option<Checkout>> {
    let every = crate::lists::store::every_lists(&tool.places)?;
    let commits = crate::procs::git_commits(&Processes::read()?);
    let occupied = occupied_folders(tool)?;
    let mut tops = crate::checkout::worktrees_of(main)?;
    tops.sort();
    for top in tops {
        let Some(checkout) = Checkout::at(&top)? else {
            continue;
        };
        if !checkout.is_side() || checkout.top != top {
            continue;
        }
        if is_free(&checkout, &every, &commits, &occupied)? {
            return Ok(Some(checkout));
        }
    }
    Ok(None)
}

/// Retires each free side worktree among <roots> that no build process
/// uses: no claim, nothing that keeps it (kept.rs). It never retires main,
/// side-1 (the repo's long-lived side worktree) or a claimed
/// worktree, and it keeps the worktrees whose HEAD has commits missing from
/// origin/main (health lists them). It holds the picking lock of the repo
/// while it checks and removes a worktree, so `builds new` never claims one
/// that is going.
pub fn retire_free(tool: &Tool, roots: &[Root], run: Run) -> Result<()> {
    let places = places_of(roots);
    let every = crate::lists::store::every_lists(&tool.places)?;
    let processes = Processes::read()?;
    let commits = crate::procs::git_commits(&processes);
    let builds = build_processes(&processes, &places, &BUILD_NAMES);
    let occupied = occupied_folders(tool)?;
    for root in roots {
        let Some(checkout) = &root.live else { continue };
        if !checkout.is_side() {
            continue;
        }
        // Each repo's long-lived side worktree stays, free or not.
        if checkout.name() == "side-1" {
            continue;
        }
        let Some(place) = places.iter().position(|p| p.root == root.path) else {
            continue;
        };
        if builds.iter().any(|b| b.place == place) {
            continue;
        }
        if !is_free(checkout, &every, &commits, &occupied)? {
            continue;
        }
        // Free a moment ago: check again under the lock, which `builds new`
        // holds from picking a worktree to claiming it. Taking the lock
        // first would create its file in the repo's git dir for every
        // claimed worktree health looks at.
        let picking = crate::worktree::lock_picking(&checkout.main)?;
        if !is_free(checkout, &every, &commits, &occupied)? {
            continue;
        }
        if run.dry() {
            note(format!("would retire {} (free)", checkout.top.display()));
        } else {
            // The worktree is gone either way. A root a process uses stays
            // for the prune of gone checkouts, and the cleanup goes on.
            if let Retired::RootInUse(root) = retire_checkout(tool, checkout, &picking, &occupied)?
            {
                note(format!(
                    "retired {}; a process uses its build root {}, which a later cleanup deletes",
                    checkout.top.display(),
                    root.display()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "free_worktrees_tests.rs"]
mod tests;
