//! The Bazel targets that a change alters: `builds bazel --affected` builds or
//! tests those of the branch's changes (`of_branch`), and the hook and landing
//! pick what to check with them (bazel_checks.rs).
//!
//! A change is a pair of git trees: the one before it and the one after it.
//! `between` has bazel-diff (bazel_diff.rs) hash each target of both trees'
//! graphs, its definition and its inputs, and keeps the targets of the tree
//! after it whose hash differs. So a change to a BUILD or .bzl file,
//! MODULE.bazel or Cargo.lock alters the targets whose definition or inputs it
//! changes, and no others. The graphs come from `bazel query`, which applies
//! no .bazelrc flag, so a change to .bazelrc alters no target.
//!
//! bazel-diff reads a checkout, so builds writes each tree into one folder for
//! each repo on the build volume, `<volume>/.affected/<repo>/tree`, which all
//! the repo's worktrees share under a lock: one Bazel output base and server
//! beside the checkouts', and no step moves a checkout's HEAD, index or files.

use std::path::{Path, PathBuf};

use crate::bazel::{Download, Invocation, Verb};
use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;
use crate::priority::Priority;

/// The volume's folder of the trees that builds compares and of bazel-diff.
pub const FOLDER: &str = ".affected";

/// The targets that a change alters, as the tree after it has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Altered {
    /// The tree before the change declares no Bazel workspace, so each target
    /// is new.
    Everything,
    Targets {
        /// Each target whose definition or inputs differ, through however many
        /// dependencies.
        all: Vec<String>,
        /// Those of `all` whose own definition or source files differ.
        direct: Vec<String>,
    },
}

/// The query expression of <targets>, each quoted, or None for none.
pub fn set_of(targets: &[String]) -> Option<String> {
    if targets.is_empty() {
        return None;
    }
    let quoted: Vec<String> = targets
        .iter()
        .map(|target| format!("\"{target}\""))
        .collect();
    Some(format!("set({})", quoted.join(" ")))
}

/// The query of the targets of <set> tagged <tag>.
pub fn tagged(tag: &str, set: &str) -> String {
    format!(r#"attr(tags, "[\[ ]{tag}[,\]]", {set})"#)
}

/// <set> without the targets tagged `manual`, which `//...` does not name.
fn without_manual(set: &str) -> String {
    format!("({set} except {})", tagged("manual", "//..."))
}

impl Altered {
    /// The query expression of every altered target, those tagged `manual`
    /// too, or None when the change alters none.
    pub fn every(&self) -> Option<String> {
        match self {
            Altered::Everything => Some("//...".to_string()),
            Altered::Targets { all, .. } => set_of(all),
        }
    }

    /// The query expression of every altered target not tagged `manual`, or
    /// None when the change alters none.
    pub fn reach(&self) -> Option<String> {
        self.every().map(|set| without_manual(&set))
    }

    /// `reach` of the targets whose own definition or source files differ.
    pub fn directly(&self) -> Option<String> {
        match self {
            Altered::Everything => self.reach(),
            Altered::Targets { direct, .. } => set_of(direct).map(|set| without_manual(&set)),
        }
    }
}

/// The tree of <commit> in the repo at <top>.
pub fn committed(top: &Path, commit: &str) -> Result<String> {
    let tree = crate::git::text(
        top,
        &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
    )?;
    Ok(tree.trim().to_string())
}

/// The tree of the index of the checkout at <top>: what a commit would hold.
pub fn staged(top: &Path) -> Result<String> {
    Ok(crate::git::text(top, &["write-tree"])?.trim().to_string())
}

/// The tree of the files of the checkout at <top> as they are: committed or
/// not, and untracked ones that git does not ignore. It stages them in a copy
/// of the index, so the checkout's own index stays as it is.
pub fn working(top: &Path) -> Result<String> {
    let index = crate::git::text(
        top,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )?;
    let index = PathBuf::from(index.trim_end());
    let copy = std::env::temp_dir().join(format!("builds-index-{}", crate::text::staged_suffix()));
    match std::fs::copy(&index, &copy) {
        Ok(_) => {}
        Err(error) if crate::fail::gone(&error) => {}
        Err(error) => fail!("copying {}: {error}", index.display()),
    }
    let git = |args: &[&str]| {
        boards::git_text(
            boards::git(top).args(args).env("GIT_INDEX_FILE", &copy),
            &format!("run git {} in {}", args.join(" "), top.display()),
        )
    };
    let tree = git(&["add", "-A"]).and_then(|_| git(&["write-tree"]));
    let removed = crate::whole_file::remove_if_present(&copy);
    let tree = tree?;
    removed?;
    Ok(tree.trim().to_string())
}

/// The folder in <places> of the trees of the repo whose git folder, which its
/// worktrees share, is <git>: named for the folder that holds <git>, with a
/// hash of its path that tells repos of one name apart.
fn repo_folder(places: &Places, git: &Path) -> PathBuf {
    use sha2::Digest;
    let hash = format!(
        "{:x}",
        sha2::Sha256::digest(git.as_os_str().as_encoded_bytes())
    );
    let holder = git.parent().expect("a git folder is in a folder");
    let name = crate::checkout::file_name(holder);
    places
        .root
        .join(FOLDER)
        .join(format!("{name}-{}", &hash[..12]))
}

/// Makes <folder> hold the files of <tree>, a tree of the repo whose git
/// folder is <git>, and no other file. <index> records what <folder> holds, so
/// only the files that differ are written, and Bazel reads only those again.
pub fn materialize(git: &Path, tree: &str, folder: &Path, index: &Path) -> Result<()> {
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    // A git that was killed left its lock; the caller holds the folder's lock,
    // so no other one runs.
    let lock = index.with_extension("lock");
    crate::whole_file::remove_if_present(&lock)?;
    for args in [
        &["read-tree", "--reset", "-u", tree][..],
        &["checkout-index", "--all", "--force"],
        &["clean", "-q", "-ffdx"],
    ] {
        let mut command = boards::git(folder);
        command
            .env("GIT_DIR", git)
            .env("GIT_WORK_TREE", folder)
            .env("GIT_INDEX_FILE", index)
            .args(args);
        boards::git_text(
            &mut command,
            &format!("run git {} in {}", args.join(" "), folder.display()),
        )?;
    }
    Ok(())
}

/// The targets that the change from the tree <before> to the tree <after> of
/// the repo of the checkout at <top> alters.
pub fn between(top: &Path, before: &str, after: &str) -> Result<Altered> {
    if before == after {
        return Ok(Altered::Targets {
            all: Vec::new(),
            direct: Vec::new(),
        });
    }
    if crate::git::file_text(top, before, crate::bazel_checks::MODULE)?.is_none() {
        return Ok(Altered::Everything);
    }
    let places = Places::from_env()?;
    places.require_volume()?;
    let git = crate::git::text(
        top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let git = PathBuf::from(git.trim_end());
    let folder = repo_folder(&places, &git);
    std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
    let _alone = crate::flock::lock_creating(&folder.join(".lock"), libc::LOCK_EX)?;
    let tree = folder.join("tree");
    let index = folder.join("index");
    let diff = crate::bazel_diff::BazelDiff::pinned(&places)?;
    materialize(&git, before, &tree, &index)?;
    // A package that fails to load before the change counts as new, so that a
    // change that repairs it is checked.
    let start = diff.hashes(&tree, &folder.join("before"), true)?;
    materialize(&git, after, &tree, &index)?;
    let end = diff.hashes(&tree, &folder.join("after"), false)?;
    read(&diff.impacted(&tree, &start, &end)?)
}

/// What bazel-diff's list of impacted targets, <json>, alters: each entry's
/// `label`, and whether it is direct, a `targetDistance` of 0 from a target
/// whose own definition or source files differ.
pub fn read(json: &str) -> Result<Altered> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        label: String,
        target_distance: u32,
    }
    let entries: Vec<Entry> =
        serde_json::from_str(json).context(|| "reading bazel-diff's impacted targets".into())?;
    let direct = entries
        .iter()
        .filter(|entry| entry.target_distance == 0)
        .map(|entry| entry.label.clone())
        .collect();
    Ok(Altered::Targets {
        all: entries.into_iter().map(|entry| entry.label).collect(),
        direct,
    })
}

/// The targets that `--affected` stands for in the checkout that holds
/// <dir>: the rules that the branch's changes alter, committed or not, since
/// its merge base with origin/main, none tagged `manual`, for a command that
/// named the project <project>.
pub fn of_branch(dir: &Path, project: Option<&str>) -> Result<Vec<String>> {
    let top = PathBuf::from(crate::git::text(dir, &["rev-parse", "--show-toplevel"])?.trim());
    let base = crate::git::merge_base(&top, "HEAD")?;
    let altered = between(&top, &committed(&top, &base)?, &working(&top)?)?;
    match altered.reach() {
        Some(reach) => query(&top, &format!("kind(rule, {reach})"), project),
        None => Ok(Vec::new()),
    }
}

/// The labels that <expression> names in the workspace at <top>. The
/// expression goes to Bazel in a file, since one of many targets is longer
/// than a command line may be.
pub fn query(top: &Path, expression: &str, project: Option<&str>) -> Result<Vec<String>> {
    let file = std::env::temp_dir().join(format!("builds-query-{}", crate::text::staged_suffix()));
    std::fs::write(&file, expression).context(|| format!("writing {}", file.display()))?;
    let invocation = Invocation {
        checkout: top.to_path_buf(),
        verb: Verb::Query,
        args: vec![
            "--output=label".to_string(),
            format!("--query_file={}", file.display()),
        ],
        priority: Priority::Normal,
        queue: crate::bazel::Queue::InTurn,
        download: Download::Reports,
        project: project.map(str::to_string),
        app: false,
    };
    let ran = crate::bazel::output(&invocation);
    let removed = std::fs::remove_file(&file).context(|| format!("removing {}", file.display()));
    let (code, kept) = ran?;
    removed?;
    if code != 0 {
        fail!(
            "bazel query {expression} failed (exit {code}):\n{}",
            kept.stderr.trim_end()
        );
    }
    Ok(kept
        .stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

#[cfg(test)]
#[path = "affected_tests.rs"]
mod tests;
