//! The free-space floor.
//!
//! Caps bound each folder, not the volume: a checkout with every platform
//! built is 45-52 GB, and the build volume shares its APFS pool with the main
//! disk. So `setup` keeps a free-space floor, and `prune` keeps the volume
//! above it ahead of time. Each deletes DerivedData's idle entries, then the
//! incremental folders nothing wrote to for FLOOR_INCREMENTAL_IDLE_MINUTES in
//! every checkout, then whole idle folders of the side worktrees no agent
//! claims and of a host's job worktrees no job claims, least recently written
//! first, never main's or an app checkout's own lane's, whose builds stay warm
//! on purpose. Then it deletes what the shared caches hold that nothing wrote
//! to lately, except sccache's, and last, in prune only, it removes the app checkouts no build
//! holds, the one no build used for longest first, keeping each lane's last:
//! a removed checkout is lane capacity that builds adds again only on a host
//! with room. It goes on until the volume has the floor plus its margin
//! free, so the next build's writes don't take the volume under the floor
//! again at once. If it can't reach the floor it warns, naming the biggest
//! folders and the next app checkout it would remove and why it did not,
//! and the build goes on. Only under the hard floor does setup fail, rather
//! than let the build run out of space halfway.
//!
//! The target and the checkouts' sizes, measured on 2026-12-08 on this Mac's
//! 460 GiB APFS container (the build volume shares it with the system and the
//! person's data): the target is 30 GiB of floor plus 20 GiB of margin. The
//! lanes use at most 3 Mac checkouts (about 30, 28 and 29 GiB without the
//! host `target` that the build copy rule deletes), 1 iOS checkout (26 GiB)
//! and 1 Android checkout (19 GiB): about 132 GiB once warm, beside the
//! caches (sccache 31, xcode-cas 8, gradle 3 GiB). Side worktrees' folders
//! (5-17 GiB each) go before any app checkout, so the target holds without
//! removing a checkout while the side worktrees and caches cover what it
//! lacks. When they do not, the floor removes only a checkout no build used
//! in the last day (`lane_size::WARM_SECONDS`) and otherwise warns, so the
//! person frees disk or the lanes shrink: a larger target would only delete
//! more sooner.
//!
//! The caps and the target are set together: before a build, a folder gets
//! room for the most one of its last 10 builds grew it (units/room.rs), so a
//! cap below the folder's steady size plus that growth deletes the copies the
//! next build reuses, and the build compiles them again (the Android bridge's
//! 6.4 GiB growth against a 10 GiB cap and a 9.9 GiB folder recompiled all 454
//! crates; 17 GiB compiles none). The checkout sizes above hold only while
//! each cap is at least that sum.

use std::path::{Path, PathBuf};

use crate::checkout::{Checkout, Root};
use crate::evict::{Evicted, Recreate, Removal};
use crate::fail::Result;
use crate::manifest::{SHARED_CACHES, SharedCache, build_dirs};
use crate::output::note;
use crate::places::FLOOR_IDLE_MINUTES;
use crate::prune::{Run, delete_folder, derived_data, replace_cache};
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
/// every side worktree's and unclaimed job worktree's (`deletable`), and every app
/// checkout's but those its lane builds into.
fn floor_candidates(tool: &Tool, roots: &[Root]) -> Result<Vec<Candidate>> {
    let mut paths = Vec::new();
    for root in roots {
        let Some(checkout) = &root.live else { continue };
        let lane = root.app_lane(&tool.places)?;
        if lane.is_none() && !deletable(checkout) {
            continue;
        }
        for entry in build_dirs(&checkout.top)? {
            // An app checkout's folders of the other lane are not warm: nothing
            // builds into them there.
            if entry.is_app_in(lane) {
                continue;
            }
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

/// Deletes what the shared caches hold that nothing wrote to in
/// FLOOR_IDLE_MINUTES, the biggest cache first, until the volume has <target>
/// free, each whole and keeping its settings (`prune::replace_cache`), since a
/// Gradle cache or a compilation store with some of its files gone can break
/// the next build. The floor never deletes from sccache's cache: sccache
/// bounds its own size with its cap (`manifest::SHARED_CACHES`) and counts the
/// files it holds, so a file deleted behind it leaves its count above the
/// folder's size, and sccache's reads do not write a file, so no file's
/// last write says whether a compile still uses it.
fn shrink_caches(tool: &Tool, free: &mut Free, target: u64) -> Result<()> {
    let caches = tool.places.caches();
    let present: Vec<&SharedCache> = SHARED_CACHES
        .iter()
        .filter(|cache| cache.name != "sccache" && caches.join(cache.name).is_dir())
        .collect();
    let dirs: Vec<PathBuf> = present
        .iter()
        .map(|cache| caches.join(cache.name))
        .collect();
    let measured = tool.measure_all(&dirs)?;
    let mut order: Vec<_> = present.into_iter().zip(dirs).zip(measured).collect();
    order.sort_by_key(|entry| std::cmp::Reverse(entry.1.kib));
    for ((cache, dir), measured) in order {
        if free.kib >= target {
            break;
        }
        if tool.written_within(&measured, FLOOR_IDLE_MINUTES) {
            note(format!(
                "kept the shared cache {}: something wrote to it in the last {FLOOR_IDLE_MINUTES}m",
                dir.display()
            ));
            continue;
        }
        let why = format!(
            "{}, last write {}; a shared cache, which each checkout fills again as it builds",
            human(measured.kib),
            local_minute(measured.newest.unwrap_or(0))
        );
        if free.run.dry() {
            note(format!("would delete {} ({why})", dir.display()));
            free.freed(measured.kib)?;
            continue;
        }
        match replace_cache(tool, cache, &dir)? {
            Evicted::Deleted => {
                note(format!("deleted {} ({why})", dir.display()));
                // The old contents hold their space until the trash is empty.
                crate::trash::empty_now(&tool.places, &tool.deleted)?;
                free.freed(measured.kib)?;
            }
            Evicted::InUse => note(format!(
                "kept the shared cache {}: a process holds its files",
                dir.display()
            )),
            Evicted::Gone => {}
        }
    }
    Ok(())
}

/// Removes the app checkouts on this Mac that no build holds until the volume
/// has <target> free (`lane_size::relieve`, which keeps each lane's last
/// checkout). Returns why it kept the first checkout it kept while the volume
/// was still under the target, which the warning names.
fn remove_app_checkouts(tool: &Tool, free: &mut Free, target: u64) -> Result<Option<String>> {
    let here = |entry: &str| crate::app_remote::split(entry).is_none();
    let disk = crate::lane_size::Disk {
        place: "the build volume",
        target_kib: target,
        read: &|| tool.free_kib().map_err(|fault| fault.text()),
    };
    let mut kept: Option<String> = None;
    let removed = crate::lane_size::relieve(
        (&tool.places, &tool.ssh()),
        &here,
        &disk,
        (tool.now, free.run),
        &mut |line| match line {
            Ok(line) => note(line),
            Err(line) => {
                note(&line);
                kept.get_or_insert(line);
            }
        },
    )?;
    // A dry run deleted nothing: it counts what the removals would free.
    let would_free = match removed {
        Some(checkout) if free.run.dry() => {
            let root = tool.places.checkout_root(&checkout.repo, &checkout.entry);
            tool.measure_all(&[root])?.iter().map(|m| m.kib).sum()
        }
        _ => 0,
    };
    free.freed(would_free)?;
    Ok(kept)
}

/// Removes the worktree of <repo>'s app checkout <entry> on this Mac, its
/// build root's marker naming it (`app_config::app_checkout_top`).
pub fn remove_worktree(
    places: &crate::places::Places,
    repo: &str,
    entry: &str,
) -> std::result::Result<(), String> {
    let top =
        crate::app_config::app_checkout_top(places, repo, entry).map_err(|fault| fault.text())?;
    let checkout = Checkout::find(&top.display().to_string()).map_err(|fault| fault.text())?;
    let output = boards::git(&checkout.main)
        .args(["worktree", "remove", "--force"])
        .arg(&top)
        .output()
        .map_err(|error| format!("git did not start: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git could not remove its worktree: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Brings the volume's free space up to the target, the floor plus its
/// margin or <room_kib> when that is more (a new app checkout's room, lane_size.rs
/// `grow_here`), once it is under the target, waiting for each deletion so the
/// next free-space reading counts it: the trash, the roots of checkouts that
/// are gone, DerivedData's entries, then whole build folders of the
/// checkouts, then the shared caches' idle contents (`shrink_caches`), each
/// least recently written first and only when nothing is using it or wrote
/// to it lately, and last the app checkouts no build holds
/// (`remove_app_checkouts`). Says what it deleted and the free space
/// after. When everything left is in use, freshly written or kept and the
/// volume is still under the floor, it warns, naming the biggest folders.
/// Only the cleanup service calls this (cleanup.rs). A dry <run> deletes
/// nothing and says what it would delete.
pub fn keep_floor(tool: &Tool, roots: &[Root], run: Run, room_kib: u64) -> Result<()> {
    let floor = tool.rules.floor_kib;
    let target = tool.rules.floor_target_kib().max(room_kib);
    let start = tool.free_kib()?;
    if start >= target {
        return Ok(());
    }
    let under = if start < floor {
        format!("the {} floor", human(floor))
    } else if room_kib > tool.rules.floor_target_kib() {
        format!("the {} a new app checkout needs", human(room_kib))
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
    let last = ", then the app checkouts no build holds, those no agent owns first and then the ones an agent that runs owns, the one no build used for longest first, keeping each lane's last";
    note(format!(
        "the build volume has {} free, under {under}; {doing} idle DerivedData entries, then whole idle build folders of the side worktrees and unclaimed job worktrees, least recently written first, then what the shared caches hold that nothing wrote to in {FLOOR_IDLE_MINUTES}m{last}, until it has {} free",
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
        shrink_caches(tool, &mut free, target)?;
    }
    let kept_app = if free.kib < target {
        remove_app_checkouts(tool, &mut free, target)?
    } else {
        None
    };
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
        "Every build folder and DerivedData entry left is in use, was written in the last {FLOOR_IDLE_MINUTES}m, is main's or an app checkout's own lane's, which stay warm. The biggest the floor may delete:"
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
        if root.live.is_some() && root.keeps_warm(&tool.places)? {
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
        "Shared caches, whose contents the floor deletes once nothing wrote to them for {FLOOR_IDLE_MINUTES}m:"
    ));
    for dir in &caches {
        lines.push(format!(
            "    {}  {}",
            human(kib.next().expect("measured")),
            dir.display()
        ));
    }
    if let Some(kept) = kept_app {
        lines.push(format!(
            "The next app checkout prune would remove, and why it did not: {kept}."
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
