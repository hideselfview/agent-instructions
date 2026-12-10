//! What git says about a side worktree: HEAD, the commits waiting to land,
//! and its uncommitted files. Read-only, with git's optional locks off, and
//! nothing fetched. Main checkouts are the person's; nothing here asks git
//! about them, and main_checkout.rs reads their refs through `run`.

use std::collections::{BTreeSet, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

/// One commit, as the page and `health` show it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    pub full: String,
    /// Commit time, seconds since 1970.
    pub time: i64,
    /// Author time, which a cherry-pick and a rebase keep.
    pub authored: i64,
    pub subject: String,
}

/// What git said of a checkout, by the checkout's kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideGit {
    /// A side worktree's read (`read`), or what git said when it failed.
    Side(Result<SideRead, String>),
    /// A main checkout's HEAD (`read_head`), or what git said when it failed.
    Main(Result<Option<Commit>, String>),
}

/// The page reads a checkout's git as one object: the side read's fields,
/// or a main checkout's `head`, or a failed read's `error`.
impl Serialize for SideGit {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Page<'a> {
            Side(&'a SideRead),
            Main { head: &'a Option<Commit> },
            Failed { error: &'a str },
        }
        match self {
            SideGit::Side(Ok(read)) => Page::Side(read),
            SideGit::Main(Ok(head)) => Page::Main { head },
            SideGit::Side(Err(error)) | SideGit::Main(Err(error)) => Page::Failed { error },
        }
        .serialize(serializer)
    }
}

/// `SideGit` as the page reads it back: the same three shapes, told apart by
/// their fields.
impl<'de> serde::Deserialize<'de> for SideGit {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Page {
            Side(SideRead),
            Failed { error: String },
            Main(MainHead),
        }
        /// Only `head`: any other field means the object is a side read that
        /// does not fit its type.
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct MainHead {
            head: Option<Commit>,
        }
        Ok(match Page::deserialize(deserializer)? {
            Page::Side(read) => SideGit::Side(Ok(read)),
            Page::Main(MainHead { head }) => SideGit::Main(Ok(head)),
            Page::Failed { error } => SideGit::Side(Err(error)),
        })
    }
}

/// What git said of a side worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideRead {
    /// None before the worktree's first commit.
    pub head: Option<Commit>,
    /// The commits on HEAD origin/main has no copy of, newest first.
    pub ahead: Vec<Commit>,
    /// The full hash of origin/main's commit, read just before `ahead`.
    pub main: String,
    /// The count of changed and untracked files.
    pub uncommitted: usize,
    /// The newest modification time among the uncommitted files that still
    /// exist; None when none does.
    pub last_write: Option<i64>,
}

impl SideGit {
    /// What git said of a side worktree; None for a main checkout and a
    /// failed read.
    pub fn side(&self) -> Option<&SideRead> {
        match self {
            SideGit::Side(Ok(read)) => Some(read),
            SideGit::Side(Err(_)) | SideGit::Main(_) => None,
        }
    }
}

impl SideRead {
    /// The full hashes of the commits waiting to land, oldest first, as
    /// git takes a list of commits to read.
    pub fn ahead_oldest_first(&self) -> Vec<String> {
        self.ahead.iter().rev().map(|c| c.full.clone()).collect()
    }

    /// Is <full>, a full commit hash, one of this worktree's own commits:
    /// one on its HEAD that origin/main has no copy of? A commit origin/main
    /// has, such as HEAD right after a landing, belongs to every worktree
    /// based on it, so it tells no worktree apart.
    pub fn owns(&self, full: &str) -> bool {
        self.ahead.iter().any(|commit| commit.full == full)
    }

    /// The newer of HEAD's commit time and the newest uncommitted write: the
    /// worktree's last activity.
    pub fn activity(&self) -> Option<i64> {
        match (self.head.as_ref().map(|c| c.time), self.last_write) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }
}

/// What git printed in <top>, run read-only with its optional locks off, or
/// what it said when it failed.
pub fn run(top: &Path, args: &[&str]) -> Result<String, String> {
    let output = output_of(top, args)?;
    if !output.status.success() {
        return Err(failed(top, args, &output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What git printed in <top> for a question it answers no to by exiting 1,
/// as `git symbolic-ref -q` and `git merge-base --is-ancestor` do: Some for
/// yes, None for no, or what git said when it failed in any other way.
pub fn ask(top: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let output = output_of(top, args)?;
    match output.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned())),
        Some(1) => Ok(None),
        _ => Err(failed(top, args, &output)),
    }
}

/// git run in <top> read-only, with its optional locks off.
fn output_of(top: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(top)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .current_dir("/")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("running git: {error}"))
}

/// What a git that <output> says failed, run in <top> with <args>, said.
fn failed(top: &Path, args: &[&str], output: &std::process::Output) -> String {
    let shown: Vec<&str> = args.iter().take(4).copied().collect();
    format!(
        "git -C {} {} exited {}: {}",
        top.display(),
        shown.join(" "),
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

/// The commits `git log <rev>` lists in <top>, newest first.
fn commits(top: &Path, rev: &[&str]) -> Result<Vec<Commit>, String> {
    let mut args = vec!["log", "--format=%h%x00%H%x00%ct%x00%at%x00%s%x00"];
    args.extend_from_slice(rev);
    let out = run(top, &args)?;
    let fields: Vec<&str> = out.split('\0').collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i + 4 < fields.len() {
        found.push(Commit {
            sha: fields[i].trim().to_string(),
            full: fields[i + 1].to_string(),
            time: fields[i + 2]
                .parse()
                .map_err(|_| format!("git log printed a time {:?}", fields[i + 2]))?,
            authored: fields[i + 3]
                .parse()
                .map_err(|_| format!("git log printed a time {:?}", fields[i + 3]))?,
            subject: fields[i + 4].to_string(),
        });
        i += 5;
    }
    Ok(found)
}

/// The commits on origin/main by author time and subject, which a
/// cherry-pick and a rebase both keep. `waiting_to_land` uses them to find a
/// landed copy of a commit whose patch changed when it landed.
pub struct MainCopies(HashSet<(i64, String)>);

impl MainCopies {
    /// The commits on origin/main since <rev> left it: enough to judge <rev>.
    fn since(top: &Path, rev: &str) -> Result<MainCopies, String> {
        MainCopies::of(top, &format!("{rev}..origin/main"))
    }

    /// Every commit on origin/main: enough to judge any rev, so a caller
    /// that checks many revs reads origin/main once.
    pub fn all(top: &Path) -> Result<MainCopies, String> {
        MainCopies::of(top, "origin/main")
    }

    fn of(top: &Path, range: &str) -> Result<MainCopies, String> {
        Ok(MainCopies(
            commits(top, &[range])?
                .into_iter()
                .map(|c| (c.authored, c.subject))
                .collect(),
        ))
    }

    fn holds(&self, commit: &Commit) -> bool {
        self.0.contains(&(commit.authored, commit.subject.clone()))
    }
}

/// The commits on <rev> that origin/main has no copy of, newest first.
///
/// A coordinator lands a branch by cherry-picking or rebasing it, so the
/// branch's own commits stay off origin/main by hash after they land. A copy
/// is either a commit with the same patch (`git cherry` marks it "-"), or,
/// when the landing resolved a conflict or sat beside a changed neighbour
/// line so the patch differs, a commit on origin/main since the branch left
/// it with the same author time and subject, which a cherry-pick and a rebase
/// both keep.
pub fn waiting_to_land(top: &Path, rev: &str) -> Result<Vec<Commit>, String> {
    waiting_to_land_beside(top, rev, &MainCopies::since(top, rev)?)
}

/// `waiting_to_land`, judged against <copies>, which holds at least the
/// commits on origin/main since <rev> left it. `git cherry` reads the patch
/// of every commit on both sides, which takes most of the time for a branch
/// far behind origin/main, so it runs only when author time and subject
/// leave a commit unmatched.
pub fn waiting_to_land_beside(
    top: &Path,
    rev: &str,
    copies: &MainCopies,
) -> Result<Vec<Commit>, String> {
    let unmatched: Vec<Commit> = commits(top, &[&format!("origin/main..{rev}")])?
        .into_iter()
        .filter(|c| !copies.holds(c))
        .collect();
    if unmatched.is_empty() {
        return Ok(unmatched);
    }
    without_patch_copy_on(top, "origin/main", rev, unmatched)
}

/// The commits of <commits>, which are on <rev>, that <upstream> has no
/// commit with the same patch for (`git cherry <upstream> <rev>` marks them
/// "+").
fn without_patch_copy_on(
    top: &Path,
    upstream: &str,
    rev: &str,
    commits: Vec<Commit>,
) -> Result<Vec<Commit>, String> {
    let marks = run(top, &["cherry", upstream, rev])?;
    let no_copy: HashSet<&str> = marks
        .lines()
        .filter_map(|line| line.strip_prefix("+ "))
        .collect();
    Ok(commits
        .into_iter()
        .filter(|commit| no_copy.contains(commit.full.as_str()))
        .collect())
}

/// <commits>, the commits on <rev> that origin/main lacks, split into those
/// that no branch of <holders> has a copy of and the branches that hold
/// those copies, by hash or by patch id (`git cherry <holder> <rev>` lists exactly the
/// commits of <rev> that the holder has no commit with the same patch for).
/// Each held commit goes with the first holder that has it. Releasing a
/// worktree whose commits a holder has loses nothing.
pub fn split_held(
    top: &Path,
    rev: &str,
    commits: Vec<Commit>,
    holders: &[String],
) -> Result<Split, String> {
    let mut lacking = commits;
    let mut copied_on = std::collections::BTreeSet::new();
    for holder in holders {
        if lacking.is_empty() {
            break;
        }
        let previous = lacking.len();
        lacking = without_patch_copy_on(top, &format!("refs/heads/{holder}"), rev, lacking)?;
        if lacking.len() < previous {
            copied_on.insert(holder.clone());
        }
    }
    Ok(Split { lacking, copied_on })
}

/// What `split_held` found.
pub struct Split {
    /// The commits no holder has a copy of.
    pub lacking: Vec<Commit>,
    /// The branches that hold copies of the commits left out of lacking.
    pub copied_on: std::collections::BTreeSet<String>,
}

/// The count of changed and untracked files in <top>, and the newest
/// modification time among them. A directory git lists as untracked counts by
/// its own time; a deleted file has no time.
fn uncommitted(top: &Path) -> Result<(usize, Option<i64>), String> {
    let out = run(top, &["status", "--porcelain", "-z"])?;
    let entries: Vec<&str> = out.split('\0').collect();
    let mut count = 0;
    let mut newest: Option<i64> = None;
    let mut i = 0;
    while i < entries.len() {
        let entry = entries[i];
        i += 1;
        if entry.is_empty() {
            continue;
        }
        count += 1;
        if let Some(path) = entry.get(3..)
            && let Ok(meta) = std::fs::symlink_metadata(top.join(path))
        {
            newest = Some(newest.map_or(meta.mtime(), |n| n.max(meta.mtime())));
        }
        // A rename or copy names its source in the entry after it.
        let bytes = entry.as_bytes();
        if matches!(bytes.first(), Some(b'R' | b'C')) || matches!(bytes.get(1), Some(b'R' | b'C')) {
            i += 1;
        }
    }
    Ok((count, newest))
}

/// The paths `git status` calls dirty in <top>: staged, changed and
/// untracked alike. An untracked folder shows as each file in it.
pub fn uncommitted_paths(top: &Path) -> Result<BTreeSet<String>, String> {
    Ok(paths_in_status(&run(top, &UNCOMMITTED_STATUS)?))
}

/// The `git status` arguments whose output `paths_in_status` reads.
pub const UNCOMMITTED_STATUS: [&str; 5] = ["status", "--porcelain", "-z", "-uall", "--no-renames"];

/// The paths in the output of `git status` with `UNCOMMITTED_STATUS`.
pub fn paths_in_status(status: &str) -> BTreeSet<String> {
    status
        .split('\0')
        .filter(|entry| entry.len() > 3)
        .map(|entry| entry[3..].to_string())
        .collect()
}

/// Only HEAD's commit, for a main checkout: its working tree is the person's
/// and is never asked about, so no uncommitted files, writes or commits
/// waiting to land.
pub fn read_head(top: &Path) -> Result<Option<Commit>, String> {
    Ok(commits(top, &["-1", "HEAD"])?.into_iter().next())
}

/// HEAD, the commits waiting to land, the uncommitted count and their newest
/// write in the side worktree at <top>, or what git said when it failed.
pub fn read(top: &Path) -> Result<SideRead, String> {
    let (uncommitted, last_write) = uncommitted(top)?;
    read_refs(
        top,
        SideRead {
            head: None,
            ahead: Vec::new(),
            main: String::new(),
            uncommitted,
            last_write,
        },
    )
}

/// <before> with the facts that refs hold read again (HEAD, the commits
/// waiting to land and origin/main), and its uncommitted count and their
/// newest write kept: git runs no `status`. Only a change to the worktree's
/// files changes those two.
pub fn read_refs(top: &Path, before: SideRead) -> Result<SideRead, String> {
    let head = commits(top, &["-1", "HEAD"])?.into_iter().next();
    // A move of origin/main after this read moves the repo's refs, so the
    // daemon reads the worktree again.
    let main = run(top, &["rev-parse", "origin/main"])?.trim().to_string();
    Ok(SideRead {
        head,
        ahead: waiting_to_land(top, "HEAD")?,
        main,
        ..before
    })
}

/// <before>, the read of the side worktree at <top> that no ref has moved
/// since, with the uncommitted count and their newest write read again. Only
/// a change to the worktree's files changes those two.
pub fn read_files(top: &Path, before: SideRead) -> Result<SideRead, String> {
    let (uncommitted, last_write) = uncommitted(top)?;
    Ok(SideRead {
        uncommitted,
        last_write,
        ..before
    })
}

#[cfg(test)]
#[path = "side_git_tests.rs"]
mod tests;
