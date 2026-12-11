//! Free side worktrees: ones nobody holds and no work is left in. `builds new`
//! hands out the free one that built most recently before adding another, so
//! its build folders start the next work warm. A free worktree keeps its
//! build folders, and its job worktrees on the hosts keep theirs: only the
//! floor (floor.rs) retires free worktrees, the least recently built first,
//! when the volume is under it.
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

use std::path::{Path, PathBuf};

use crate::checkout::{Checkout, Root};
use crate::claim::Claim;
use crate::fail;
use crate::fail::Result;
use crate::health::places_of;
use crate::lists::Lists;
use crate::output::note;
use crate::procs::{BUILD_NAMES, BuildProcess, GitCommits, Place, Processes, build_processes};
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

/// When <checkout> last built: the newest write in its build folders (the
/// folders of its `.build-dirs` in its build root), or None when it has none
/// that holds a file.
pub(crate) fn last_build(tool: &Tool, checkout: &Checkout) -> Result<Option<i64>> {
    let root = checkout.build_root(&tool.places);
    let folders: Vec<PathBuf> = crate::manifest::build_dirs(&checkout.top)?
        .into_iter()
        .map(|entry| root.join(entry.path))
        .filter(|folder| folder.is_dir())
        .collect();
    Ok(tool
        .measure_all(&folders)?
        .into_iter()
        .filter_map(|measured| measured.newest)
        .max())
}

/// The free side worktree of <main>'s repo that built most recently
/// (`last_build`), the first by path among those that built at the same
/// moment or never; origin/main must be fetched. Nothing here changes a
/// worktree, so a worktree it passes over stays as it was.
pub fn find_free(tool: &Tool, main: &Path) -> Result<Option<Checkout>> {
    let every = crate::lists::store::every_lists(&tool.places)?;
    let commits = crate::procs::git_commits(&Processes::read()?);
    let occupied = occupied_folders(tool)?;
    let mut tops = crate::checkout::worktrees_of(main)?;
    tops.sort();
    let mut warmest: Option<(Option<i64>, Checkout)> = None;
    for top in tops {
        let Some(checkout) = Checkout::at(&top)? else {
            continue;
        };
        if !checkout.is_side() || checkout.top != top {
            continue;
        }
        if !is_free(&checkout, &every, &commits, &occupied)? {
            continue;
        }
        let built = last_build(tool, &checkout)?;
        if warmest.as_ref().is_none_or(|(best, _)| built > *best) {
            warmest = Some((built, checkout));
        }
    }
    Ok(warmest.map(|(_, checkout)| checkout))
}

/// A free side worktree the floor may retire, and when it last built
/// (`last_build`).
pub struct FreeWorktree {
    pub checkout: Checkout,
    pub built: Option<i64>,
}

/// What the floor reads once to retire free side worktrees: every project's
/// lists, the `git commit`s and build processes that run, and the folders
/// where agents run.
pub struct Retiring {
    every: Vec<Lists>,
    commits: GitCommits,
    places: Vec<Place>,
    builds: Vec<BuildProcess>,
    occupied: Vec<String>,
}

impl Retiring {
    /// Reads what retiring the free worktrees among <roots> checks.
    pub fn read(tool: &Tool, roots: &[Root]) -> Result<Retiring> {
        let places = places_of(roots);
        let processes = Processes::read()?;
        Ok(Retiring {
            every: crate::lists::store::every_lists(&tool.places)?,
            commits: crate::procs::git_commits(&processes),
            builds: build_processes(&processes, &places, &BUILD_NAMES),
            places,
            occupied: occupied_folders(tool)?,
        })
    }

    /// Is <checkout>, at <root>, a side worktree the floor may retire: free,
    /// not side-1 (each repo's long-lived side worktree), and with no build
    /// process using its build root?
    fn retirable(&self, root: &Root, checkout: &Checkout) -> Result<bool> {
        if !checkout.is_side() || checkout.name() == "side-1" {
            return Ok(false);
        }
        let Some(place) = self.places.iter().position(|p| p.root == root.path) else {
            return Ok(false);
        };
        if self.builds.iter().any(|b| b.place == place) {
            return Ok(false);
        }
        is_free(checkout, &self.every, &self.commits, &self.occupied)
    }

    /// Is the worktree <checkout> free: unclaimed, with no agent in it and
    /// nothing that keeps it, and, for a job worktree, with no job's claim?
    pub fn is_free(&self, checkout: &Checkout) -> Result<bool> {
        Ok(
            is_free(checkout, &self.every, &self.commits, &self.occupied)?
                && !(checkout.is_job() && checkout.job_claim_folder().exists()),
        )
    }

    /// Does a claim, an agent that builds started, or a job hold <checkout>?
    pub fn in_use(&self, checkout: &Checkout) -> Result<bool> {
        Ok(Claim::read(&checkout.claim_file())?.is_some()
            || is_occupied(checkout, &self.occupied)
            || (checkout.is_job() && checkout.job_claim_folder().exists()))
    }

    /// The side worktrees among <roots> the floor may retire, the least
    /// recently built first (one that never built first of all).
    pub fn free_worktrees(&self, tool: &Tool, roots: &[Root]) -> Result<Vec<FreeWorktree>> {
        let mut free = Vec::new();
        for root in roots {
            let Some(checkout) = &root.live else { continue };
            if self.retirable(root, checkout)? {
                free.push(FreeWorktree {
                    built: last_build(tool, checkout)?,
                    checkout: checkout.clone(),
                });
            }
        }
        free.sort_by(|a, b| {
            a.built
                .cmp(&b.built)
                .then_with(|| a.checkout.top.cmp(&b.checkout.top))
        });
        Ok(free)
    }

    /// Retires <checkout>, which `free_worktrees` listed, once it is still
    /// free under the repo's picking lock, which `builds new` holds from
    /// picking a worktree to claiming it, so `builds new` never claims one
    /// that is going. Returns whether it retired it, or on a dry run would.
    /// A build root a process uses stays, which it says, for a later
    /// cleanup's prune of gone checkouts.
    pub fn retire(&self, tool: &Tool, checkout: &Checkout, run: Run) -> Result<bool> {
        let picking = crate::worktree::lock_picking(&checkout.main)?;
        if !is_free(checkout, &self.every, &self.commits, &self.occupied)? {
            return Ok(false);
        }
        if run.dry() {
            note(format!("would retire {} (free)", checkout.top.display()));
            return Ok(true);
        }
        if let Retired::RootInUse(root) = retire_checkout(tool, checkout, &picking, &self.occupied)?
        {
            note(format!(
                "retired {}; a process uses its build root {}, which a later cleanup deletes",
                checkout.top.display(),
                root.display()
            ));
        }
        Ok(true)
    }
}

#[cfg(test)]
#[path = "free_worktrees_tests.rs"]
mod tests;
