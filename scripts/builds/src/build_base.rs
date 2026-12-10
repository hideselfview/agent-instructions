//! The build base: one commit of origin/main for each repo, stored in builds'
//! state beside the lists (not in the repo), that app builds and new branches
//! share. Branches that start from the same base, or that `builds app-build`
//! rebases onto it, share the stored steps whose keys cover the commit they
//! build on (`stored` lines of `.app-build`), so builds that start close
//! together compile one bridge, not one each.
//!
//! The base moves to origin/main only when a branch needs a newer one: a
//! branch that holds commits of origin/main past the base (`plan`), or an
//! item that waits on work that landed past it (`move_for_waits`). It never
//! moves backward, and a rebase that conflicts moves nothing.

use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};
use crate::places::Places;

/// origin/main as the repo has fetched it.
const MAIN: &str = "refs/remotes/origin/main";

/// The file that names <repo>'s build base, beside the stores' folder.
fn file(places: &Places, repo: &str) -> PathBuf {
    places.lists.with_file_name("build-bases").join(repo)
}

/// The commit <rev> names in the repo of <top>; fails when it names none.
fn commit_of(top: &Path, rev: &str) -> Result<String> {
    match crate::git::resolve_revision(top, &format!("{rev}^{{commit}}"))? {
        Some(commit) => Ok(commit),
        None => crate::fail!("{rev} names no commit in {}", top.display()),
    }
}

/// The commit that the file <path> names as <repo>'s build base: None when
/// the file does not exist, and a failure when it cannot be read.
fn stored(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim().to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => crate::fail!("reading {}: {error}", path.display()),
    }
}

/// <repo>'s build base, a commit of the repo of <top>. A repo with no base
/// yet starts at origin/main as the repo has fetched it. A stored base that
/// names no commit of the repo is replaced by origin/main, and builds says so.
pub fn current(places: &Places, repo: &str, top: &Path) -> Result<String> {
    if let Some(base) = stored(&file(places, repo))? {
        if crate::git::commit_exists(top, &base)? {
            return Ok(base);
        }
        crate::output::note(format!(
            "{repo}'s stored build base {base:?} names no commit of the repo, so builds replaces it with origin/main"
        ));
    }
    move_to_main(places, repo, top)
}

/// Moves <repo>'s build base to origin/main as the repo of <top> has fetched
/// it, and returns the base. A base already at or past that commit stays: the
/// base never moves backward.
pub fn move_to_main(places: &Places, repo: &str, top: &Path) -> Result<String> {
    let main = commit_of(top, MAIN)?;
    let path = file(places, repo);
    let folder = path.parent().expect("a base file has a folder");
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    let lock_path = path.with_extension("lock");
    let lock = crate::flock::open_creating(&lock_path)?;
    crate::flock::lock(&lock, libc::LOCK_EX, &lock_path)?;
    if let Some(base) = stored(&path)?
        && crate::git::commit_exists(top, &base)?
        && crate::git::is_ancestor(top, &main, &base)?
    {
        return Ok(base);
    }
    let partial = path.with_extension("new");
    std::fs::write(&partial, format!("{main}\n"))
        .context(|| format!("writing {}", partial.display()))?;
    std::fs::rename(&partial, &path).context(|| format!("replacing {}", path.display()))?;
    Ok(main)
}

/// What a branch rebases onto.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// The commit to rebase onto: the build base, or origin/main when the
    /// branch needs a newer base.
    pub target: String,
    /// The branch holds commits of origin/main past the build base, so
    /// the base moves to origin/main once the branch is on it.
    pub moves_base: bool,
    /// How many commits of <target> the branch lacks.
    pub lacking: usize,
}

/// Where the branch <branch> of the repo of <top> belongs, once the repo has
/// fetched origin: on the build base when the branch starts at or before it,
/// else on origin/main, which becomes the new base.
pub fn plan(places: &Places, repo: &str, top: &Path, branch: &str) -> Result<Plan> {
    let base = current(places, repo, top)?;
    let tip = format!("refs/heads/{branch}");
    let main = commit_of(top, MAIN)?;
    let merge_base = crate::git::text(top, &["merge-base", &tip, &main])?
        .trim()
        .to_string();
    let moves_base = !crate::git::is_ancestor(top, &merge_base, &base)?;
    let target = if moves_base { main } else { base };
    let count = crate::git::text(top, &["rev-list", "--count", &format!("{tip}..{target}")])?;
    let Ok(lacking) = count.trim().parse() else {
        crate::fail!(
            "git rev-list --count printed {count:?} in {}",
            top.display()
        );
    };
    Ok(Plan {
        target,
        moves_base,
        lacking,
    })
}

/// Moves <repo>'s build base to origin/main when one of the commits <landed>,
/// which items that the new work waits on landed, is a commit of the repo that
/// the base lacks, so the new branch has what it waits on. Returns whether the
/// base moved.
pub fn move_for_waits(places: &Places, repo: &str, top: &Path, landed: &[String]) -> Result<bool> {
    let base = current(places, repo, top)?;
    for sha in landed {
        // A commit this repo lacks landed in another repo of the project.
        if crate::git::commit_exists(top, sha)? && !crate::git::is_ancestor(top, sha, &base)? {
            let moved = move_to_main(places, repo, top)?;
            return Ok(moved != base);
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "build_base_tests.rs"]
mod tests;
