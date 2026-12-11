//! Which checkout a path is in, and the worktrees of each project's repos.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use boards::{git, git_text};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;

/// The git dir of the nearest `.git` at or above <path>, when that git dir
/// still exists: a `.git` folder, or the folder a `.git` file names. The
/// nearest `.git` decides, as it does for git: None when no folder from <path>
/// up has one (a folder outside every repo, or a worktree whose removal
/// already deleted its `.git`), and None when the nearest `.git` file names a
/// git dir that is gone. A `.git` that cannot be read counts as existing.
fn existing_git_dir_above(path: &Path) -> Option<PathBuf> {
    for folder in path.ancestors() {
        let dot_git = folder.join(".git");
        let meta = match std::fs::symlink_metadata(&dot_git) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Some(dot_git),
        };
        if meta.is_dir() {
            return Some(dot_git);
        }
        let Some(named) = std::fs::read_to_string(&dot_git).ok().and_then(|text| {
            Some(
                text.lines()
                    .next()?
                    .strip_prefix("gitdir:")?
                    .trim()
                    .to_string(),
            )
        }) else {
            return Some(dot_git);
        };
        let git_dir = folder.join(named);
        return match std::fs::symlink_metadata(&git_dir) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            _ => Some(git_dir),
        };
    }
    None
}

/// The variables `git rev-parse --local-env-vars` lists. A git hook runs the
/// tool with its own repository's GIT_DIR, GIT_INDEX_FILE and the rest
/// exported; kept, git answers for the hook's repository about every other
/// checkout, so another repo's checkout reads as gone. Every
/// command that runs git drops them first.
pub fn drop_git_local_env() -> Result<()> {
    for name in git_local_env_vars()? {
        // Runs before any thread starts.
        unsafe { std::env::remove_var(name) };
    }
    Ok(())
}

/// Removes from <command>'s environment the variables a git hook exports for
/// its own repository (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, ...), so
/// that a git it runs, or a program that runs git, answers for the folder it
/// runs in.
pub fn without_git_variables(command: &mut Command) -> Result<()> {
    for name in git_local_env_vars()? {
        command.env_remove(name);
    }
    Ok(())
}

/// The names of git's local variables. The list is fixed, so a process asks
/// git once; a failed ask is not kept.
pub fn git_local_env_vars() -> Result<Vec<String>> {
    static NAMES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    if let Some(names) = NAMES.get() {
        return Ok(names.clone());
    }
    let mut command = Command::new("git");
    command.args(["rev-parse", "--local-env-vars"]);
    let listed = git_text(&mut command, "list its local variables")?;
    let names: Vec<String> = listed.split_whitespace().map(str::to_string).collect();
    Ok(NAMES.get_or_init(|| names).clone())
}

/// A git checkout: the main checkout or one of its worktrees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checkout {
    /// Its working tree's top.
    pub top: PathBuf,
    /// The main checkout: the folder holding the common .git.
    pub main: PathBuf,
    /// Its own git dir (<main>/.git, or <main>/.git/worktrees/<name>).
    pub git_dir: PathBuf,
}

impl Checkout {
    /// The operation open in the checkout that moves HEAD off its branch
    /// while it runs, as a rebase, cherry-pick or revert; None when none is.
    pub fn detaching_operation(&self) -> Option<&'static str> {
        [
            ("rebase-merge", "a rebase"),
            ("rebase-apply", "a rebase"),
            ("CHERRY_PICK_HEAD", "a cherry-pick"),
            ("REVERT_HEAD", "a revert"),
        ]
        .into_iter()
        .find(|(name, _)| self.git_dir.join(name).exists())
        .map(|(_, what)| what)
    }

    /// The checkout <path> is in, or None when it is in none.
    pub fn at(path: &Path) -> Result<Option<Checkout>> {
        Checkout::asking_git(path, &[])
    }

    /// `at`, for a command that runs in its caller's environment as it is
    /// (`builds bazel`, whose Bazel inherits it): git is asked without the
    /// caller's git variables, which a hook exports for its own repository,
    /// and this process keeps them.
    pub fn at_keeping_env(path: &Path) -> Result<Option<Checkout>> {
        Checkout::asking_git(path, &git_local_env_vars()?)
    }

    pub(crate) fn asking_git(path: &Path, unset: &[String]) -> Result<Option<Checkout>> {
        let mut command = git(path);
        for name in unset {
            command.env_remove(name);
        }
        let output = command
            .args([
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-common-dir",
                "--absolute-git-dir",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .context(|| format!("running git in {}", path.display()))?;
        if !output.status.success() {
            // git says "not a git repository" both for a folder outside any
            // repo and for a repo whose git dir it cannot open, so the answer
            // comes from the folders: a checkout whose git dir is still there
            // is one git failed to read, not one that is gone.
            if let Some(dot_git) = existing_git_dir_above(path) {
                let said = String::from_utf8_lossy(&output.stderr);
                fail!(
                    "git could not read the checkout at {}, whose git dir {} exists: {}",
                    path.display(),
                    dot_git.display(),
                    said.trim()
                );
            }
            return Ok(None);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut lines = text.lines();
        let (Some(top), Some(common), Some(git_dir)) = (lines.next(), lines.next(), lines.next())
        else {
            fail!("git rev-parse in {} printed {text:?}", path.display());
        };
        let common = PathBuf::from(common);
        let Some(main) = common.parent() else {
            fail!("git's common dir {} has no parent", common.display());
        };
        Ok(Some(Checkout {
            top: PathBuf::from(top),
            main: main.to_path_buf(),
            git_dir: PathBuf::from(git_dir),
        }))
    }

    /// The checkout <arg> names; fails when it is inside none.
    pub fn find(arg: &str) -> Result<Checkout> {
        match Checkout::at(Path::new(arg))? {
            Some(checkout) => Ok(checkout),
            None => fail!("{arg} is not inside a git checkout"),
        }
    }

    pub fn repo(&self) -> String {
        file_name(&self.main)
    }

    pub fn is_main(&self) -> bool {
        self.top == self.main
    }

    /// Is this one of the repo's own side worktrees,
    /// <main's folder>/../<repo>-worktrees/side-N? The one definition of what
    /// `builds` hands out, retires, claims and judges; a worktree anything
    /// else made (Claude Code's harness puts agents' under
    /// <main>/.claude/worktrees) is not one, and no command treats it as one.
    pub fn is_side(&self) -> bool {
        self.name_in_worktrees()
            .is_some_and(|name| is_side_name(&name))
    }

    /// Is this a worktree that jobs run in on a host,
    /// <main's folder>/../<repo>-worktrees/remote-<name>?
    pub fn is_job(&self) -> bool {
        self.name_in_worktrees()
            .is_some_and(|name| name.starts_with(crate::remote::JOB_WORKTREE_PREFIX))
    }

    /// The folder a job claims a job worktree with, <top>.job, while it runs
    /// there (job_claim.rs).
    pub fn job_claim_folder(&self) -> PathBuf {
        let mut folder = self.top.clone().into_os_string();
        folder.push(".job");
        PathBuf::from(folder)
    }

    /// The worktree's folder name, when it is in the repo's worktrees folder,
    /// <main's folder>/../<repo>-worktrees.
    pub fn name_in_worktrees(&self) -> Option<String> {
        let folder = worktrees_folder(&self.main)?;
        (self.top.parent() == Some(folder.as_path())).then(|| file_name(&self.top))
    }

    /// `main`, or the worktree's folder name.
    pub fn name(&self) -> String {
        if self.is_main() {
            "main".to_string()
        } else {
            file_name(&self.top)
        }
    }

    /// A claim is a file in the worktree's own git dir, so it goes when the
    /// worktree does.
    pub fn claim_file(&self) -> PathBuf {
        self.git_dir.join("builds-claim")
    }

    /// The worktree's last claim, which `claim::unclaim` moves here when it
    /// removes the claim. While the worktree has no claim, `builds new`
    /// (kept.rs) checks only the branches that HEAD's reflog shows a checkout
    /// moving away from after this claim began.
    pub fn last_claim_file(&self) -> PathBuf {
        self.git_dir.join("builds-last-claim")
    }

    /// The project the claim's work is in, a file in the worktree's git dir
    /// beside the claim. A repo two projects hold (agent-instructions holds
    /// both bae's and builds' work) has no one project of its own: the
    /// worktree names it.
    pub fn project_file(&self) -> PathBuf {
        self.git_dir.join("builds-project")
    }

    /// The project the worktree's project file names, or None when the
    /// worktree has no project file.
    pub fn claimed_project(&self) -> Result<Option<String>> {
        match std::fs::read_to_string(self.project_file()) {
            Ok(text) => Ok(Some(text.trim().to_string())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => fail!("reading {}: {error}", self.project_file().display()),
        }
    }

    /// The branch checked out, or None when HEAD is detached.
    pub fn branch(&self) -> Result<Option<String>> {
        let output = git(&self.top)
            .args(["branch", "--show-current"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .context(|| format!("running git in {}", self.top.display()))?;
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok(if branch.is_empty() {
            None
        } else {
            Some(branch)
        })
    }
}

/// Is <name> a side worktree's: `side-N`? A checkout's name says which kind
/// it is.
pub fn is_side_name(name: &str) -> bool {
    name.strip_prefix("side-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The folder that holds the worktrees of the repo whose main checkout is
/// <main>: <main's folder>/<repo>-worktrees. None for a main checkout at the
/// filesystem's root.
pub fn worktrees_folder(main: &Path) -> Option<PathBuf> {
    Some(
        main.parent()?
            .join(format!("{}-worktrees", file_name(main))),
    )
}

/// <f> over <items>, eight at a time, results in order.
pub fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    parallel_map_at_most(8, items, f)
}

/// <f> over <items>, <most> at a time, results in order.
pub fn parallel_map_at_most<T: Sync, R: Send>(
    most: usize,
    items: &[T],
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<R>>> =
        items.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..most.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    let result = f(&items[i]);
                    *results[i].lock().expect("no thread panicked holding it") = Some(result);
                }
            });
        }
    });
    results
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .expect("no thread panicked holding it")
                .expect("every item ran")
        })
        .collect()
}

/// The absolute path a symlink at <link> points at.
pub fn absolute_link_target(link: &Path) -> Result<PathBuf> {
    let target = std::fs::read_link(link).context(|| format!("reading link {}", link.display()))?;
    if target.is_absolute() {
        return Ok(target);
    }
    let parent = link.parent().expect("a link has a folder");
    let parent =
        std::fs::canonicalize(parent).context(|| format!("resolving {}", parent.display()))?;
    Ok(parent.join(target))
}

/// The worktrees of <top>'s repo, as `git worktree list` gives them.
pub fn worktrees_of(top: &Path) -> Result<Vec<PathBuf>> {
    Ok(worktree_list(top)?
        .into_iter()
        .map(|worktree| worktree.top)
        .collect())
}

/// One worktree of a repo and the branch it checks out.
pub struct Listed {
    pub top: PathBuf,
    /// None when HEAD is detached.
    pub branch: Option<String>,
}

impl Listed {
    /// Is the worktree's folder gone? git lists such an entry until someone
    /// prunes it, and still counts its branch as checked out, so a reader
    /// that opens the folder skips the entry and one that asks about branches
    /// keeps it.
    pub fn is_gone(&self) -> Result<bool> {
        let there = self
            .top
            .try_exists()
            .context(|| format!("reading {}", self.top.display()))?;
        Ok(!there)
    }
}

/// The worktrees of <top>'s repo, each with the branch it checks out, as
/// `git worktree list` gives them.
pub fn worktree_list(top: &Path) -> Result<Vec<Listed>> {
    let text = git_text(
        git(top).args(["worktree", "list", "--porcelain"]),
        "list worktrees",
    )?;
    let mut listed: Vec<Listed> = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            listed.push(Listed {
                top: PathBuf::from(path),
                branch: None,
            });
        } else if let Some(branch) = line.strip_prefix("branch refs/heads/")
            && let Some(last) = listed.last_mut()
        {
            last.branch = Some(branch.to_string());
        }
    }
    Ok(listed)
}

/// Every worktree of every repo of every project, main checkouts included, as
/// `git worktree list` gives them for each repo's main checkout on this Mac:
/// in repo order, each repo's main checkout first, then by path. A path git
/// lists that is no checkout of its own is left out and named on stderr.
pub fn project_checkouts(places: &Places) -> Result<Vec<Checkout>> {
    let mut repos = std::collections::BTreeSet::new();
    for store in crate::lists::store::stores(places)? {
        repos.extend(store.repos()?);
    }
    let mains =
        crate::main_checkout::main_checkouts(&places.home, repos.iter().map(String::as_str));
    let mut tops = Vec::new();
    for main in &mains {
        tops.extend(worktrees_of(main)?);
    }
    let found = parallel_map(&tops, |top| match top.is_dir() {
        true => Checkout::at(top),
        false => Ok(None),
    });
    let mut checkouts = Vec::new();
    for (top, found) in tops.iter().zip(found) {
        // A worktree whose `.git` file is gone, nested in another checkout,
        // reads as that checkout.
        match found?.filter(|checkout| checkout.top == *top) {
            Some(checkout) => checkouts.push(checkout),
            None => note(format!(
                "git lists the worktree {}, which is gone or no checkout of its own; builds leaves it out (`git worktree prune` removes it)",
                top.display()
            )),
        }
    }
    checkouts.sort_by_key(|checkout| (checkout.repo(), !checkout.is_main(), checkout.top.clone()));
    Ok(checkouts)
}

#[cfg(test)]
#[path = "checkout_tests.rs"]
mod tests;

/// Where builds reads <repo>'s commits from on this Mac: the checkout it runs
/// in when that is a checkout of <repo>, else the clone `~/dev/<repo>`.
pub fn local_source(places: &Places, repo: &str) -> Result<PathBuf> {
    let here = std::env::current_dir().context(|| "reading the working directory".to_string())?;
    if let Some(checkout) = Checkout::at(&here)?
        && checkout.repo() == repo
    {
        return Ok(checkout.top);
    }
    let clone = places.home.join(crate::host::clone_path(repo));
    if !clone.join(".git").exists() {
        fail!(
            "{repo} has no clone at {} to read commits from",
            clone.display()
        );
    }
    Ok(clone)
}

/// `local_source`, after a fetch from origin there, so that it holds the
/// commits origin has now.
pub fn fetched_local_source(places: &Places, repo: &str) -> Result<PathBuf> {
    let source = local_source(places, repo)?;
    crate::git::text(&source, &["fetch", "-q", "origin"])?;
    Ok(source)
}
