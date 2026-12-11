//! The git commands a review runs on a branch's commits: they summarize the
//! commits of a range, list the paths those commits change, leaving out the
//! folders no review reads (`Unread`), and cut a diff down to the lines a
//! person wrote (`written`).

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use crate::fail;
use crate::fail::{Context, Result};
use crate::review::files::{self, Patch};
use crate::review::groups::Changed;
use crate::review::noise::{Kind, LeftOut};
use crate::review::rules;

/// The full SHA of each of <revs>, in order; a rev that names no commit fails.
fn full_shas(repo: &Path, revs: &[String]) -> Result<Vec<String>> {
    revs.iter()
        .map(|rev| {
            Ok(crate::git::text(
                repo,
                &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
            )?
            .trim()
            .to_string())
        })
        .collect()
}

/// The folders of one repo that no review reads: the review's test cases
/// (`cases::DIR`), since a case holds old code on purpose, and the folders the
/// project's file names for the repo
/// (`lists::project_file::unread_folders`). builds leaves them out of every
/// diff and list of changed paths that a review reads, and `builds land` asks
/// the review about the rest.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Unread {
    folders: Vec<String>,
}

impl Unread {
    /// The unread folders of a repo whose project file names <folders>, each
    /// without its last slash.
    pub fn new(folders: &[String]) -> Unread {
        Unread {
            folders: folders.to_vec(),
        }
    }

    /// The unread folders of <repo>, of a project whose file names
    /// <folders> per repo (`lists::project_file::unread_folders`).
    pub fn of_repo(
        folders: &std::collections::BTreeMap<String, Vec<String>>,
        repo: &str,
    ) -> Unread {
        Unread::new(folders.get(repo).map_or(&[], Vec::as_slice))
    }

    fn folders(&self) -> impl Iterator<Item = &str> {
        std::iter::once(crate::review::cases::DIR).chain(self.folders.iter().map(String::as_str))
    }

    /// Whether <path> is in a folder no review reads.
    pub fn covers(&self, path: &str) -> bool {
        self.folders().any(|folder| {
            path.strip_prefix(folder)
                .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// The pathspecs that leave the unread folders out of what a git command
    /// reads. They go after `--`, beside the paths the command reads.
    pub fn excludes(&self) -> Vec<String> {
        self.folders()
            .map(|folder| format!(":(top,exclude,literal){folder}"))
            .collect()
    }

    /// The `--` and pathspecs that make a git command read every path but
    /// those of the unread folders.
    pub fn rest(&self) -> Vec<String> {
        let mut args = vec!["--".to_string(), ":(top)".to_string()];
        args.extend(self.excludes());
        args
    }
}

/// The commits past <base> up to <head>, oldest first, as a reviewer reads
/// them: each one's short sha and message, then the files it changes with the
/// lines it adds and removes. The <unread> folders are left out. A change that
/// moves between commits changes no file of the branch's net change, and shows
/// only here.
pub fn summary(repo: &Path, base: &str, head: &str, unread: &Unread) -> Result<String> {
    let range = format!("{base}..{head}");
    let rest = unread.rest();
    let mut args = vec![
        "log",
        "--reverse",
        "--no-renames",
        "--numstat",
        "--format=commit %h%n%B",
        &range,
    ];
    args.extend(rest.iter().map(String::as_str));
    crate::git::text(repo, &args)
}

/// Every path a commit of <revs> adds, changes or deletes (both paths of a
/// rename), except those in the <unread> folders, each once, in the order
/// first touched.
pub fn paths(repo: &Path, revs: &[String], unread: &Unread) -> Result<Vec<String>> {
    if revs.is_empty() {
        return Ok(Vec::new());
    }
    let shas = full_shas(repo, revs)?;
    let mut args: Vec<&str> = vec![
        "log",
        "--no-walk=unsorted",
        "--no-renames",
        "--name-only",
        "--format=",
    ];
    args.extend(shas.iter().map(String::as_str));
    let mut all: Vec<String> = Vec::new();
    for line in crate::git::text(repo, &args)?.lines() {
        if !line.is_empty() && !unread.covers(line) && !all.iter().any(|p| p == line) {
            all.push(line.to_string());
        }
    }
    Ok(all)
}

/// <patch> as a reviewer reads it, the lines people wrote, and what that
/// leaves out: without the lockfiles (`rules::is_lockfile`), without the
/// files that the `.gitattributes` of <head> marks `linguist-generated`, and
/// without each other file's noise (`Patch::without_noise`).
pub fn written(repo: &Path, head: &str, patch: &Patch) -> Result<(Patch, LeftOut)> {
    let paths: Vec<&str> = patch.files().map(|file| file.path.as_str()).collect();
    let generated = generated(repo, head, &paths)?;
    Ok(patch.without_noise(|path| {
        if rules::is_lockfile(path) {
            Some(Kind::Lockfile)
        } else {
            generated.contains(path).then_some(Kind::Generated)
        }
    }))
}

/// Those of <paths>, each from the top of the checkout that holds <repo>,
/// that the `.gitattributes` files of <head> mark `linguist-generated`.
fn generated(repo: &Path, head: &str, paths: &[&str]) -> Result<HashSet<String>> {
    if paths.is_empty() {
        return Ok(HashSet::new());
    }
    // git check-attr reads each path from the folder it runs in.
    let top = crate::git::text(repo, &["rev-parse", "--show-toplevel"])?;
    let top = Path::new(top.trim_end_matches('\n'));
    let source = format!("--source={head}");
    let args = ["check-attr", &source, "-z", "--stdin", "linguist-generated"];
    let named = || format!("git {} in {}", args.join(" "), top.display());
    let input: String = paths.iter().map(|path| format!("{path}\0")).collect();
    let mut command: Command = boards::git(top);
    let (output, written) = crate::child_input::run(command.args(args), input.as_bytes())
        .context(|| format!("running {}", named()))?;
    if !output.status.success() {
        fail!(
            "{} failed: {}",
            named(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    written.context(|| format!("writing the paths to {}", named()))?;
    // git prints each path, the attribute's name and its value.
    let text = String::from_utf8_lossy(&output.stdout);
    let fields: Vec<&str> = text.split_terminator('\0').collect();
    Ok(fields
        .chunks(3)
        .filter(|chunk| matches!(chunk, [_, _, "set" | "true"]))
        .map(|chunk| chunk[0].to_string())
        .collect())
}

/// Every path where a commit of <revs> has lines a reviewer reads (`written`,
/// as the `.gitattributes` of <head> says), both paths of a rename, except
/// those in the <unread> folders, each once, in the order first touched.
pub fn written_paths(
    repo: &Path,
    revs: &[String],
    head: &str,
    unread: &Unread,
) -> Result<Vec<String>> {
    if revs.is_empty() {
        return Ok(Vec::new());
    }
    let shas = full_shas(repo, revs)?;
    let [old_prefix, new_prefix] = files::git_prefix_args();
    let mut args: Vec<&str> = vec![
        "log",
        "--no-walk=unsorted",
        "--no-color",
        "--no-ext-diff",
        &old_prefix,
        &new_prefix,
        "-M",
        "-p",
        "--format=",
    ];
    args.extend(shas.iter().map(String::as_str));
    let patch = Patch::parse(crate::git::text(repo, &args)?)?;
    Ok(written(repo, head, &patch)?
        .0
        .paths()
        .into_iter()
        .filter(|path| !unread.covers(path))
        .collect())
}

/// The paths where each of <shas> has lines a reviewer reads
/// (`written_paths`, as the `.gitattributes` of the newest one says), in the
/// order given, each against the commit's parent. A commit with no parent
/// adds each of its files, so it changes none only in comments.
pub fn paths_of_each(repo: &Path, shas: &[String], unread: &Unread) -> Result<Vec<Changed>> {
    if shas.is_empty() {
        return Ok(Vec::new());
    }
    // The commits no other of <shas> descends from: the branch's head, for
    // the commits of one branch, in whatever order <shas> names them.
    let mut args = vec!["merge-base", "--independent"];
    args.extend(shas.iter().map(String::as_str));
    let tips = crate::git::text(repo, &args)?;
    let Some(head) = tips.lines().next() else {
        fail!("git {} printed no commit", args.join(" "));
    };
    shas.iter()
        .map(|sha| {
            let paths = written_paths(repo, std::slice::from_ref(sha), head, unread)?;
            let only_comments = match crate::git::resolve_revision(repo, &format!("{sha}^"))? {
                Some(parent) => {
                    crate::comment_change::paths_only_in_comments(repo, &parent, sha, &paths)?
                }
                None => Vec::new(),
            };
            Ok(Changed {
                paths,
                only_comments,
            })
        })
        .collect()
}

#[cfg(test)]
#[path = "commits_tests.rs"]
mod tests;
