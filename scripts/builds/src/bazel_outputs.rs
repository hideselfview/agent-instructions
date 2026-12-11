//! Bazel's output bases on the build volume. Every checkout's Bazel server
//! keeps its outputs in one output base, `<volume>/bazel/root/<hash of the
//! checkout's path>`, whose `DO_NOT_BUILD_HERE` file names the checkout.
//! Each cleanup (`clean`) deletes an output base once nothing will read it:
//! its checkout is gone, or the checkout is a side or job worktree that is
//! free (free_worktrees.rs), whatever the free space. Every other checkout's
//! stays. The cleanup stops the output base's Bazel server first, and keeps an
//! output base that a build uses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::checkout::Checkout;
use crate::evict::{Evicted, Removal};
use crate::fail;
use crate::fail::{Context, Result};
use crate::free_worktrees::Retiring;
use crate::output::note;
use crate::places::Places;
use crate::procs::Processes;
use crate::prune::Run;
use crate::roots::delete;
use crate::tool::Tool;

/// The volume's folder of Bazel's files: the output root, the disk and
/// repository caches. It is none of the volume's repos (places.rs
/// `is_reserved_name`).
pub const FOLDER: &str = "bazel";

/// The file in an output base that names its checkout.
const MARKER: &str = "DO_NOT_BUILD_HERE";

/// The output root, which holds every checkout's output base.
pub fn output_root(places: &Places) -> PathBuf {
    places.root.join(FOLDER).join("root")
}

/// One checkout's output base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputBase {
    pub path: PathBuf,
    /// The checkout its `DO_NOT_BUILD_HERE` names.
    pub checkout: PathBuf,
}

/// The output bases under <root>, an output root: each folder that holds a
/// `DO_NOT_BUILD_HERE` file, which leaves out Bazel's install folder.
pub fn list_in(root: &Path) -> Result<Vec<OutputBase>> {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if crate::fail::gone(&error) => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", root.display()),
    };
    let mut bases = Vec::new();
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", root.display()))?
            .path();
        let marker = path.join(MARKER);
        match std::fs::read_to_string(&marker) {
            Ok(text) => bases.push(OutputBase {
                checkout: PathBuf::from(text.trim_end_matches('\n')),
                path,
            }),
            Err(error) if crate::fail::gone(&error) => {}
            Err(error) => fail!("reading {}: {error}", marker.display()),
        }
    }
    bases.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(bases)
}

/// The output bases on this host's volume.
pub fn list(places: &Places) -> Result<Vec<OutputBase>> {
    list_in(&output_root(places))
}

/// This host's output bases by the checkout each is of.
pub fn by_checkout(places: &Places) -> Result<HashMap<PathBuf, PathBuf>> {
    Ok(list(places)?
        .into_iter()
        .map(|base| (base.checkout, base.path))
        .collect())
}

/// Why the cleanup deletes an output base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Finished {
    /// Its checkout no longer exists.
    Gone,
    /// Its checkout is a worktree that is free.
    Free(Checkout),
}

impl Finished {
    /// Why the cleanup deletes the output base of the checkout at <top>.
    fn why(&self, top: &Path) -> String {
        let top = top.display();
        match self {
            Finished::Gone => format!("checkout {top} is gone"),
            Finished::Free(_) => {
                format!(
                    "{top} holds no work origin/main lacks, and no claim, item or agent uses it"
                )
            }
        }
    }
}

/// Why the cleanup deletes the output base of the checkout at <top>; None
/// when it keeps it. Of the checkouts that exist, it deletes only those of
/// side and job worktrees: builds cannot tell whether a session works in any
/// other, and the person builds in a main checkout.
pub fn finished(retiring: &Retiring, top: &Path) -> Result<Option<Finished>> {
    if !top
        .try_exists()
        .context(|| format!("reading {}", top.display()))?
    {
        return Ok(Some(Finished::Gone));
    }
    let Some(checkout) = Checkout::at(top)? else {
        return Ok(None);
    };
    if !(checkout.is_side() || checkout.is_job())
        || checkout.top != top
        || !retiring.is_free(&checkout)?
    {
        return Ok(None);
    }
    Ok(Some(Finished::Free(checkout)))
}

/// The process of <base>'s Bazel server; None when no server runs.
fn server(base: &Path) -> Result<Option<i32>> {
    let file = base.join("server/server.pid.txt");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if crate::fail::gone(&error) => return Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let Ok(pid) = text.trim().parse::<i32>() else {
        fail!("{} holds {text:?}, no process id", file.display());
    };
    // The pid of a server that has ended may be another process's now. The
    // server's command line names its output base.
    let named = format!("{}/javalog.properties", base.display());
    let argv = crate::procs::live_args(pid).map_err(crate::fail::Fail::Message)?;
    Ok(argv
        .is_some_and(|argv| argv.iter().any(|arg| arg.contains(&named)))
        .then_some(pid))
}

/// What uses the output base of the checkout at <top>, whose server is
/// <server>: a build that `builds bazel` runs there, or a Bazel client the
/// person or a script runs there. None when nothing does.
fn used_by(places: &Places, top: &Path, server: Option<i32>) -> Result<Option<&'static str>> {
    let (running, unread) = crate::bazel::running(places)?;
    if let Some(why) = unread.into_iter().next() {
        fail!("{why}");
    }
    if running
        .iter()
        .any(|running| Path::new(&running.owner.checkout).starts_with(top))
    {
        return Ok(Some("a build runs there"));
    }
    let clients = Processes::read()?;
    Ok(clients
        .list
        .iter()
        .any(|process| {
            process.name.starts_with("bazel")
                && Some(process.pid) != server
                && crate::procs::cwd(process.pid).is_some_and(|dir| dir.starts_with(top))
        })
        .then_some("Bazel runs there"))
}

/// Deletes each output base of <retiring>'s host that `finished` names,
/// stopping its Bazel server first, or on a dry <run> says it would.
pub fn clean(tool: &Tool, retiring: &Retiring, run: Run) -> Result<()> {
    for base in list(&tool.places)? {
        let Some(finished) = finished(retiring, &base.checkout)? else {
            continue;
        };
        remove(tool, retiring, &base, finished, run)?;
    }
    Ok(())
}

fn remove(
    tool: &Tool,
    retiring: &Retiring,
    base: &OutputBase,
    finished: Finished,
    run: Run,
) -> Result<()> {
    let path = base.path.display();
    let why = finished.why(&base.checkout);
    // `builds new` holds the picking lock from picking a worktree to claiming
    // it, so it claims none whose output base is going.
    let _picking = match &finished {
        Finished::Gone => None,
        Finished::Free(checkout) => {
            let picking = crate::worktree::lock_picking(&checkout.main)?;
            if !retiring.is_free(checkout)? {
                note(format!(
                    "kept Bazel's output base {path}: {} stopped being free",
                    checkout.top.display()
                ));
                return Ok(());
            }
            Some(picking)
        }
    };
    let server = server(&base.path)?;
    if let Some(user) = used_by(&tool.places, &base.checkout, server)? {
        note(format!("kept Bazel's output base {path}: {user}"));
        return Ok(());
    }
    if run.dry() {
        note(format!("would delete Bazel's output base {path} ({why})"));
        return Ok(());
    }
    if let Some(server) = server {
        crate::process::stop_group(server, crate::process::STOP_GRACE)?;
    }
    match delete(tool, &base.path, Removal::Background)? {
        Evicted::Deleted => {
            note(format!("deleted Bazel's output base {path} ({why})"));
            crate::daemon::client::outputs_changed(
                &tool.places,
                std::slice::from_ref(&base.checkout),
            );
        }
        Evicted::InUse => note(format!("in use, kept: Bazel's output base {path} ({why})")),
        Evicted::Gone => {}
    }
    Ok(())
}

#[cfg(test)]
#[path = "bazel_outputs_tests.rs"]
mod tests;
