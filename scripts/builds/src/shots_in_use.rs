//! The cached shots runs (shots_cache.rs) that a branch waiting to land still
//! needs. A branch with commits origin/main lacks lands only when its takes
//! (`builds shots take`) compare with the run of their merge base, and
//! `builds land` reads the runs of the takes that cover the branch
//! (shots_landing.rs). So a branch names two runs for each prefix it took:
//! the run of the take's commit, and the run of that commit's merge base with
//! origin/main, which the run compared with, made in any environment. The cap
//! never deletes a run that a branch names (capped_store.rs `Kept::InUse`).
//!
//! Which takes a branch made is in the project's store (shots_records.rs);
//! which branches wait to land is in git.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use rusqlite::Connection;

use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::side_git::MainCopies;

/// The folder of each cached run that a branch names, with the branches that
/// name it.
pub type Named = BTreeMap<PathBuf, BTreeSet<String>>;

/// The runs of <repo> that a branch waiting to land names, through the takes
/// that every project that holds <repo> records, since the repo has one folder
/// of cached runs; nothing when no project's store holds <repo>, which records
/// no takes.
pub fn named(places: &Places, repo: &str) -> Result<Named> {
    let mut named = Named::new();
    let mut source = None;
    for path in crate::lists::store::databases_holding(places, repo)? {
        let Some(conn) = crate::db::open_reader(&path)? else {
            continue;
        };
        let source = match &source {
            Some(source) => source,
            None => source.insert(crate::checkout::local_source(places, repo)?),
        };
        for (folder, branches) in named_in(places, repo, source, &conn)? {
            named.entry(folder).or_default().extend(branches);
        }
    }
    Ok(named)
}

/// `named`, reading the branches from the checkout <source> and the takes
/// from the database open as <conn>.
pub fn named_in(places: &Places, repo: &str, source: &Path, conn: &Connection) -> Result<Named> {
    let waiting = waiting_branches(source)?;
    let mut named = Named::new();
    let Some(since) = waiting.values().min() else {
        return Ok(named);
    };
    // Of each taken commit: its merge base with origin/main, and the apps of
    // its own `.shots`, which the take chose its prefix's app from.
    let mut taken: HashMap<String, (Option<String>, Vec<Lane>)> = HashMap::new();
    for crate::shots_records::Ran { take, at } in
        crate::shots_records::takes_since(conn, repo, *since)?
    {
        match waiting.get(&take.branch) {
            Some(first) if at >= *first => {}
            _ => continue,
        }
        // Land counts no take of a commit git does not have.
        if !crate::git::commit_exists(source, &take.commit)? {
            note(format!(
                "the take of {} of {} built {}, which git does not have in {}, so no run is kept for it",
                take.prefix,
                take.branch,
                take.commit,
                source.display()
            ));
            continue;
        }
        if !taken.contains_key(&take.commit) {
            let base = crate::git::merge_base(source, &take.commit)?;
            let base = (base != take.commit).then_some(base);
            let lanes = crate::shots_config::lanes_at(source, &take.commit)?;
            taken.insert(take.commit.clone(), (base, lanes));
        }
        let (base, lanes) = &taken[&take.commit];
        let lane = crate::shots_config::lane_of(lanes, &take.prefix)?;
        let versions = crate::shots_program::versions(lane.platform());
        for commit in std::iter::once(&take.commit).chain(base.as_ref()) {
            for folder in crate::shots_cache::covering_folders(
                places,
                repo,
                commit,
                lane,
                &take.prefix,
                versions,
            )? {
                named.entry(folder).or_default().insert(take.branch.clone());
            }
        }
    }
    Ok(named)
}

/// Each local branch of <source> that holds commits origin/main lacks, with
/// the author time of its first such commit, which a take of the branch ran
/// after.
fn waiting_branches(source: &Path) -> Result<BTreeMap<String, i64>> {
    let branches: Vec<String> = crate::unlanded::unmerged_branches(source)?
        .into_iter()
        .map(|(branch, _)| branch)
        .collect();
    if branches.is_empty() {
        return Ok(BTreeMap::new());
    }
    let copies = MainCopies::all(source).map_err(fail::Fail::Message)?;
    let found = crate::checkout::parallel_map(&branches, |branch| {
        crate::side_git::waiting_to_land_beside(source, &format!("refs/heads/{branch}"), &copies)
    });
    let mut waiting = BTreeMap::new();
    for (branch, commits) in branches.iter().zip(found) {
        let commits = commits.map_err(fail::Fail::Message)?;
        if let Some(first) = commits.iter().map(|commit| commit.authored).min() {
            waiting.insert(branch.clone(), first);
        }
    }
    Ok(waiting)
}

#[cfg(test)]
#[path = "shots_in_use_tests.rs"]
mod tests;
