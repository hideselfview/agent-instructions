//! What git says about commits and revisions of a repo, and the steps that
//! throw away a worktree's changes and a branch. Every caller reads the same
//! answers and errors from here: a revision that names nothing is `None`, and
//! any other git failure is an error that quotes git.

use std::path::Path;
use std::process::Stdio;

use crate::fail;
use crate::fail::{Context, Result};

/// What <args> prints in <repo>, or why it failed.
pub fn text(repo: &Path, args: &[&str]) -> Result<String> {
    Ok(boards::git_text(
        boards::git(repo).args(args),
        &format!("run git {} in {}", args.join(" "), repo.display()),
    )?)
}

/// The first 12 characters of a commit id.
pub fn short(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}

/// Whether <commit> is <rev> or reachable from it in the repo at <repo>. A
/// failure of git itself, such as an unknown rev, is an error, not a no.
pub fn is_ancestor(repo: &Path, commit: &str, rev: &str) -> Result<bool> {
    let output = boards::git(repo)
        .args(["merge-base", "--is-ancestor", commit, rev])
        .stdin(Stdio::null())
        .output()
        .context(|| format!("running git in {}", repo.display()))?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => fail!(
            "git could not tell whether {commit} is on {rev} in {}: {}",
            repo.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

/// The text of <path> in the commit or tree <rev> of <repo>, or None when
/// <rev> has no file there (a submodule is no file).
pub fn file_text(repo: &Path, rev: &str, path: &str) -> Result<Option<String>> {
    let entry = text(repo, &["ls-tree", "-z", "--full-tree", rev, "--", path])?;
    let blob = entry.split('\0').find_map(|line| {
        let (meta, named) = line.split_once('\t')?;
        let mut fields = meta.split(' ');
        let (_, kind, sha) = (fields.next()?, fields.next()?, fields.next()?);
        (named == path && kind == "blob").then_some(sha)
    });
    match blob {
        Some(sha) => text(repo, &["cat-file", "blob", sha]).map(Some),
        None => Ok(None),
    }
}

/// The full id of the commit <rev> names in <repo>; fails for a rev that
/// names none.
pub fn resolve(repo: &Path, rev: &str) -> Result<String> {
    Ok(text(
        repo,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?
    .trim()
    .to_string())
}

/// The commit where <commit>'s branch left origin/main in <repo>.
pub fn merge_base(repo: &Path, commit: &str) -> Result<String> {
    Ok(text(repo, &["merge-base", commit, "origin/main"])?
        .trim()
        .to_string())
}

/// The names in <text>, a git listing that `-z` ends with a NUL each.
pub(crate) fn nul_list(text: &str) -> Vec<String> {
    text.split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// The paths that differ between the commits <from> and <to> in <repo>,
/// relative to its top, a renamed file as its old path and its new one.
pub fn paths_between(repo: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    let diff = text(
        repo,
        &["diff", "--name-only", "-z", "--no-renames", from, to],
    )?;
    Ok(nul_list(&diff))
}

/// The full object ID of <rev>, or None when Git cannot find it. Quiet
/// verification exits 1 both for a missing revision and for a broken ref,
/// but emits a diagnostic for the broken ref.
pub fn resolve_revision(dir: &Path, rev: &str) -> Result<Option<String>> {
    resolve_revision_with(boards::git(dir), dir, rev)
}

/// `resolve_revision` with <command>, a git command in <dir>, for a caller
/// that sets up the command's environment.
pub fn resolve_revision_with(
    mut command: std::process::Command,
    dir: &Path,
    rev: &str,
) -> Result<Option<String>> {
    let output = command
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options", rev])
        .stdin(Stdio::null())
        .output()
        .context(|| format!("Git could not start in {} to resolve {rev}", dir.display()))?;
    match output.status.code() {
        Some(0) => Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        )),
        Some(1) if output.stderr.is_empty() => Ok(None),
        _ => {
            let error = format!(
                "Git could not resolve {rev} in {} ({}).\n{}",
                dir.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            fail!("{}", error.trim_end());
        }
    }
}

/// The immutable tip of a named local branch, or None when it is absent.
pub fn branch_tip(dir: &Path, branch: &str) -> Result<Option<String>> {
    resolve_revision(dir, &format!("refs/heads/{branch}"))
}

/// Does branch <branch> exist in the repo of <dir>?
pub fn branch_exists(dir: &Path, branch: &str) -> Result<bool> {
    Ok(branch_tip(dir, branch)?.is_some())
}

/// Detaches the worktree <top> at origin/main, discarding the files not
/// committed (ignored files, such as the build links, stay).
pub fn detach_at_main(top: &Path) -> Result<()> {
    boards::git_text(
        boards::git(top).args([
            "-c",
            "core.hooksPath=/dev/null",
            "checkout",
            "-q",
            "-f",
            "--detach",
            "origin/main",
        ]),
        "detach the worktree at origin/main",
    )?;
    boards::git_text(
        boards::git(top).args(["clean", "-f", "-d", "-q"]),
        "remove the files not committed",
    )?;
    Ok(())
}

/// Deletes <branch> of the repo at <repo>, when the repo still has it.
pub fn delete_branch(repo: &Path, branch: &str) -> Result<()> {
    if branch_exists(repo, branch)? {
        text(repo, &["branch", "-q", "-D", branch])?;
    }
    Ok(())
}

/// Whether the repo at <repo> has the commit <sha>.
pub fn commit_exists(repo: &Path, sha: &str) -> Result<bool> {
    // `cat-file -e` exits 128 when it cannot resolve an absent commit with
    // the `^{commit}` suffix. Quiet rev-parse returns 1 without output then.
    Ok(resolve_revision(repo, &format!("{sha}^{{commit}}"))?.is_some())
}

/// The patch id `git patch-id --stable` gives each change in <patches>, the
/// output of `git diff` or `git log -p`, in order: the same for a rebase that
/// keeps the change's lines. A change that adds and removes no line has none.
pub fn patch_ids(patches: &str) -> Result<Vec<String>> {
    use std::io::Write;
    let mut child = std::process::Command::new("git")
        .args(["patch-id", "--stable"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context(|| "running git patch-id".to_string())?;
    let mut input = child.stdin.take().expect("stdin is piped");
    // A thread writes, so a long input never fills the output pipe while
    // this one waits to finish writing.
    let patches = patches.to_string();
    let writer = std::thread::spawn(move || input.write_all(patches.as_bytes()));
    let output = child
        .wait_with_output()
        .context(|| "running git patch-id".to_string())?;
    writer
        .join()
        .expect("the writer does not panic")
        .context(|| "writing to git patch-id".to_string())?;
    if !output.status.success() {
        fail!(
            "git patch-id failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect())
}

/// The patch ids of <head>'s own commits in <repo>, oldest first: those
/// <upstream> lacks, less each whose change <upstream> has in a commit of its
/// own (`git log --cherry-pick`), and less merges. A rebase onto a newer
/// <upstream> keeps them while it keeps the lines of each commit, and when it
/// drops a commit whose change <upstream> took meanwhile.
pub fn own_patch_ids(repo: &Path, upstream: &str, head: &str) -> Result<Vec<String>> {
    let range = format!("{upstream}...{head}");
    let patches = text(
        repo,
        &[
            "log",
            "--reverse",
            "--right-only",
            "--cherry-pick",
            "--no-merges",
            "-p",
            "--format=commit %H",
            &range,
        ],
    )?;
    patch_ids(&patches)
}

/// The commits past <base> up to <head>, oldest first.
pub fn commits_in_range(repo: &Path, base: &str, head: &str) -> Result<Vec<String>> {
    Ok(
        text(repo, &["rev-list", "--reverse", &format!("{base}..{head}")])?
            .lines()
            .map(str::to_string)
            .collect(),
    )
}

#[cfg(test)]
#[path = "git_tests.rs"]
mod tests;
