//! Whether a landing undoes work that another landing put on origin/main after
//! the landing's branch began. A rebase whose conflict took the branch's old
//! side drops the lines of a commit that landed meanwhile, and the result
//! cherry-picks and passes the checks like any other, so land reads the
//! landing's change for it before it fetches anything.
//!
//! The branch began at the oldest commit its reflog names, where that commit
//! meets origin/main (their merge base). A detached HEAD, or a branch whose
//! reflog is empty (expired), gives no such commit, so land says that it
//! cannot tell which landings came after the branch began, and checks
//! nothing. Land picks
//! each commit the landing names, so the landing's change is a run of
//! consecutive named commits, or several runs when it leaves commits of the
//! branch between them. Each commit of origin/main below a run's parent that
//! landed after the branch began is a landed commit, and the run's change
//! from that parent undoes a hunk of it:
//!
//!   - when it removes each line of the hunk that the commit added and the
//!     parent still has from it, whatever it puts in their place: a conflict
//!     resolved to the branch's side replaces the landed lines with the
//!     branch's own;
//!   - when the parent has no line the hunk added, and the run adds back, in
//!     order, the lines the hunk removed.
//!
//! Only lines with a letter or digit count, so a blank line or a lone brace
//! neither makes a hunk nor keeps one from being undone, and a change to some
//! of a hunk's lines does not undo it.
//!
//! Land refuses a landing that undoes such a hunk, unless the message of one
//! of its commits names the landed commit: by its subject, or by an
//! abbreviation of its id of at least 7 characters, as `git revert` writes.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::*;
use crate::derive::merge_base;
use crate::review::files::{LineRange, Patch, git_prefix_args, hunk_ranges};

/// A commit of origin/main whose hunks the landing undoes.
struct Undone {
    landed: String,
    subject: String,
    /// Each file the landing undoes the commit's hunks in, with how many.
    files: BTreeMap<String, usize>,
}

/// One hunk of a diff with no context lines.
struct Hunk {
    /// The lines the hunk replaces, in the old file.
    old: LineRange,
    /// The lines the hunk puts in their place, in the new file.
    new: LineRange,
    removed: Vec<String>,
    added: Vec<String>,
}

/// One file of a diff with no context lines.
struct FileHunks {
    /// Its path before the diff: the path it renames from, else its path.
    old: String,
    /// Its path after the diff, or before it when the diff deletes it.
    new: String,
    hunks: Vec<Hunk>,
}

/// One line of a file as `git blame` gives it.
struct Blamed {
    /// The commit that put the line there.
    commit: String,
    /// The file's path in that commit, and the line's number there.
    path: String,
    origin: i64,
    /// The line's number in the blamed file.
    line: i64,
    text: String,
}

/// Whether the line says something: a blank line or one of brackets and
/// punctuation alone changes no meaning on its own.
fn has_word(line: &str) -> bool {
    line.chars().any(char::is_alphanumeric)
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    crate::app_config::run_git(dir, args)
}

/// The files and hunks of the diff that `git <verb> <args>` prints, run with
/// no context lines and the path prefixes the patch parser reads.
fn file_hunks(dir: &Path, verb: &str, args: &[&str]) -> Result<Vec<FileHunks>> {
    let [old_prefix, new_prefix] = git_prefix_args();
    let mut all = vec![
        verb,
        "-U0",
        "-M",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        &old_prefix,
        &new_prefix,
    ];
    all.extend(args);
    let patch = Patch::parse(git(dir, &all)?)?;
    let mut files = Vec::new();
    for file in patch.files() {
        let mut hunks: Vec<Hunk> = Vec::new();
        for line in file.text.lines() {
            if line.starts_with("@@") {
                let Some((old, new)) = hunk_ranges(line) else {
                    fail!("git printed a hunk header builds cannot read: {line:?}");
                };
                hunks.push(Hunk {
                    old,
                    new,
                    removed: Vec::new(),
                    added: Vec::new(),
                });
            } else if let Some(hunk) = hunks.last_mut() {
                if let Some(text) = line.strip_prefix('-') {
                    hunk.removed.push(text.to_string());
                } else if let Some(text) = line.strip_prefix('+') {
                    hunk.added.push(text.to_string());
                }
            }
        }
        files.push(FileHunks {
            old: file
                .renamed_from
                .clone()
                .unwrap_or_else(|| file.path.clone()),
            new: file.path.clone(),
            hunks,
        });
    }
    Ok(files)
}

/// Each line of <path> at <base>, blamed only as far back as <began>.
fn blame(dir: &Path, began: &str, base: &str, path: &str) -> Result<Vec<Blamed>> {
    let text = git(
        dir,
        &[
            "blame",
            "--line-porcelain",
            &format!("{began}..{base}"),
            "--",
            path,
        ],
    )?;
    let mut lines = Vec::new();
    let mut header: Option<(String, i64, i64)> = None;
    let mut origin_path = String::new();
    for line in text.lines() {
        if let Some(content) = line.strip_prefix('\t') {
            let Some((commit, origin, at)) = header.take() else {
                fail!("git blame printed a line of {path} with no header");
            };
            lines.push(Blamed {
                commit,
                path: std::mem::take(&mut origin_path),
                origin,
                line: at,
                text: content.to_string(),
            });
        } else if let Some(name) = line.strip_prefix("filename ") {
            origin_path = name.to_string();
        } else {
            let words: Vec<&str> = line.split(' ').collect();
            if words.len() >= 3
                && words[0].len() == 40
                && words[0].chars().all(|c| c.is_ascii_hexdigit())
                && let (Ok(origin), Ok(at)) = (words[1].parse(), words[2].parse())
            {
                header = Some((words[0].to_string(), origin, at));
            }
        }
    }
    Ok(lines)
}

/// The commit the branch began from (module comment): where the oldest commit
/// of the branch's reflog meets origin/main; None for a detached HEAD or a
/// branch with no reflog.
fn began(dir: &Path, start: &Start) -> Result<Option<String>> {
    let Start::Branch(branch) = start else {
        return Ok(None);
    };
    let reflog = git(
        dir,
        &[
            "log",
            "-g",
            "--format=%H",
            &format!("refs/heads/{branch}"),
            "--",
        ],
    )?;
    reflog
        .lines()
        .last()
        .map(|oldest| merge_base(dir, oldest))
        .transpose()
}

/// The landing's commits <shas> as runs of consecutive commits, each run as
/// its first commit's parent and its last commit: land picks each named
/// commit, so a commit of the branch that the landing does not name splits
/// the runs around it.
fn runs(dir: &Path, shas: &[String]) -> Result<Vec<(String, String)>> {
    let mut runs: Vec<(String, String)> = Vec::new();
    for sha in shas {
        let parent = git(dir, &["rev-parse", &format!("{sha}^")])?
            .trim()
            .to_string();
        match runs.last_mut() {
            Some((_, last)) if *last == parent => *last = sha.clone(),
            _ => runs.push((parent, sha.clone())),
        }
    }
    Ok(runs)
}

/// The commits of origin/main that the landing of <shas>, whose branch began
/// at <began>, undoes hunks of (module comment), oldest first, whatever their
/// messages say.
fn undone(dir: &Path, began: &str, shas: &[String]) -> Result<Vec<Undone>> {
    let since: Vec<String> = git(
        dir,
        &[
            "rev-list",
            "--reverse",
            "--no-merges",
            "origin/main",
            &format!("^{began}"),
        ],
    )?
    .lines()
    .map(str::to_string)
    .collect();
    let on_main: HashSet<&str> = since.iter().map(String::as_str).collect();
    let mut found: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    for (parent, tip) in runs(dir, shas)? {
        let below = git(
            dir,
            &["rev-list", "--no-merges", &parent, &format!("^{began}")],
        )?;
        let landed: HashSet<&str> = below
            .lines()
            .filter(|commit| on_main.contains(commit))
            .collect();
        if !landed.is_empty() {
            undone_in_run(dir, began, &parent, &tip, &landed, &mut found)?;
        }
    }
    let mut undone = Vec::new();
    for commit in since {
        if let Some(files) = found.remove(&commit) {
            let subject = git(dir, &["log", "-1", "--format=%s", &commit])?
                .trim()
                .to_string();
            undone.push(Undone {
                landed: commit,
                subject,
                files,
            });
        }
    }
    Ok(undone)
}

/// Adds to <found>, for each commit of <landed> (the commits of origin/main
/// below <parent> that landed after the branch began at <began>), each file
/// where the change from <parent> to <tip> undoes its hunks, with how many.
fn undone_in_run(
    dir: &Path,
    began: &str,
    parent: &str,
    tip: &str,
    landed: &HashSet<&str>,
    found: &mut BTreeMap<String, BTreeMap<String, usize>>,
) -> Result<()> {
    for file in file_hunks(dir, "diff", &[parent, tip])? {
        let since = format!("{began}..{parent}");
        let touching = git(
            dir,
            &[
                "log",
                "--no-merges",
                "--format=%H",
                &since,
                "--",
                &file.old,
                &file.new,
            ],
        )?;
        let mut commits: BTreeSet<String> = touching
            .lines()
            .filter(|commit| landed.contains(commit))
            .map(str::to_string)
            .collect();
        if commits.is_empty() {
            continue;
        }
        // A file the run adds has no line at its parent to blame.
        let blamed = if boards::exists_in(dir, parent, &file.old)? {
            blame(dir, began, parent, &file.old)?
        } else {
            Vec::new()
        };
        commits.extend(
            blamed
                .iter()
                .filter(|line| landed.contains(line.commit.as_str()))
                .map(|line| line.commit.clone()),
        );
        let removed: HashSet<i64> = file
            .hunks
            .iter()
            .flat_map(|hunk| hunk.old.start..hunk.old.start + hunk.old.count)
            .collect();
        let added: Vec<&str> = file
            .hunks
            .iter()
            .flat_map(|hunk| hunk.added.iter().map(String::as_str))
            .filter(|line| has_word(line))
            .collect();
        for commit in commits {
            let mut paths = vec![file.old.as_str(), file.new.as_str()];
            for line in blamed.iter().filter(|line| line.commit == commit) {
                if !paths.contains(&line.path.as_str()) {
                    paths.push(&line.path);
                }
            }
            let mut args = vec!["--format=", &commit, "--"];
            args.extend(paths);
            let mut count = 0;
            for theirs in file_hunks(dir, "show", &args)? {
                for hunk in &theirs.hunks {
                    let added_by_it = hunk.new.start..hunk.new.start + hunk.new.count;
                    let still_there: Vec<i64> = blamed
                        .iter()
                        .filter(|line| {
                            line.commit == commit
                                && line.path == theirs.new
                                && added_by_it.contains(&line.origin)
                                && has_word(&line.text)
                        })
                        .map(|line| line.line)
                        .collect();
                    let removed_by_it: Vec<&str> = hunk
                        .removed
                        .iter()
                        .map(String::as_str)
                        .filter(|line| has_word(line))
                        .collect();
                    let undoes = if still_there.is_empty() {
                        !removed_by_it.is_empty()
                            && added
                                .windows(removed_by_it.len())
                                .any(|run| run == removed_by_it)
                    } else {
                        still_there.iter().all(|line| removed.contains(line))
                    };
                    if undoes {
                        count += 1;
                    }
                }
            }
            if count > 0 {
                *found
                    .entry(commit)
                    .or_default()
                    .entry(file.new.clone())
                    .or_default() += count;
            }
        }
    }
    Ok(())
}

/// Whether <message> names the landed commit <undone>: by its subject, or by
/// a word of at least 7 characters that begins its id.
fn names(message: &str, undone: &Undone) -> bool {
    (!undone.subject.is_empty() && message.contains(&undone.subject))
        || message
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word.len() >= 7 && undone.landed.starts_with(&word.to_ascii_lowercase()))
}

impl Landing<'_> {
    /// Refuses a landing that undoes work another landing put on origin/main
    /// after the branch began, unless one of its commits' messages names that
    /// work (module comment).
    pub(super) fn check_undone(&self, out: &mut Report) -> Result<()> {
        let dir = &self.workdir;
        let shas = &self.request.shas;
        let read = |out: &mut Report, error: Fail| {
            refuse(
                out,
                format!(
                    "refusing: reading whether the landing undoes landed work failed, so land fetched and pushed nothing: {}",
                    error.text()
                ),
            )
        };
        let Some(began) = began(dir, &self.start).map_err(|error| read(out, error))? else {
            out.say(format!(
                "land did not check whether the landing undoes landed work: {} has no reflog that says where it began, so land cannot tell which landings came after it",
                self.start.name()
            ));
            return Ok(());
        };
        let undone = undone(dir, &began, shas).map_err(|error| read(out, error))?;
        let mut messages = Vec::new();
        for sha in shas {
            messages.push(git(dir, &["log", "-1", "--format=%B", sha])?);
        }
        let unnamed: Vec<&Undone> = undone
            .iter()
            .filter(|undone| !messages.iter().any(|message| names(message, undone)))
            .collect();
        if unnamed.is_empty() {
            return Ok(());
        }
        let list: String = unnamed
            .iter()
            .map(|undone| {
                let files: Vec<String> = undone
                    .files
                    .iter()
                    .map(|(path, count)| format!("{count} in {path}"))
                    .collect();
                format!(
                    "\n  {} \"{}\": hunks {}",
                    &undone.landed[..12],
                    undone.subject,
                    files.join(", ")
                )
            })
            .collect();
        out.say("LANDING REFUSED, land fetched and pushed nothing:");
        Err(refuse(
            out,
            format!(
                "refusing: the landing undoes work that landed on origin/main after {} began, and no message of its commits names that work:{list}\nA rebase whose conflict took the branch's old side drops landed lines this way. Put the landed lines back on the branch, or, when the branch means to undo that work, name the landed commit by its subject or id in the message of the commit that undoes it. Then review the branch again and land.",
                self.start.name()
            ),
        ))
    }
}
