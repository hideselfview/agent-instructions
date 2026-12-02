//! Cargo's git checkouts (<cargo home>/git/checkouts/<repo>-<hash>/<commit>),
//! one per commit any build fetched, which cargo never deletes: every coven pin
//! bump in bae adds one.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::remove;
use crate::fail::Result;
use crate::output::note;
use crate::prune::Run;
use crate::text::{counted, human_bytes};
use crate::usage::{Seen, bytes_with};

/// The git commits <lockfiles> (Cargo.lock files) pin: each
/// `source = "git+...#<sha>"` line.
fn pinned_revisions(lockfiles: &[PathBuf]) -> Result<HashSet<String>> {
    let mut pinned = HashSet::new();
    for lockfile in lockfiles {
        let text = match std::fs::read_to_string(lockfile) {
            Ok(text) => text,
            Err(error) if crate::fail::gone(&error) => continue,
            Err(error) => crate::fail!("reading {}: {error}", lockfile.display()),
        };
        for line in text.lines() {
            let Some(source) = line
                .strip_prefix("source = \"git+")
                .and_then(|rest| rest.strip_suffix('"'))
            else {
                continue;
            };
            let Some((before, sha)) = source.split_once('#') else {
                continue;
            };
            if before.contains('"')
                || sha.len() != 40
                || !sha
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                continue;
            }
            pinned.insert(sha.to_string());
        }
    }
    Ok(pinned)
}

/// Deletes each checkout no Cargo.lock that <lockfiles> returns pins, while
/// holding cargo's package cache locks, which a cargo checking one out holds.
/// <lockfiles> runs after the locks are taken: a cargo that checked out a
/// commit before the locks were free has already written the Cargo.lock that
/// pins it, so a list read earlier would miss that commit and delete its
/// checkout under the build. It returns None to keep every checkout. The git
/// databases (git/db) stay: cargo checks a commit out of them again in
/// seconds. Returns the KiB freed.
pub fn prune_git_checkouts(
    cargo_home: &Path,
    run: Run,
    lockfiles: impl FnOnce() -> Result<Option<Vec<PathBuf>>>,
) -> Result<u64> {
    let checkouts = cargo_home.join("git").join("checkouts");
    if !super::is_folder(&checkouts)? {
        return Ok(0);
    }
    let mut locks = Vec::new();
    if !run.dry() {
        for name in [".package-cache", ".package-cache-mutate"] {
            match crate::flock::try_lock_creating(&cargo_home.join(name), libc::LOCK_EX)? {
                Some(lock) => locks.push(lock),
                None => {
                    note(format!(
                        "kept cargo's git checkouts in {}: a cargo holds its package cache",
                        checkouts.display()
                    ));
                    return Ok(0);
                }
            }
        }
    }
    let Some(lockfiles) = lockfiles()? else {
        return Ok(0);
    };
    let pinned = pinned_revisions(&lockfiles)?;
    let mut repos = super::names_in(&checkouts)?;
    repos.sort();
    let mut unpinned = Vec::new();
    for repo in repos {
        let repo_dir = checkouts.join(&repo);
        if !super::is_folder(&repo_dir)? {
            continue;
        }
        let mut shorts = super::names_in(&repo_dir)?;
        shorts.sort();
        for short in shorts {
            let path = repo_dir.join(&short);
            if super::is_folder(&path)? && !pinned.iter().any(|sha| sha.starts_with(&short)) {
                unpinned.push(path);
            }
        }
    }
    let seen = Seen::default();
    let mut size = 0;
    for path in &unpinned {
        size += bytes_with(&seen, path)?;
    }
    if !unpinned.is_empty() {
        if !run.dry() {
            for path in &unpinned {
                remove(path)?;
            }
        }
        note(format!(
            "{} {} no Cargo.lock pins from {} ({})",
            run.deleted(),
            counted(unpinned.len(), "git checkout", "git checkouts"),
            checkouts.display(),
            human_bytes(size)
        ));
    }
    drop(locks);
    Ok(size / 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cargo that checks a commit out and writes the Cargo.lock that pins it
    /// while the prune waits for the package cache locks: the prune reads the
    /// lockfiles only once it holds them, so it keeps that checkout.
    #[test]
    fn a_commit_pinned_while_the_locks_were_taken_keeps_its_checkout() {
        let scratch = crate::testing::Scratch::new("git-checkouts-pinned-late");
        let home = scratch.dir.join("cargo");
        let sha = "c".repeat(40);
        let checkout = home.join("git/checkouts/dep-1").join(&sha[..7]);
        std::fs::create_dir_all(&checkout).unwrap();
        let lockfile = scratch.dir.join("Cargo.lock");
        std::fs::write(&lockfile, "").unwrap();
        let lock_path = lockfile.clone();
        let freed = prune_git_checkouts(&home, Run::Real, || {
            for name in [".package-cache", ".package-cache-mutate"] {
                assert!(
                    crate::flock::try_lock_creating(&home.join(name), libc::LOCK_EX)
                        .unwrap()
                        .is_none(),
                    "{name} was not held when the lockfiles were read"
                );
            }
            std::fs::write(
                &lock_path,
                format!("source = \"git+https://example.com/dep#{sha}\"\n"),
            )
            .unwrap();
            Ok(Some(vec![lock_path.clone()]))
        })
        .unwrap();
        assert_eq!(freed, 0);
        assert!(checkout.exists(), "the pinned checkout was deleted");
    }
}
