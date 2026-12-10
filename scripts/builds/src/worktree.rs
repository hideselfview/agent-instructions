//! Side worktrees: adding one and retiring one.
//!
//! A side worktree builds what its agent builds into its own build folders. Nothing here enforces who
//! builds what: the caps bound whatever a checkout builds, and the floor
//! bounds every checkout but main.

use std::path::{Path, PathBuf};

use crate::checkout::Checkout;
use crate::claim::{
    Claim, Note, require_one_line, require_project_named, set_project, write_claim,
};
use crate::evict::{Evicted, Recreate, Removal};
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::free_worktrees::find_free;
use crate::output::note;
use crate::roots::delete;
use crate::setup::setup;
use crate::tool::Tool;
use boards::{git, git_text};

fn run_checked(command: &mut std::process::Command, what: &str) -> Result<()> {
    let status = command.status().context(|| format!("running {what}"))?;
    if !status.success() {
        // The command printed why.
        return Err(Fail::Message(format!(
            "{what} exited {}",
            status.code().unwrap_or(-1)
        )));
    }
    Ok(())
}

/// `builds new [<repo>] [-b <branch> | --resume <branch>] [--for <who>]
/// [--project P]`: claims for <who> (default "builds new"), records the
/// project P the work is in (which a repo two projects hold requires) and
/// hands out a free side worktree (`find_free`) checked out afresh from the
/// commit of origin/main it fetched, or adds the next side-N when none is
/// free; links it, runs its post-checkout, and prints its path. --resume checks out the existing
/// branch instead, one no worktree checks out: work left on a branch goes
/// back into a worktree this way. When a step after the claim fails, `new`
/// undoes what it made (the claim, a worktree it added with its branch and
/// build root, or the checkout of a free one) and fails with that step's error.
pub fn cmd_new(tool: &Tool, ssh: &crate::host::Ssh, args: &crate::args::Args) -> Result<()> {
    let repo_path = args.positional().first().map_or(".", String::as_str);
    let who = args.value("for")?;
    if let Some(who) = who {
        require_one_line("--for <who>", who)?;
    }
    let start = match (args.value("-b")?, args.value("resume")?) {
        (Some(_), Some(_)) => fail!("new: name one branch, with -b or --resume"),
        (Some(branch), None) => Start::Fresh(Some(branch.to_string())),
        (None, Some(branch)) => Start::Resume(branch.to_string()),
        (None, None) => Start::Fresh(None),
    };
    let who = who.unwrap_or("builds new");
    let handed = hand_out(tool, ssh, repo_path, start, who, args.value("project")?)?;
    crate::output::answer_line(handed.checkout.top.display());
    Ok(())
}

/// A side worktree that `hand_out` claimed and set up, with what it needs to
/// undo that.
pub struct Handed {
    pub checkout: Checkout,
    start: Start,
    /// The worktree was added for this call, not a free one handed out again.
    added: bool,
}

impl Handed {
    /// Undoes `hand_out` after <error>, the failure of a later step: drops the
    /// claim, and removes the worktree it added or checks the free one out at
    /// origin/main again. Returns <error>, with the failure of the undo when
    /// that failed too. It holds the picking lock, so no `builds new` picks the
    /// worktree while it goes back.
    pub fn undo(self, tool: &Tool, error: Fail) -> Fail {
        let main = &self.checkout.main;
        let undone = lock_picking(main).and_then(|_picking| {
            if self.added {
                undo_add(tool, main, &self.checkout.top, &self.start)
            } else {
                undo_reuse(main, &self.checkout, &self.start, true)
            }
        });
        undo(error, undone)
    }
}

/// Claims a side worktree of the repo at <repo_path> for <who>, set up with
/// <start> checked out, and records <project> as the project of its work:
/// a free worktree (`find_free`) checked out afresh from origin/main, or the
/// next side-N when none is free. When a step after the claim fails, it
/// undoes what it made and returns that step's error.
pub(crate) fn hand_out(
    tool: &Tool,
    ssh: &crate::host::Ssh,
    repo_path: &str,
    start: Start,
    who: &str,
    project: Option<&str>,
) -> Result<Handed> {
    tool.places.require_volume()?;
    let main = Checkout::find(repo_path)?.main;
    if let Start::Resume(branch) = &start {
        require_resumable(&main, branch)?;
    }
    // Held from picking a worktree to claiming it, so two calls never get the
    // same one; released when the call ends.
    let _picking = lock_picking(&main)?;
    run_checked(git(&main).args(["fetch", "-q", "origin"]), "git fetch")?;
    let repo = Checkout::find(&main.display().to_string())?.repo();
    if let Some(project) = project
        && !crate::lists::store::projects_holding(&tool.places, &repo)?
            .iter()
            .any(|held| held == project)
    {
        fail!("new: project {project} holds no repo {repo}");
    }
    require_project_named(&tool.places, &repo, project)?;
    let base = crate::git::text(&main, &["rev-parse", "--verify", "origin/main^{commit}"])?
        .trim()
        .to_string();
    let (checkout, added) = match find_free(tool, &main)? {
        Some(free) => {
            let mut switched = false;
            let started = write_claim(&free, who, tool.now, Some(Note::Starting))
                .and_then(|()| set_project(&tool.places, &free, project))
                .and_then(|()| reuse(&free, &start, &base))
                .and_then(|()| {
                    switched = true;
                    prepare(tool, ssh, &free)
                });
            if let Err(error) = started {
                return Err(undo(error, undo_reuse(&main, &free, &start, switched)));
            }
            (free, false)
        }
        None => {
            let dir = add_new(tool, &main, &start, &base, side_name, &[])?;
            let started = Checkout::find(&dir.display().to_string()).and_then(|checkout| {
                write_claim(&checkout, who, tool.now, Some(Note::Starting))?;
                set_project(&tool.places, &checkout, project)?;
                prepare(tool, ssh, &checkout)?;
                Ok(checkout)
            });
            match started {
                Ok(checkout) => (checkout, true),
                Err(error) => {
                    return Err(undo(error, undo_add(tool, &main, &dir, &start)));
                }
            }
        }
    };
    Ok(Handed {
        checkout,
        start,
        added,
    })
}

/// <error>, the failure of a step of `builds new`, with the failure of the
/// <undone> cleanup that followed it, when that failed too.
fn undo(error: Fail, undone: Result<()>) -> Fail {
    match undone {
        Ok(()) => error,
        Err(cleanup) => Fail::Message(format!(
            "{}; and builds could not undo what `builds new` made: {}",
            error.text(),
            cleanup.text()
        )),
    }
}

/// Undoes `builds new` on the free worktree <free>: drops its claim and
/// project, and when <switched> (the checkout of <start> ran), detaches it at
/// origin/main again and deletes the branch the checkout made.
fn undo_reuse(main: &Path, free: &Checkout, start: &Start, switched: bool) -> Result<()> {
    crate::whole_file::remove_if_present(&free.claim_file())?;
    crate::whole_file::remove_if_present(&free.project_file())?;
    if !switched {
        return Ok(());
    }
    run_checked(
        git(&free.top).args([
            "-c",
            "core.hooksPath=/dev/null",
            "checkout",
            "-q",
            "--detach",
            "origin/main",
        ]),
        "git checkout",
    )?;
    delete_made_branch(main, start)
}

/// Deletes the branch `new` made for <start>: the one `-b` names, none for a
/// detached start or a resumed branch.
fn delete_made_branch(main: &Path, start: &Start) -> Result<()> {
    if let Start::Fresh(Some(branch)) = start {
        crate::git::delete_branch(main, branch)?;
    }
    Ok(())
}

/// Undoes `builds new` on the worktree <dir> it added: removes the worktree,
/// the branch it made for it, and its build root.
fn undo_add(tool: &Tool, main: &Path, dir: &Path, start: &Start) -> Result<()> {
    let root = tool.places.checkout_root(
        crate::checkout::file_name(main),
        crate::checkout::file_name(dir),
    );
    crate::worktree_removal::remove(
        &tool.places,
        &Checkout::find(&dir.display().to_string())?,
        &tool.deleted,
    )?;
    delete_made_branch(main, start)?;
    if root.is_dir() && delete(tool, &root, Recreate::No, Removal::Background)? == Evicted::InUse {
        fail!(
            "a process holds files in {}; run builds prune once it exits",
            root.display()
        );
    }
    Ok(())
}

/// What a handed-out worktree checks out.
pub(crate) enum Start {
    /// origin/main's commit, on a new branch of this name or detached.
    Fresh(Option<String>),
    /// An existing branch no worktree checks out.
    Resume(String),
}

/// Refuses to resume <branch> in <main>'s repo when it does not exist or a
/// worktree checks it out: git would refuse the checkout after `builds new`
/// claimed the worktree.
fn require_resumable(main: &Path, branch: &str) -> Result<()> {
    if !crate::git::branch_exists(main, branch)? {
        fail!(
            "new: {} has no branch {branch} to resume",
            crate::checkout::file_name(main)
        );
    }
    if let Some(holder) = crate::checkout::worktree_list(main)?
        .into_iter()
        .find(|worktree| worktree.branch.as_deref() == Some(branch))
    {
        fail!(
            "new: {} checks out {branch}; work on it there",
            holder.top.display()
        );
    }
    Ok(())
}

/// A repo's picking lock, which only `lock_picking` takes; dropping it
/// releases the lock.
pub(crate) struct PickingLock {
    /// Open while the lock is held.
    _file: std::fs::File,
}

/// An exclusive lock on <main>'s repo for picking or removing a worktree
/// (flock on a file in the common git dir), held until the returned value is
/// dropped. Before it returns, it ends each removal an earlier process left
/// (worktree_removal.rs), so its holder reads no worktree removed in part.
pub(crate) fn lock_picking(main: &Path) -> Result<PickingLock> {
    let path = main.join(".git/builds-new.lock");
    let file = crate::flock::open_creating(&path)?;
    crate::flock::lock(&file, libc::LOCK_EX, &path)?;
    crate::worktree_removal::finish(main)?;
    Ok(PickingLock { _file: file })
}

/// The name of the <n>th side worktree.
fn side_name(n: usize) -> String {
    format!("side-{n}")
}

/// Adds a worktree of <main>'s repo at <start>, under the first name that
/// <name_of> gives for 1 and up that no worktree or build root has and
/// <taken> lacks.
fn add_new(
    tool: &Tool,
    main: &Path,
    start: &Start,
    base: &str,
    name_of: impl Fn(usize) -> String,
    taken: &[String],
) -> Result<std::path::PathBuf> {
    let repo = crate::checkout::file_name(main);
    let parent = crate::checkout::worktrees_folder(main).expect("a main checkout has a folder");
    let name = (1..)
        .map(name_of)
        .find(|name| {
            !parent.join(name).exists()
                && !tool.places.checkout_root(&repo, name).exists()
                && !taken.contains(name)
        })
        .expect("some number names no worktree");
    let dir = parent.join(name);
    std::fs::create_dir_all(&parent).context(|| format!("creating {}", parent.display()))?;
    // The hooks the common .git points at may belong to another checkout;
    // this one's own post-checkout runs in `prepare`, after its build paths
    // are linked.
    let mut add = git(main);
    add.args(["-c", "core.hooksPath=/dev/null", "worktree", "add", "-q"]);
    match start {
        Start::Fresh(Some(branch)) => add.arg("-b").arg(branch).arg(&dir).arg(base),
        Start::Fresh(None) => add.arg("--detach").arg(&dir).arg(base),
        Start::Resume(branch) => add.arg(&dir).arg(branch),
    };
    run_checked(&mut add, "git worktree add")?;
    Ok(dir)
}

/// Checks <start> out in the free worktree <free>: a new branch at
/// origin/main's commit <base>, HEAD detached there when the caller names no branch, or the
/// branch to resume. The checkout loses nothing: a free worktree is clean
/// and holds no commit missing from origin/main.
fn reuse(free: &Checkout, start: &Start, base: &str) -> Result<()> {
    let mut checkout = git(&free.top);
    checkout.args(["-c", "core.hooksPath=/dev/null", "checkout", "-q"]);
    match start {
        Start::Fresh(Some(branch)) => checkout.arg("-b").arg(branch).arg(base),
        Start::Fresh(None) => checkout.arg("--detach").arg(base),
        Start::Resume(branch) => checkout.arg(branch).arg("--"),
    };
    run_checked(&mut checkout, "git checkout")
}

/// Links the worktree's build paths, installs the repo's hooks when it has
/// `.checks`, and runs its own post-checkout.
fn prepare(tool: &Tool, ssh: &crate::host::Ssh, checkout: &Checkout) -> Result<()> {
    let dir = &checkout.top;
    setup(tool, ssh, checkout)?;
    if dir.join(crate::checks::CONFIG).is_file() {
        crate::install_hook::install(dir)?;
    }
    let hook = dir.join("scripts/hooks/post-checkout");
    if is_executable(&hook) {
        let head = git_text(git(dir).args(["rev-parse", "HEAD"]), "read HEAD")?;
        run_checked(
            std::process::Command::new(&hook)
                .args(["0000000000000000000000000000000000000000", head.trim(), "1"])
                .current_dir(dir),
            "scripts/hooks/post-checkout",
        )?;
    }
    Ok(())
}

pub fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// `builds retire <checkout>`: removes an unclaimed side worktree that holds
/// nothing origin/main lacks, and its build root.
pub fn cmd_retire(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let [arg] = args.positional() else {
        fail!("{}", crate::command::Command::Retire.usage_text())
    };
    let checkout = Checkout::find(arg)?;
    let top = checkout.top.display();
    if !checkout.is_side() {
        let what = if checkout.is_main() {
            "the main checkout"
        } else {
            "not one of the repo's side worktrees"
        };
        fail!("{top} is {what}; only side worktrees retire");
    }
    let picking = lock_picking(&checkout.main)?;
    let occupied = crate::free_worktrees::occupied_folders(tool)?;
    if let Retired::RootInUse(root) = retire_checkout(tool, &checkout, &picking, &occupied)? {
        fail!(
            "worktree removed, but a process holds files in {}; run builds prune once it exits",
            root.display()
        );
    }
    Ok(())
}

/// Removes the unclaimed side worktree <checkout> that nothing keeps and
/// whose HEAD origin/main covers (kept.rs), whole (worktree_removal.rs),
/// and its build root. <_picking> is the repo's picking lock, so no `builds
/// new` hands the worktree out meanwhile. <occupied> is the folders where
/// agents run (`occupied_folders`), and an agent in the worktree refuses it.
pub(crate) fn retire_checkout(
    tool: &Tool,
    checkout: &Checkout,
    _picking: &PickingLock,
    occupied: &[String],
) -> Result<Retired> {
    let top = checkout.top.display();
    let root = checkout.build_root(&tool.places);
    if let Some(claim) = Claim::read(&checkout.claim_file())? {
        fail!(
            "{top} is claimed by {}; builds release it first",
            claim.text()
        );
    }
    if crate::free_worktrees::is_occupied(checkout, occupied) {
        fail!("{top} is the folder of an agent that still runs; retire it once the agent ends");
    }
    let every = crate::lists::store::every_lists(&tool.places)?;
    let commits = crate::procs::git_commits(&crate::procs::Processes::read()?);
    let kept = crate::kept::read(&every, checkout, &commits)?;
    if let Some(keeping) = kept.keeping.first() {
        fail!(
            "{top} holds the work of {keeping}, which keeps it; take the item there (`builds item take`) to work on it"
        );
    }
    kept.require_removable("retire", &checkout.top)?;
    crate::worktree_removal::remove(&tool.places, checkout, &tool.deleted)?;
    if root.is_dir() && delete(tool, &root, Recreate::No, Removal::Background)? == Evicted::InUse {
        return Ok(Retired::RootInUse(root));
    }
    note(format!("retired {top} and deleted {}", root.display()));
    Ok(Retired::Whole)
}

/// What a retire left: the worktree is always gone.
pub(crate) enum Retired {
    /// The build root went with it.
    Whole,
    /// A process uses the build root, which stays until a later prune deletes
    /// it as the root of a gone checkout.
    RootInUse(PathBuf),
}

#[cfg(test)]
#[path = "worktree_tests.rs"]
mod tests;
