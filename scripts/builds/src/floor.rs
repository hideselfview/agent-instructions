//! The free-space floor.
//!
//! Caps bound each folder, not the volume: a checkout with every platform
//! built is 45-52 GB, and the build volume shares its APFS pool with the main
//! disk. So `setup` keeps a free-space floor, and `prune` keeps the volume
//! above it ahead of time. Each deletes DerivedData's idle entries, then
//! retires the free side worktrees (free_worktrees.rs), the least recently
//! built first, then whole idle folders of the side worktrees no agent
//! claims and of a host's job worktrees no job claims, least recently written
//! first, never main's, whose builds stay warm on purpose. Then it deletes
//! the shared caches' entries that nothing wrote to lately, the least
//! recently written first, except sccache's. It goes on until the volume has the floor plus its margin
//! free, so the next build's writes don't take the volume under the floor
//! again at once. If it can't reach the floor it warns, naming the biggest
//! folders, and the build goes on. Only under the hard floor does setup fail, rather
//! than let the build run out of space halfway.
//!
//! The target and the checkouts' sizes, measured on 2026-12-08 on this Mac's
//! 460 GiB APFS container (the build volume shares it with the system and the
//! person's data): the target is 30 GiB of floor plus 20 GiB of margin,
//! beside the caches (sccache 31, xcode-cas 8, gradle 3 GiB). A side
//! worktree's folders take 5-17 GiB, and one that has built every app about
//! 30 GiB without the host `target` that the build copy rule deletes; the
//! floor deletes the idle ones, and when everything left is in use it warns,
//! so the person frees disk: a larger target would only delete more sooner.
//!
//! The caps and the target are set together: before a build, a folder gets
//! room for the most one of its last 10 builds grew it (units/room.rs), so a
//! cap below the folder's steady size plus that growth deletes the copies the
//! next build reuses, and the build compiles them again (the Android bridge's
//! 6.4 GiB growth against a 10 GiB cap and a 9.9 GiB folder recompiled all 454
//! crates; 17 GiB compiles none). The checkout sizes above hold only while
//! each cap is at least that sum.

use std::path::{Path, PathBuf};

use crate::cache_entries::Trimmed;
use crate::checkout::{Checkout, Root};
use crate::evict::{Recreate, Removal};
use crate::fail::Result;
use crate::free_worktrees::Retiring;
use crate::manifest::{SHARED_CACHES, build_dirs};
use crate::output::note;
use crate::places::FLOOR_IDLE_MINUTES;
use crate::prune::{Run, delete_folder, derived_data};
use crate::text::{human, local_minute};
use crate::tool::Tool;
use crate::usage::Measure;

/// A build folder the floor may delete, with what it takes.
struct Candidate {
    path: PathBuf,
    measured: Measure,
}

/// Is <checkout> one whose build folders the floor may delete: a side
/// worktree, or a job worktree on a host that no job claims? A folder that a
/// build uses or wrote to in the last FLOOR_IDLE_MINUTES stays (`Evicted::InUse`
/// and `written_within`), and a deleted folder builds again from sccache.
fn deletable(checkout: &Checkout) -> bool {
    checkout.is_side() || (checkout.is_job() && !checkout.job_claim_folder().exists())
}

/// The build folders the floor may delete, least recently written first:
/// every side worktree's and unclaimed job worktree's (`deletable`).
fn floor_candidates(tool: &Tool, roots: &[Root]) -> Result<Vec<Candidate>> {
    let mut paths = Vec::new();
    for root in roots {
        let Some(checkout) = &root.live else { continue };
        if !deletable(checkout) {
            continue;
        }
        for entry in build_dirs(&checkout.top)? {
            let folder = root.path.join(&entry.path);
            if folder.is_dir() {
                paths.push(folder);
            }
        }
    }
    let measured = tool.measure_all(&paths)?;
    let mut candidates: Vec<Candidate> = paths
        .into_iter()
        .zip(measured)
        .map(|(path, measured)| Candidate { path, measured })
        .collect();
    candidates.sort_by(|a, b| {
        a.measured
            .newest
            .unwrap_or(0)
            .cmp(&b.measured.newest.unwrap_or(0))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(candidates)
}

/// The volume's free space as the floor's deletions go: read again after
/// each deletion, or on a dry run, the first reading plus what each deletion
/// would free.
struct Free<'a> {
    tool: &'a Tool,
    run: Run,
    kib: u64,
}

impl Free<'_> {
    /// Counts a deletion that freed, or would free, <kib>.
    fn freed(&mut self, kib: u64) -> Result<()> {
        self.kib = if self.run.dry() {
            self.kib + kib
        } else {
            self.tool.free_kib()?
        };
        Ok(())
    }

    /// Reads the free space after a deletion that freed, or on a dry run
    /// would free, <kib> and left what it deleted in the trash, which it
    /// empties first.
    fn emptied(&mut self, kib: u64) -> Result<()> {
        if !self.run.dry() {
            crate::trash::empty_now(&self.tool.places, &self.tool.deleted)?;
        }
        self.freed(kib)
    }

    /// Deletes <path>, which takes <kib>, for <why>, waiting for the removal
    /// so the next reading counts it, or on a dry run says it would; a
    /// folder in use stays.
    fn delete(&mut self, path: &Path, kib: u64, recreate: Recreate, why: &str) -> Result<()> {
        let deleted = delete_folder(self.tool, path, self.run, why, recreate, Removal::Now, "");
        if deleted? {
            self.freed(kib)?;
        }
        Ok(())
    }
}

/// Deletes the shared caches' entries (cache_entries.rs) that nothing wrote
/// to in FLOOR_IDLE_MINUTES, the least recently written first, until the
/// volume has <target> free, and says how many it deleted from each cache.
/// It reads the free space again once the entries it deleted since the last
/// reading took what the volume lacked. An entry in use stays
/// (`cache_entries::delete`). sccache's cache has no entries: sccache bounds
/// its own size with its cap (`manifest::Bound::OwnCap`) and counts the files
/// it holds, so a file deleted behind it leaves its count above the folder's
/// size.
fn trim_caches(tool: &Tool, free: &mut Free, target: u64) -> Result<()> {
    let entries = crate::cache_entries::all_entries(tool)?;
    let held = crate::evict::HeldPaths::read(&tool.system)?;
    let mut trimmed: std::collections::BTreeMap<PathBuf, (usize, u64, usize)> = Default::default();
    let mut unread = 0;
    for entry in entries {
        if free.kib + unread >= target {
            free.freed(unread)?;
            unread = 0;
            if free.kib >= target {
                break;
            }
        }
        if tool.written_within(&entry.measured, FLOOR_IDLE_MINUTES) {
            continue;
        }
        let counts = trimmed.entry(entry.cache.clone()).or_default();
        match crate::cache_entries::delete(&entry.path, &held, free.run)? {
            Trimmed::Deleted => {
                counts.0 += 1;
                counts.1 += entry.measured.kib;
                unread += entry.measured.kib;
            }
            Trimmed::InUse => counts.2 += 1,
        }
    }
    free.freed(unread)?;
    for (cache, (count, kib, in_use)) in trimmed {
        if count > 0 {
            note(format!(
                "{} {} ({}) of the shared cache {} that nothing wrote to in {FLOOR_IDLE_MINUTES}m, the least recently written first",
                free.run.deleted(),
                crate::text::counted(count, "entry", "entries"),
                human(kib),
                cache.display()
            ));
        }
        if in_use > 0 {
            note(format!(
                "kept {} of the shared cache {} that a process or a writer's lock holds",
                crate::text::counted(in_use, "entry", "entries"),
                cache.display()
            ));
        }
    }
    Ok(())
}

/// Retires the free side worktrees among <roots>, the least recently built
/// first, until the volume has <target> free (free_worktrees.rs `Retiring`).
fn retire_free(tool: &Tool, roots: &[Root], free: &mut Free, target: u64) -> Result<()> {
    let retiring = Retiring::read(tool, roots)?;
    for worktree in retiring.free_worktrees(tool, roots)? {
        if free.kib >= target {
            break;
        }
        let root = worktree.checkout.build_root(&tool.places);
        let kib = tool.measure(&root)?.kib;
        if retiring.retire(tool, &worktree.checkout, free.run)? {
            free.emptied(kib)?;
        }
    }
    Ok(())
}

/// Brings the volume's free space up to the target, the floor plus its
/// margin, once it is under the target, waiting for each deletion so the
/// next free-space reading counts it: the trash, the roots of checkouts that
/// are gone, DerivedData's entries, the free side worktrees (`retire_free`),
/// then whole build folders of the checkouts, then the shared caches' idle entries (`trim_caches`), each
/// least recently written first and only when nothing is using it or wrote
/// to it lately. Says what it deleted and the free space
/// after. When everything left is in use, freshly written or kept and the
/// volume is still under the floor, it warns, naming the biggest folders.
/// Only the cleanup service calls this (cleanup.rs). A dry <run> deletes
/// nothing and says what it would delete.
pub fn keep_floor(tool: &Tool, roots: &[Root], run: Run) -> Result<()> {
    let floor = tool.rules.floor_kib;
    let target = tool.rules.floor_target_kib();
    let start = tool.free_kib()?;
    if start >= target {
        return Ok(());
    }
    let under = if start < floor {
        format!("the {} floor", human(floor))
    } else {
        format!(
            "the {} floor plus its {} margin",
            human(floor),
            human(tool.rules.floor_margin_kib)
        )
    };
    let doing = if run.dry() {
        "a real run would delete"
    } else {
        "deleting"
    };
    note(format!(
        "the build volume has {} free, under {under}; {doing} idle DerivedData entries, then free side worktrees, the least recently built first, then whole idle build folders of the side worktrees and unclaimed job worktrees, least recently written first, then the shared caches' entries that nothing wrote to in {FLOOR_IDLE_MINUTES}m, least recently written first, until it has {} free",
        human(start),
        human(target)
    ));
    let mut free = Free {
        tool,
        run,
        kib: start,
    };
    if !run.dry() {
        // Folders already renamed into the trash still hold their space until
        // the background removal finishes.
        crate::trash::empty_now(&tool.places, &tool.deleted)?;
        free.kib = tool.free_kib()?;
    }
    let gone: Vec<&Root> = roots.iter().filter(|root| root.live.is_none()).collect();
    let gone_paths: Vec<PathBuf> = gone.iter().map(|root| root.path.clone()).collect();
    let gone_measures = if free.kib >= target {
        Vec::new()
    } else {
        tool.measure_all(&gone_paths)?
    };
    for (root, measured) in gone.into_iter().zip(gone_measures) {
        if free.kib >= target {
            break;
        }
        let why = format!("{}; its checkout is gone", human(measured.kib));
        free.delete(&root.path, measured.kib, Recreate::No, &why)?;
    }
    let entries = if free.kib >= target {
        Vec::new()
    } else {
        derived_data(tool)?.1
    };
    for entry in entries {
        if free.kib >= target {
            break;
        }
        let measured = Measure {
            kib: entry.kib,
            newest: Some(entry.newest),
        };
        if tool.written_within(&measured, FLOOR_IDLE_MINUTES) {
            continue;
        }
        let why = format!(
            "{}, last write {}; a DerivedData entry",
            human(entry.kib),
            local_minute(entry.newest)
        );
        free.delete(&entry.path, entry.kib, Recreate::No, &why)?;
    }
    if free.kib < target {
        retire_free(tool, roots, &mut free, target)?;
    }
    for candidate in floor_candidates(tool, roots)? {
        if free.kib >= target {
            break;
        }
        if candidate.measured.kib <= 1024
            || tool.written_within(&candidate.measured, FLOOR_IDLE_MINUTES)
        {
            continue;
        }
        let why = format!(
            "{}, last write {}; its next build refills it",
            human(candidate.measured.kib),
            local_minute(candidate.measured.newest.unwrap_or(0))
        );
        free.delete(&candidate.path, candidate.measured.kib, Recreate::Yes, &why)?;
    }
    if free.kib < target {
        trim_caches(tool, &mut free, target)?;
    }
    let free = free.kib;
    note(format!(
        "{} {}; the build volume {} {} free, against a target of {}",
        if run.dry() {
            "would free about"
        } else {
            "freed"
        },
        human(free.saturating_sub(start)),
        if run.dry() { "would have" } else { "has" },
        human(free),
        human(target)
    ));
    if free >= floor {
        return Ok(());
    }
    let mut lines = vec![format!(
        "builds: warning: the build volume {} {} free after this cleanup, under the {} floor; under {} builds stop.",
        if run.dry() { "would have" } else { "has" },
        human(free),
        human(floor),
        human(tool.rules.hard_floor_kib)
    )];
    lines.push(format!(
        "Every build folder and DerivedData entry left is in use, was written in the last {FLOOR_IDLE_MINUTES}m, or is main's, which stays warm. The biggest the floor may delete:"
    ));
    let mut biggest = floor_candidates(tool, roots)?;
    biggest.sort_by(|a, b| {
        b.measured
            .kib
            .cmp(&a.measured.kib)
            .then_with(|| b.path.cmp(&a.path))
    });
    for candidate in biggest.iter().take(8) {
        lines.push(format!(
            "    {}  {}",
            human(candidate.measured.kib),
            candidate.path.display()
        ));
    }
    let derived = tool.places.derived_data();
    let mut warm = Vec::new();
    for root in roots {
        if root.live.as_ref().is_some_and(Checkout::is_main) {
            warm.push(root.path.clone());
        }
    }
    let caches: Vec<PathBuf> = SHARED_CACHES
        .iter()
        .map(|cache| tool.places.caches().join(cache.name))
        .filter(|dir| dir.is_dir())
        .collect();
    let mut asked = vec![derived.clone()];
    asked.extend(warm.iter().cloned());
    asked.extend(caches.iter().cloned());
    let mut kib = tool
        .measure_all(&asked)?
        .into_iter()
        .map(|measured| measured.kib);
    let derived_kib = kib.next().expect("measured");
    if derived.is_dir() {
        lines.push(format!(
            "    {}  {} (entries in use or written lately)",
            human(derived_kib),
            derived.display()
        ));
    }
    lines.push("Kept warm:".to_string());
    for path in &warm {
        lines.push(format!(
            "    {}  {}",
            human(kib.next().expect("measured")),
            path.display()
        ));
    }
    lines.push(format!(
        "Shared caches, whose entries the floor deletes once nothing wrote to them for {FLOOR_IDLE_MINUTES}m:"
    ));
    for dir in &caches {
        lines.push(format!(
            "    {}  {}",
            human(kib.next().expect("measured")),
            dir.display()
        ));
    }
    lines.push(
        "Retire finished side worktrees (builds retire), or delete idle build folders (builds prune --idle <minutes>)."
            .to_string(),
    );
    crate::output::warn(lines.join("\n"));
    Ok(())
}

#[cfg(test)]
#[path = "floor_tests.rs"]
mod tests;
