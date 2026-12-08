//! Which checkout a path is in, and the build roots on the volume.
//!
//! Every checkout owns one build root, <root>/<repo>/<checkout>, where
//! <checkout> is `main` for the main checkout (the folder holding the common
//! .git) and the worktree's folder name (side-N) for any other. The root's
//! `.checkout` file names the checkout it belongs to; a root whose checkout is
//! gone, or is no longer that worktree, is gone too and prune deletes it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use boards::{git, git_text};

use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::places::Places;
use crate::text::sort_collated;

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
/// checkout, and each of another repo's build roots reads as gone. Every
/// command that runs git drops them first.
pub fn drop_git_local_env() -> Result<()> {
    for name in git_local_env_vars()? {
        // Runs before any thread starts.
        unsafe { std::env::remove_var(name) };
    }
    Ok(())
}

pub fn git_local_env_vars() -> Result<Vec<String>> {
    let mut command = Command::new("git");
    command.args(["rev-parse", "--local-env-vars"]);
    let listed = git_text(&mut command, "list its local variables")?;
    Ok(listed.split_whitespace().map(str::to_string).collect())
}

/// The name of the file in a host's app checkout's git dir that names its
/// lane (`Checkout::app_lane_file`).
pub const APP_LANE_FILE: &str = "builds-app-lane";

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
    /// The checkout <path> is in, or None when it is in none.
    pub fn at(path: &Path) -> Result<Option<Checkout>> {
        Checkout::asking_git(path, &[])
    }

    /// `at`, for a command that runs in its caller's environment as it is
    /// (`builds cargo`, whose cargo inherits it): git is asked without the
    /// caller's git variables, which a hook exports for its own repository,
    /// and this process keeps them.
    pub fn at_keeping_env(path: &Path) -> Result<Option<Checkout>> {
        Checkout::asking_git(path, &git_local_env_vars()?)
    }

    fn asking_git(path: &Path, unset: &[String]) -> Result<Option<Checkout>> {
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
    /// <main's folder>/../<repo>-worktrees/remote-<name>
    /// (`remote::pinned_name`)?
    pub fn is_job(&self) -> bool {
        self.name_in_worktrees()
            .is_some_and(|name| name.starts_with(crate::remote::JOB_WORKTREE_PREFIX))
    }

    /// The folder a job claims a job worktree with, <top>.job, while it runs
    /// there (remote_worktrees.rs).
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

    pub fn build_root(&self, places: &Places) -> PathBuf {
        places.checkout_root(self.repo(), self.name())
    }

    /// The file in a host's app checkout's own git dir that names the lane it
    /// is an app checkout of (`app_lane`), so the mark goes when the worktree
    /// does.
    pub fn app_lane_file(&self) -> PathBuf {
        self.git_dir.join(APP_LANE_FILE)
    }

    /// The lane this is its repo's app checkout of, if it is one (main keeps
    /// its builds warm too, but is not one). This Mac's lanes' sets name its
    /// app checkouts (`Places::app_lane_of`). A host has no sets: they stay on
    /// the Mac that sends the host its builds, which names the host's
    /// checkouts there as <host>:<name>. So the script that makes or switches
    /// an app checkout on a host writes its lane to `app_lane_file`, and a
    /// host reads that.
    pub fn app_lane(&self, places: &Places) -> Result<Option<Lane>> {
        AppLanes::new(places).of(self)
    }

    /// `app_lane` on a host, from `app_lane_file`.
    fn app_lane_written(&self, places: &Places) -> Result<Option<Lane>> {
        let file = self.app_lane_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => match crate::repo_lanes::parse(places, &self.repo(), text.trim()) {
                Ok(lane) => Ok(Some(lane)),
                Err(error) => fail!("{} holds {text:?}: {}", file.display(), error.text()),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => fail!("reading {}: {error}", file.display()),
        }
    }

    /// Does this checkout keep its builds warm, as main and the app checkouts
    /// do? The person installs from main and tests agents' app builds in the
    /// app checkouts. The free-space floor never deletes their folders (an
    /// app checkout's folders of the other lane excepted, see
    /// `BuildDir::is_app_in`), and `prune --idle` leaves them unless
    /// --include-warm; the caps still apply to them.
    pub fn keeps_warm(&self, places: &Places) -> Result<bool> {
        Ok(self.is_main() || self.app_lane(places)?.is_some())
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

    /// A repo's folder sits beside DerivedData, caches and .trash at the
    /// volume's root, so a repo can't take one of their names.
    pub fn require_repo_name(&self, places: &Places) -> Result<()> {
        let repo = self.repo();
        if places.is_reserved_name(&repo) {
            fail!(
                "repo {repo} would build into {}, which builds keeps for something else",
                places.root.join(&repo).display()
            );
        }
        Ok(())
    }
}

/// Is <name> a side worktree's: `side-N`? A checkout's name says which kind
/// it is: no app checkout takes such a name
/// (`lane::require_app_checkout_name`).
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

/// A build root on the volume and what its `.checkout` says.
#[derive(Clone, Debug)]
pub struct Root {
    /// <root>/<repo>/<checkout>
    pub path: PathBuf,
    /// The checkout `.checkout` names.
    pub top: PathBuf,
    /// That checkout, while it is still a worktree whose build root is this
    /// one; None when it is gone.
    pub live: Option<Checkout>,
}

/// The file in a build root that names the checkout the root belongs to.
const MARKER: &str = ".checkout";

impl Root {
    /// Is <path> a build root: does it hold the marker that names its
    /// checkout?
    pub fn is_at(path: &Path) -> bool {
        path.join(MARKER).is_file()
    }

    /// The checkout that the marker of the build root at <path> names; None
    /// when <path> has no marker.
    pub fn named_top(path: &Path) -> Result<Option<PathBuf>> {
        let marker = path.join(MARKER);
        match std::fs::read_to_string(&marker) {
            Ok(text) => Ok(Some(PathBuf::from(text.trim_end_matches('\n')))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => fail!("reading {}: {error}", marker.display()),
        }
    }

    /// The build root at or above <path>: the nearest folder that holds a
    /// marker; None when no folder does.
    pub fn holding(path: &Path) -> Result<Option<PathBuf>> {
        for dir in path.ancestors() {
            if crate::whole_file::stat(&dir.join(MARKER))?.is_some_and(|meta| meta.is_file()) {
                return Ok(Some(dir.to_path_buf()));
            }
        }
        Ok(None)
    }

    /// Writes the marker of the build root at <path>, naming the checkout at
    /// <top>; roots.rs `make` is its one caller.
    pub(crate) fn mark(path: &Path, top: &Path) -> Result<()> {
        let marker = path.join(MARKER);
        std::fs::write(&marker, format!("{}\n", top.display()))
            .context(|| format!("writing {}", marker.display()))
    }

    /// The root at <path>, or None when it has no marker.
    pub fn read(places: &Places, path: &Path) -> Result<Option<Root>> {
        let Some(top) = Root::named_top(path)? else {
            return Ok(None);
        };
        let live = if top.is_dir() {
            Checkout::at(&top)?
                .filter(|checkout| checkout.top == top && checkout.build_root(places) == path)
        } else {
            None
        };
        Ok(Some(Root {
            path: path.to_path_buf(),
            top,
            live,
        }))
    }

    pub fn name(&self) -> String {
        file_name(&self.path)
    }

    /// Is this the root of a live checkout that keeps its builds warm
    /// (`Checkout::keeps_warm`)? A gone checkout keeps nothing warm.
    pub fn keeps_warm(&self, places: &Places) -> Result<bool> {
        match &self.live {
            Some(checkout) => checkout.keeps_warm(places),
            None => Ok(false),
        }
    }

    /// The lane this root's live checkout is an app checkout of
    /// (`Checkout::app_lane`); None for a gone checkout.
    pub fn app_lane(&self, places: &Places) -> Result<Option<Lane>> {
        match &self.live {
            Some(checkout) => checkout.app_lane(places),
            None => Ok(None),
        }
    }

    /// Is this an app checkout of either lane?
    pub fn is_app_checkout(&self, places: &Places) -> Result<bool> {
        Ok(self.app_lane(places)?.is_some())
    }
}

/// The lanes of many checkouts (`Checkout::app_lane`), reading whether this
/// is a host, and each repo's sets of app checkouts, once for all of them.
pub struct AppLanes<'a> {
    places: &'a Places,
    host: Option<bool>,
    /// Each repo's lanes with the app checkouts of each, by repo.
    sets: HashMap<String, Vec<(Lane, Vec<String>)>>,
}

impl<'a> AppLanes<'a> {
    pub fn new(places: &'a Places) -> AppLanes<'a> {
        AppLanes {
            places,
            host: None,
            sets: HashMap::new(),
        }
    }

    /// The lane <checkout> is an app checkout of (`Checkout::app_lane`).
    pub fn of(&mut self, checkout: &Checkout) -> Result<Option<Lane>> {
        if checkout.is_main() {
            return Ok(None);
        }
        let host = match self.host {
            Some(host) => host,
            None => *self.host.insert(self.places.is_host()?),
        };
        if host {
            return checkout.app_lane_written(self.places);
        }
        self.in_sets(&checkout.repo(), &checkout.name())
    }

    /// The lane whose set of <repo>'s app checkouts on this Mac names
    /// <entry> (`Places::app_lane_of`).
    pub fn in_sets(&mut self, repo: &str, entry: &str) -> Result<Option<Lane>> {
        if !self.sets.contains_key(repo) {
            let mut sets = Vec::new();
            for lane in crate::repo_lanes::with_files(self.places, repo)? {
                sets.push((lane, self.places.app_checkouts_of(repo, lane)?));
            }
            self.sets.insert(repo.to_string(), sets);
        }
        Ok(self.sets[repo]
            .iter()
            .find(|(_, set)| set.iter().any(|name| name == entry))
            .map(|(lane, _)| *lane))
    }
}

/// Every build root on the volume (<root>/*/*/.checkout), in glob order.
pub fn all_root_paths(places: &Places) -> Result<Vec<PathBuf>> {
    let mut markers = Vec::new();
    for repo in visible_dirs(&places.root)? {
        for checkout in visible_dirs(&repo)? {
            if Root::is_at(&checkout) {
                markers.push(checkout.join(MARKER));
            }
        }
    }
    sort_collated(&mut markers);
    Ok(markers
        .into_iter()
        .map(|marker| {
            marker
                .parent()
                .expect("a marker has a folder")
                .to_path_buf()
        })
        .collect())
}

/// Every build root, each read (git runs for each, so several at a time).
pub fn all_roots(places: &Places) -> Result<Vec<Root>> {
    let paths = all_root_paths(places)?;
    let read = parallel_map(&paths, |path| Root::read(places, path));
    let mut roots = Vec::new();
    for root in read {
        if let Some(root) = root? {
            roots.push(root);
        }
    }
    Ok(roots)
}

fn visible_dirs(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", dir.display()),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", dir.display()))?;
        if entry.file_name().as_encoded_bytes().first() == Some(&b'.') {
            continue;
        }
        // `*/*/.checkout` follows links, as a glob does.
        if entry.path().is_dir() {
            found.push(entry.path());
        }
    }
    Ok(found)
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

#[cfg(test)]
#[path = "checkout_tests.rs"]
mod tests;
