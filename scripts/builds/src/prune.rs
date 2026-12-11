//! The cleanup's steps: Bazel's output bases (bazel_outputs.rs), the shots
//! runs (shots_cache.rs), tests' temporary folders, Claude Code scratch
//! folders, cargo's git checkouts, and last the floor (floor.rs), which
//! deletes DerivedData, the shared caches' entries and free worktrees to make
//! room.

use std::path::{Path, PathBuf};

use crate::checkout::Checkout;
use crate::evict::{Evicted, Removal, delete};
use crate::fail::{Context, Result};
use crate::output::note;
use crate::tool::Tool;
use crate::units;
use crate::usage::Measure;
use boards::{git, git_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    Real,
    Dry,
}

impl Run {
    pub fn dry(self) -> bool {
        self == Run::Dry
    }

    /// The verb for what a deletion did in this run: "deleted", or on a dry
    /// run "would delete".
    pub fn deleted(self) -> &'static str {
        match self {
            Run::Real => "deleted",
            Run::Dry => "would delete",
        }
    }
}

/// Deletes <folder> for <reason>, removing it as <removal> says, or says it
/// would, or that it is in use; says nothing of one that something else
/// deleted. Returns whether it takes no space now, or on a dry run would take
/// none.
pub fn delete_folder(
    tool: &Tool,
    folder: &Path,
    run: Run,
    reason: &str,
    removal: Removal,
    after: &str,
) -> Result<bool> {
    if run.dry() {
        note(format!("would delete {} ({reason})", folder.display()));
        Ok(true)
    } else {
        Ok(match delete(tool, folder, removal)? {
            Evicted::Deleted => {
                note(format!("deleted {} ({reason}){after}", folder.display()));
                true
            }
            Evicted::InUse => {
                note(format!("in use, kept: {} ({reason})", folder.display()));
                false
            }
            Evicted::Gone => true,
        })
    }
}

/// A DerivedData entry and what it takes.
pub struct Entry {
    pub path: PathBuf,
    pub kib: u64,
    pub newest: i64,
    /// The workspace or project the entry builds, as its `info.plist` names
    /// it (`workspace_of`).
    pub workspace: Option<PathBuf>,
}

/// The workspace or project that the DerivedData entry <entry> builds: the
/// `WorkspacePath` of the `info.plist` that Xcode and xcodebuild write in it.
/// None when the entry has no such file or the file names no workspace.
fn workspace_of(entry: &Path) -> Result<Option<PathBuf>> {
    let plist = entry.join("info.plist");
    if !plist.is_file() {
        return Ok(None);
    }
    let read = std::process::Command::new("plutil")
        .args(["-extract", "WorkspacePath", "raw", "-o", "-"])
        .arg(&plist)
        .output()
        .context(|| format!("running plutil on {}", plist.display()))?;
    if !read.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&read.stdout);
    let path = text.trim_end_matches('\n');
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

/// DerivedData as a whole, and its entries, least recently written first,
/// measured together.
pub fn derived_data(tool: &Tool) -> Result<(Measure, Vec<Entry>)> {
    let dir = tool.places.derived_data();
    let mut paths = vec![dir.clone()];
    for name in crate::text::glob_names(&dir)? {
        paths.push(dir.join(name));
    }
    let mut measures = tool.measure_all(&paths)?.into_iter();
    let total = measures.next().expect("the folder was measured");
    let mut entries: Vec<Entry> = paths
        .into_iter()
        .skip(1)
        .zip(measures)
        .map(|(path, measured)| {
            Ok(Entry {
                workspace: workspace_of(&path)?,
                path,
                kib: measured.kib,
                newest: measured.newest.unwrap_or(0),
            })
        })
        .collect::<Result<_>>()?;
    entries.sort_by(|a, b| a.newest.cmp(&b.newest).then_with(|| a.path.cmp(&b.path)));
    Ok((total, entries))
}

/// Prunes caches and temporary output both setup and explicit prune own.
pub fn prune_shared(tool: &Tool, run: Run) -> Result<()> {
    crate::shots_cache::prune(tool, run)?;
    crate::review::texts::prune(tool, run)?;
    crate::web_picture::prune(tool, run)?;
    crate::agent_prune::prune(tool, run)?;
    prune_test_temps(tool, run)?;
    prune_scratchpads(tool, run)
}

/// The entries one listing rule picks, deleted together, or counted on a
/// dry run. These prunes free space and change nothing a build reads, so a
/// failure, such as another session's scratch folder vanishing while it is
/// listed, is noted and the build goes on.
pub fn prune_listed(run: Run, what: &str, listing: std::result::Result<Vec<PathBuf>, String>) {
    let entries = match listing {
        Ok(entries) => entries,
        Err(errors) => {
            note(format!(
                "listing {what} failed, so none were deleted: {errors}"
            ));
            return;
        }
    };
    if entries.is_empty() {
        return;
    }
    let count = entries.len();
    if run.dry() {
        note(format!("would delete {count} {what}"));
        return;
    }
    let mut errors = Vec::new();
    for entry in &entries {
        if let Err(error) = units::remove(entry) {
            errors.push(error.text());
        }
    }
    if errors.is_empty() {
        note(format!("deleted {count} {what}"));
    } else {
        note(format!(
            "deleting {count} {what} failed partway: {}",
            errors.join(" ")
        ));
    }
}

/// The entries directly in <folders> nothing wrote to for more than <days>
/// days, owned by <uid>, that <pick> picks.
pub fn old_entries(
    folders: &[PathBuf],
    days: i64,
    uid: u32,
    now: i64,
    pick: impl Fn(&str, &std::fs::Metadata) -> bool,
) -> std::result::Result<Vec<PathBuf>, String> {
    use std::os::unix::fs::MetadataExt;
    let mut found = Vec::new();
    for folder in folders {
        let entries =
            std::fs::read_dir(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("{}: {error}", folder.display()))?;
            let meta = match std::fs::symlink_metadata(entry.path()) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("{}: {error}", entry.path().display())),
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if now - meta.mtime() > days * 86400 && meta.uid() == uid && pick(&name, &meta) {
                found.push(entry.path());
            }
        }
    }
    Ok(found)
}

/// Claude Code sessions' scratch folders (/private/tmp/claude-<uid>/<project>/
/// <session>/scratchpad) of sessions no longer running: an entry nothing
/// anywhere inside has been written in for three days is a finished probe,
/// build or log. A running session's scratchpad is never touched: its notes
/// may be copies it refreshes in place, which leave the entry's own time
/// alone. Anything worth keeping belongs in the repo or its plans/.
pub fn prune_scratchpads(tool: &Tool, run: Run) -> Result<()> {
    let base = tool.places.scratch_base();
    let live = match live_sessions(&tool.places.claude_sessions()) {
        Ok(live) => live,
        Err(error) => {
            note(format!(
                "reading the running Claude Code sessions failed, so no scratch entry was deleted: {error}"
            ));
            return Ok(());
        }
    };
    let mut folders = Vec::new();
    for project in visible_names(&base) {
        let project = base.join(project);
        for session in visible_names(&project) {
            if live.contains(&session) {
                continue;
            }
            let scratchpad = project.join(session).join("scratchpad");
            if scratchpad.is_dir() {
                folders.push(scratchpad);
            }
        }
    }
    if folders.is_empty() {
        return Ok(());
    }
    // An entry written in itself lately is not idle; the rest are measured,
    // since a write deeper inside leaves the entry's own time alone.
    let listing = match old_entries(&folders, 3, tool.places.uid, tool.now, |_, _| true) {
        Ok(candidates) => {
            let measures = tool.measure_all(&candidates)?;
            Ok(candidates
                .into_iter()
                .zip(measures)
                .filter(|(_, measured)| !tool.written_within(measured, 3 * 24 * 60))
                .map(|(path, _)| path)
                .collect())
        }
        Err(error) => Err(error),
    };
    prune_listed(
        run,
        &format!(
            "scratch entries of ended sessions with no write inside for three days under {}",
            base.display()
        ),
        listing,
    );
    Ok(())
}

/// Deletes each session's folder of agent registrations (ack/agent.rs) whose
/// session Claude Code's record no longer lists as running. When builds cannot
/// read the record, it deletes nothing and says so.
pub fn prune_agents(tool: &Tool, run: Run) -> Result<()> {
    let live = match live_sessions(&tool.places.claude_sessions()) {
        Ok(live) => live,
        Err(error) => {
            note(format!(
                "reading the running Claude Code sessions failed, so no agent registration was deleted: {error}"
            ));
            return Ok(());
        }
    };
    prune_listed(
        run,
        &format!(
            "agent registration folders of ended sessions under {}",
            crate::ack::agent::dir(&tool.places)?.display()
        ),
        crate::ack::agent::ended_sessions(&tool.places, &live, tool.now),
    );
    Ok(())
}

/// The ids of the Claude Code sessions still running.
pub fn live_sessions(
    sessions: &Path,
) -> std::result::Result<std::collections::HashSet<std::ffi::OsString>, String> {
    Ok(crate::claude_sessions::running_now(sessions)?
        .into_iter()
        .map(|running| running.session_id.into())
        .collect())
}

/// The names a shell's `*` matches in <dir>; none when it can't be listed.
fn visible_names(dir: &Path) -> Vec<std::ffi::OsString> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name())
        .filter(|name| name.as_encoded_bytes().first() != Some(&b'.'))
        .collect()
}

/// Temporary folders a test or a Swift tool left behind under $TMPDIR
/// (tempfile's `.tmp*`, SwiftPM's and swift-driver's `TemporaryDirectory.*`,
/// 84,000 of them in a few weeks): nothing reads one a day after it was last
/// written. Newer ones may belong to a run still going.
pub fn prune_test_temps(tool: &Tool, run: Run) -> Result<()> {
    let Some(tmpdir) = &tool.places.tmpdir else {
        return Ok(());
    };
    if !tmpdir.is_dir() {
        return Ok(());
    }
    let listing = old_entries(
        std::slice::from_ref(tmpdir),
        1,
        tool.places.uid,
        tool.now,
        |name, meta| {
            (name.starts_with(".tmp") || name.starts_with("TemporaryDirectory.")) && meta.is_dir()
        },
    );
    prune_listed(
        run,
        &format!(
            "temporary folders of tests and Swift tools older than a day in {}",
            tmpdir.display()
        ),
        listing,
    );
    Ok(())
}

/// Cargo's git checkouts: each one no Cargo.lock of <checkouts> pins goes.
/// The git databases stay, and cargo checks a commit out of them again in
/// seconds when a branch needs it.
fn prune_cargo_git(tool: &Tool, checkouts: &[Checkout], run: Run) -> Result<()> {
    // Listed once the package cache locks are held (`prune_git_checkouts`).
    units::git_checkouts::prune_git_checkouts(&tool.places.cargo_home, run, || {
        let listed = crate::checkout::parallel_map(checkouts, lockfiles_of);
        let mut lockfiles = Vec::new();
        for found in listed {
            lockfiles.extend(found?);
        }
        // With no lockfile to read, every checkout would read as unpinned.
        Ok((!lockfiles.is_empty()).then_some(lockfiles))
    })?;
    Ok(())
}

/// The Cargo.lock files git tracks in <checkout>, which was there when the
/// caller listed the checkouts. Another builds process may remove it
/// meanwhile (a retired side worktree): the worktree's files, its `.git`
/// among them, go. A checkout that is gone pins nothing; git failing in one
/// that is still there fails.
fn lockfiles_of(checkout: &Checkout) -> Result<Vec<PathBuf>> {
    let top = &checkout.top;
    match git_text(
        git(top).args(["ls-files", "--", "Cargo.lock", "*/Cargo.lock"]),
        "list Cargo.lock files",
    ) {
        Ok(text) => Ok(text.lines().map(|line| top.join(line)).collect()),
        Err(error) => {
            if Checkout::at(top)?.is_some_and(|found| found.top == *top) {
                return Err(error.into());
            }
            note(format!(
                "pruning skipped {top}: git could not list its Cargo.lock files ({}), and {top} is no longer a checkout, so it pins nothing",
                error.text(),
                top = top.display()
            ));
            Ok(Vec::new())
        }
    }
}

/// What a cleanup does (cleanup.rs runs it under the cleanup lock): deletes
/// what is no build output (`prune_shared`, `prune_agents`, cargo's git
/// checkouts) and Bazel's output bases that no checkout needs
/// (bazel_outputs.rs `clean`), then keeps the floor (floor.rs `keep_floor`),
/// which deletes only while the volume is under the floor. Then it asks each
/// host's own prune (`prune_hosts`). A host's job worktrees stay, though the
/// checkout here that they belong to is gone, so a new checkout of the same
/// name starts warm there; the host's own cleanup deletes their output bases.
/// Returns how many folders it deleted.
pub fn clean(tool: &Tool, run: Run) -> Result<usize> {
    let before = tool.deleted.folders();
    let checkouts = tool.checkouts()?;
    let retiring = crate::free_worktrees::Retiring::read(tool, &checkouts)?;
    crate::bazel_outputs::clean(tool, &retiring, run)?;
    prune_shared(tool, run)?;
    prune_agents(tool, run)?;
    prune_cargo_git(tool, &checkouts, run)?;
    crate::floor::keep_floor(tool, &checkouts, run)?;
    prune_hosts(&tool.places, &tool.ssh(), run)?;
    Ok(tool.deleted.folders() - before)
}

/// Runs each recorded host's own `builds prune`, with `--dry-run` for a dry
/// <run>: the host deletes what nothing references there and keeps its own
/// floor. What the host's prune says comes out here behind the
/// host's name. When a host does not answer or its prune fails, prune notes
/// it and moves on to the next host.
fn prune_hosts(places: &crate::places::Places, ssh: &crate::host::Ssh, run: Run) -> Result<()> {
    let words = if run.dry() {
        "prune --dry-run"
    } else {
        "prune"
    };
    for host in crate::host::read_remote(places)? {
        match crate::host_setup::ask_builds_there(places, ssh, &host, words, "pruning")? {
            Ok(said) => {
                for line in said.lines().filter(|line| !line.is_empty()) {
                    let line = line.strip_prefix("builds: ").unwrap_or(line);
                    crate::output::relayed(format!("builds: host {}: {line}", host.name));
                }
            }
            Err(said) => note(said),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "prune_tests.rs"]
mod tests;
