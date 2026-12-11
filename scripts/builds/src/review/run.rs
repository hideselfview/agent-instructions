//! One review of a diff: picks the groups, asks one reviewer per group in
//! parallel, checks each finding's quotes, and says what came back. It writes
//! nothing; `mod.rs` records the calls.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::json;

use crate::fail;
use crate::fail::{Context, Result};
use crate::lists::design_paths::{FileKind, Globs};
use crate::review::call;
use crate::review::check::reviewers_map;
use crate::review::check::{DiffFile, clause_in, code_site, names_file, only_on_comment_lines};
use crate::review::commits::{self, Unread};
use crate::review::files::{self, CommitMessages, FileDiff, FilePaths, Source};
use crate::review::groups::{Changed, Comments, Group, Groups};
use crate::review::noise::LeftOut;
use crate::review::prompt::{self, PROJECT_FACTS};
use crate::review::record::{Finding, FindingLine, NewCall, NewExchange, NewFinding, RunRow};
use crate::review::rules::{self, Rule};
use boards::git;

/// What a review reads besides the diff.
pub struct Material {
    pub groups: Groups,
    /// The rules of the project: `rules/` and its own.
    pub rules: Vec<Rule>,
    /// The project's always-loaded instructions, empty when it has none.
    pub project_text: String,
    /// Per repo, the folders the project's file says no review reads.
    pub unread_folders: BTreeMap<String, Vec<String>>,
    /// Per repo, the globs of the files of translated text the project's file
    /// names (`project_file::translation_globs`).
    pub translation_globs: BTreeMap<String, Vec<String>>,
}

impl Material {
    /// The groups and rules of the checkout at <root> for <project>, after
    /// checking that every rule of the checkout is in one group.
    pub fn load(root: &Path, project: &str) -> Result<Material> {
        let groups = Groups::load(root)?;
        let every = rules::load(root, None)?;
        crate::review::groups::require_whole(&groups, &every)?;
        let rules = rules::load(root, Some(project))?;
        let (project_file, project_text) = crate::lists::project_file::text_if_any(root, project)?;
        let unread_folders =
            crate::lists::project_file::unread_folders(&project_file, &project_text)?;
        let translation_globs =
            crate::lists::project_file::translation_globs(&project_file, &project_text)?;
        Ok(Material {
            groups,
            rules,
            project_text,
            unread_folders,
            translation_globs,
        })
    }

    /// <globs>, a repo's file globs, with the globs of <repo>'s files of
    /// translated text, so that only the rules marked `translation: true`
    /// read those files.
    pub fn with_translations(&self, repo: &str, globs: Globs) -> Globs {
        globs.with_translation_files(
            self.translation_globs
                .get(repo)
                .cloned()
                .unwrap_or_default(),
        )
    }

    /// The folders of <repo> that no review of the project reads.
    pub fn unread(&self, repo: &str) -> Unread {
        Unread::of_repo(&self.unread_folders, repo)
    }

    /// The folders of the checkout at <root> whose files `load` reads: the
    /// groups and rules of `rules/`, and the projects' files and rules of
    /// `projects/`.
    pub fn folders(root: &Path) -> [PathBuf; 2] {
        [root.join("rules"), root.join("projects")]
    }

    /// Each group that holds findings of <open>, with those findings, in
    /// <open>'s order: a later run asks each over every change since it last
    /// read the branch with them, whatever files the changes touch, so that
    /// it closes the findings they fix.
    pub fn holding_groups<'a>(
        &self,
        open: &'a [Finding],
    ) -> Result<Vec<(String, Vec<&'a Finding>)>> {
        let groups: Vec<_> = self
            .groups
            .reviewing(&self.rules)
            .filter_map(|(group, members)| {
                let held = held_by(group, &members, open);
                (!held.is_empty()).then(|| (group.name.clone(), held))
            })
            .collect();
        if let Some(unheld) = open.iter().find(|finding| {
            !groups
                .iter()
                .flat_map(|(_, findings)| findings)
                .any(|held| held.id == finding.id)
        }) {
            fail!(
                "Builds found that no review group holds open finding {}. {} raised it under {}.",
                unheld.id,
                unheld.group,
                unheld.rule
            );
        }
        Ok(groups)
    }

    /// Whether the group that holds rule <slug> judges no code comment
    /// (`Comments::Skipped`). The rule's own group answers, so a finding
    /// of the rule counts the same whichever group asked for it, as in an
    /// audit.
    pub fn skips_comments(&self, slug: &str) -> bool {
        self.groups.groups.iter().any(|group| {
            group.comments == Comments::Skipped && group.rules.iter().any(|rule| rule == slug)
        })
    }

    /// The same material with every group asked in <model>.
    pub fn with_model(mut self, model: &str) -> Material {
        for group in &mut self.groups.groups {
            group.model = super::provider::Selection::Named(model.to_string());
        }
        self
    }
}

/// What decides which rules read which files of a change in one repo: the
/// project's groups and rules, the folders of the repo that no review reads
/// (`Material::unread`), and the repo's design files (`builds lists
/// design-globs`) and capture files (its `shots-declared` folders). New
/// findings in those files require a rule that judges their kind (`Rule::judges`).
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    pub material: &'a Material,
    pub files: &'a Globs,
    pub unread: &'a Unread,
}

impl Scope<'_> {
    /// The groups a change to <changed> runs, each with its rules
    /// (`Groups::pick`).
    pub fn pick(&self, changed: &Changed) -> Vec<(&Group, Vec<&Rule>)> {
        self.material
            .groups
            .pick(&self.material.rules, changed, self.files)
    }

    /// The names of the groups whose rules cover one of <changed> that they
    /// read.
    pub fn group_names(&self, changed: &Changed) -> Vec<String> {
        self.pick(changed)
            .into_iter()
            .map(|(group, _)| group.name.clone())
            .collect()
    }

    /// The names of the groups that read the commit messages of <since>, the
    /// changes since the last review of a branch whose commits change
    /// <branch>: each group that reads commit messages and whose rules cover
    /// a path of <branch> that it reads. The list is empty when <since> holds
    /// no message.
    pub fn commit_text_groups(&self, since: &Diff, branch: &Changed) -> Vec<String> {
        if CommitMessages::from_text(&since.messages.changed).is_none() {
            return Vec::new();
        }
        self.pick(branch)
            .into_iter()
            .filter(|(group, _)| group.commit_text)
            .map(|(group, _)| group.name.clone())
            .collect()
    }
}

/// The commit messages of a change to review.
#[derive(Clone, Default)]
pub struct Messages {
    /// The text of the messages the change adds.
    pub changed: String,
    /// The text of every commit message of the branch now. A group that holds
    /// an open finding on the commit messages reads these, not only the
    /// `changed` ones, so that it sees a reworded message whole and closes
    /// its finding.
    pub current: String,
}

impl Messages {
    /// Messages all of which the change adds.
    fn all_changed(text: String) -> Self {
        Self {
            changed: text.clone(),
            current: text,
        }
    }
}

/// A change to review.
#[derive(Clone)]
pub struct Diff {
    /// The change's commit messages, empty when not known.
    pub messages: Messages,
    /// The branch's commits with the files each changes
    /// (`commits::summary`), None when the diff did not come from a branch.
    /// A reviewer that holds open
    /// findings reads it, to judge a finding about how the change divides into
    /// commits.
    pub commits: Option<String>,
    /// Where the new text of a changed file is read, when it can be.
    pub source: Option<Source>,
    pub patch: files::Patch,
    /// What builds left out of the diff it read from a repo
    /// (`commits::written`); None for a patch read as it is.
    pub left_out: Option<LeftOut>,
    /// The paths builds picks groups by: every path a commit of the change
    /// changes (`commits::paths`), or, for a diff since the net change an
    /// earlier run read (`diff_since`), every path where the two differ.
    /// Of those, the paths the diff changes only in comments
    /// (`comment_change::only_in_comments`), which builds finds for a diff it read
    /// from a repo. A diff read back from a stored message or a test case's
    /// patch changes each path in code.
    pub changed: Changed,
}

/// A diff that builds read from a repo, with the two commits of its net
/// change: the head, and the common ancestor of the head and the base. A diff
/// read back from a reviewer's stored message, or from a test case's patch,
/// has no such commits, and is a `Diff` alone.
#[derive(Clone)]
pub struct NetChange {
    pub base: String,
    pub head: String,
    pub diff: Diff,
    /// Every path the change touches, those where it only deletes lines and
    /// those of generated files and lockfiles included, which the diff leaves
    /// out: a closed finding goes back to its group when one of them changes
    /// the finding's fix again.
    pub touched: Vec<String>,
    before: BeforeDiff,
}

#[derive(Clone)]
enum BeforeDiff {
    Base,
    Merged { tree: String, at_base: Vec<String> },
}

impl NetChange {
    /// The source of removed lines for the named file.
    pub fn before(&self, path: &str) -> &str {
        match &self.before {
            BeforeDiff::Merged { tree, at_base } if !at_base.iter().any(|name| name == path) => {
                tree
            }
            _ => &self.base,
        }
    }

    /// The change with the paths it changes only in comments, each read from
    /// its text before (`before`) and at the head, in <worktree>'s repo.
    fn with_only_comments(mut self, worktree: &Path) -> Result<NetChange> {
        let mut only = Vec::new();
        for path in &self.diff.changed.paths {
            only.extend(crate::comment_change::paths_only_in_comments(
                worktree,
                self.before(path),
                &self.head,
                std::slice::from_ref(path),
            )?);
        }
        self.diff.changed.only_comments = only;
        Ok(self)
    }
}

impl Diff {
    pub fn from_patch(patch: files::Patch, messages: String, source: Option<Source>) -> Self {
        let changed = Changed::in_code(patch.paths());
        Self {
            patch,
            left_out: None,
            messages: Messages::all_changed(messages),
            commits: None,
            source,
            changed,
        }
    }

    /// Whether the diff changes no file and holds no commit message.
    pub fn is_empty(&self) -> bool {
        self.patch.text().trim().is_empty()
            && CommitMessages::from_text(&self.messages.changed).is_none()
    }

    /// The lines builds looks for a finding's quoted code in: each changed
    /// file's, and the commit messages' as one more file.
    pub fn quotes(&self) -> Vec<DiffFile> {
        let mut quotes: Vec<_> = self.patch.files().map(DiffFile::from_file).collect();
        if let Some(messages) = CommitMessages::from_text(&self.messages.changed) {
            quotes.push(DiffFile::from_file(&messages.file()));
        }
        quotes
    }

    fn commit_messages_for(&self, group: &Group) -> Option<CommitMessages<'_>> {
        if !group.commit_text {
            return None;
        }
        CommitMessages::from_text(&self.messages.changed)
    }

    /// The diff's text as <group> reads it in one call, with the commit
    /// messages as another file when the group reads them.
    pub fn text_for(&self, group: &Group) -> String {
        let mut text = self.patch.text().to_string();
        if let Some(messages) = self.commit_messages_for(group) {
            text.push_str(&messages.file().text);
        }
        text
    }

    /// The diff without the files whose paths are in <dropped>, and without
    /// the commit messages when <dropped> holds `files::COMMIT_MESSAGE`.
    pub(super) fn without(&self, dropped: &[String]) -> Self {
        if dropped.is_empty() {
            return self.clone();
        }
        let patch = self.patch.without_files(dropped);
        let kept_paths = patch.paths();
        let kept = |paths: &[String]| -> Vec<String> {
            paths
                .iter()
                .filter(|path| kept_paths.contains(path))
                .cloned()
                .collect()
        };
        Self {
            messages: if dropped.iter().any(|path| path == files::COMMIT_MESSAGE) {
                Messages::default()
            } else {
                self.messages.clone()
            },
            commits: self.commits.clone(),
            source: self.source.clone(),
            patch,
            left_out: self.left_out.clone(),
            changed: Changed {
                paths: kept(&self.changed.paths),
                only_comments: kept(&self.changed.only_comments),
            },
        }
    }
}

/// The change of the worktree's HEAD past <base> (from their common
/// ancestor).
pub fn diff_of(worktree: &Path, base: &str, unread: &Unread) -> Result<NetChange> {
    diff_between(worktree, base, "HEAD", unread)
}

/// The common ancestor of <base> and <head> in <worktree>'s repo, and git's
/// whole diff from it to <head>, without the files of the <unread> folders.
pub fn net_diff(
    worktree: &Path,
    base: &str,
    head: &str,
    unread: &Unread,
) -> Result<(String, String)> {
    let text_of = |args: &[&str]| crate::git::text(worktree, args);
    let merge_base = text_of(&["merge-base", base, head])?.trim().to_string();
    let range = format!("{merge_base}...{head}");
    let rest = unread.rest();
    let [old_prefix, new_prefix] = files::git_prefix_args();
    let mut args = vec![
        "diff",
        "--no-color",
        "--no-ext-diff",
        &old_prefix,
        &new_prefix,
        "-M",
        &range,
    ];
    args.extend(rest.iter().map(String::as_str));
    let text = text_of(&args)?;
    Ok((merge_base, text))
}

/// The change of <head> past <base> (from their common ancestor), in
/// <worktree>'s repo, as a reviewer reads it: the lines people wrote
/// (`commits::written`), without the files of the <unread> folders.
pub fn diff_between(worktree: &Path, base: &str, head: &str, unread: &Unread) -> Result<NetChange> {
    let text_of = |args: &[&str]| crate::git::text(worktree, args);
    let (merge_base, text) = net_diff(worktree, base, head, unread)?;
    let messages = text_of(&[
        "log",
        "--reverse",
        "--format=%B",
        &format!("{merge_base}..{head}"),
    ])?;
    let head = text_of(&["rev-parse", head])?.trim().to_string();
    let shas = crate::git::commits_in_range(worktree, &merge_base, &head)?;
    let changed = commits::written_paths(worktree, &shas, &head, unread)?;
    let touched = commits::paths(worktree, &shas, unread)?;
    let commit_summary = commits::summary(worktree, &merge_base, &head, unread)?;
    let (patch, left_out) = commits::written(worktree, &head, &files::Patch::parse(text)?)?;
    NetChange {
        diff: Diff {
            messages: Messages::all_changed(messages),
            commits: Some(commit_summary),
            source: Some(Source {
                repo: worktree.to_path_buf(),
                rev: head.clone(),
                in_place: true,
            }),
            patch,
            left_out: Some(left_out),
            changed: Changed::in_code(changed),
        },
        base: merge_base,
        head,
        touched,
        before: BeforeDiff::Base,
    }
    .with_only_comments(worktree)
}

/// The changes since the last review: how the net change of <head> past
/// <base> (from their common ancestor), in <worktree>'s repo, differs from
/// the net change from <read_base> to <read_head>, which the last review
/// read. They are the lines the branch now adds or removes that it did not
/// then, and the lines it no longer changes, and nothing else.
///
/// builds merges the net change the run read onto the common ancestor in a
/// tree of git's own (`git merge-tree`, which checks nothing out), taking
/// that change's lines where the ancestor changed the same lines, and diffs
/// that tree against <head>. So the commits a rebase brings in from the
/// base are no part of the result, a rebase that keeps every added and removed
/// line gives an empty diff, and a conflict's resolution shows only where it
/// differs from the lines the run read. A file the merge cannot write (one
/// side deleted it, for example) shows its whole net change, and so does every
/// file when the repo no longer has the commits the run read. The diff's
/// commit messages are those the earlier change did not hold, and the diff
/// leaves out the files of the <unread> folders.
pub fn diff_since(
    worktree: &Path,
    read_base: &str,
    read_head: &str,
    base: &str,
    head: &str,
    unread: &Unread,
) -> Result<NetChange> {
    let text_of = |args: &[&str]| crate::git::text(worktree, args);
    let merge_base = text_of(&["merge-base", base, head])?.trim().to_string();
    let head = text_of(&["rev-parse", head])?.trim().to_string();
    let read = crate::git::commit_exists(worktree, read_base)?
        && crate::git::commit_exists(worktree, read_head)?;
    let (tree, whole) = if read {
        merged(worktree, read_base, read_head, &merge_base)?
    } else {
        (merge_base.clone(), Vec::new())
    };
    let mut rest = unread.rest();
    rest.extend(whole.iter().map(|path| format!(":(exclude,literal){path}")));
    let mut only = vec!["--".to_string()];
    only.extend(unread.excludes());
    only.extend(whole.iter().map(|path| format!(":(literal){path}")));
    let [old_prefix, new_prefix] = files::git_prefix_args();
    let diff = |from: &str, options: &[&str], paths: &[String]| -> Result<String> {
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            &old_prefix,
            &new_prefix,
        ];
        args.extend(options);
        args.extend([from, head.as_str()]);
        args.extend(paths.iter().map(String::as_str));
        text_of(&args)
    };
    let names = ["--name-only", "--no-renames"];
    let mut text = diff(&tree, &[], &rest)?;
    let mut touched: Vec<String> = diff(&tree, &names, &rest)?
        .lines()
        .map(str::to_string)
        .collect();
    if !whole.is_empty() {
        text.push_str(&diff(&merge_base, &[], &only)?);
        touched.extend(
            diff(&merge_base, &names, &only)?
                .lines()
                .map(str::to_string),
        );
    }
    let messages_of = |range: &str| -> Result<Vec<String>> {
        Ok(text_of(&["log", "--reverse", "--format=%B%x00", range])?
            .split('\0')
            .map(|message| message.trim_start_matches('\n').to_string())
            .filter(|message| !message.trim().is_empty())
            .collect())
    };
    let earlier = if read {
        messages_of(&format!("{read_base}..{read_head}"))?
    } else {
        Vec::new()
    };
    let current = messages_of(&format!("{merge_base}..{head}"))?;
    let messages: Vec<String> = current
        .iter()
        .filter(|message| !earlier.contains(message))
        .cloned()
        .collect();
    let commit_summary = commits::summary(worktree, &merge_base, &head, unread)?;
    let (patch, left_out) = commits::written(worktree, &head, &files::Patch::parse(text)?)?;
    let changed = patch.paths();
    NetChange {
        diff: Diff {
            messages: Messages {
                changed: messages.join("\n"),
                current: current.join("\n"),
            },
            commits: Some(commit_summary),
            source: Some(Source {
                repo: worktree.to_path_buf(),
                rev: head.clone(),
                in_place: true,
            }),
            patch,
            left_out: Some(left_out),
            changed: Changed::in_code(changed),
        },
        base: merge_base,
        head,
        touched,
        before: BeforeDiff::Merged {
            tree,
            at_base: whole,
        },
    }
    .with_only_comments(worktree)
}

/// The diff <run> read, in <worktree>'s repo, from a copy of its head's
/// files: its whole net change, or the changes since the last review it
/// names, one of <runs>. <net_change> gives the
/// base and head of a run's net change in that repo.
pub fn diff_of_run(
    worktree: &Path,
    runs: &[&RunRow],
    run: &RunRow,
    unread: &Unread,
    net_change: impl Fn(&RunRow) -> Result<(String, String)>,
) -> Result<NetChange> {
    let (base, head) = net_change(run)?;
    let mut change = match run.since {
        None => diff_between(worktree, &base, &head, unread)?,
        Some(since) => {
            let Some(earlier) = runs.iter().find(|r| r.id == since) else {
                fail!(
                    "run {} read the difference from run {since}, which is not a run of its landing",
                    run.id
                );
            };
            let (read_base, read_head) = net_change(earlier)?;
            diff_since(worktree, &read_base, &read_head, &base, &head, unread)?
        }
    };
    if let Some(source) = &mut change.diff.source {
        source.in_place = false;
    }
    Ok(change)
}

/// The tree of <read_base>..<read_head>'s change merged onto <base>, taking
/// that change's lines where both changed the same lines, and the paths the
/// merge could not write.
fn merged(
    worktree: &Path,
    read_base: &str,
    read_head: &str,
    base: &str,
) -> Result<(String, Vec<String>)> {
    let merge_base = format!("--merge-base={read_base}");
    let args = [
        "merge-tree",
        "--write-tree",
        "-z",
        "--name-only",
        "--no-messages",
        "-Xtheirs",
        &merge_base,
        base,
        read_head,
    ];
    let output = git(worktree)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context(|| format!("running git {}", args.join(" ")))?;
    // git merge-tree exits 1 when it wrote the tree with paths it could not
    // merge, and with another status when it wrote no tree.
    if !matches!(output.status.code(), Some(0 | 1)) {
        fail!(
            "git {} failed in {}: {}",
            args.join(" "),
            worktree.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let Some(tree) = fields.next() else {
        fail!("git {} printed no tree", args.join(" "));
    };
    let mut failed: Vec<String> = Vec::new();
    for path in fields {
        if !failed.iter().any(|p| p == path) {
            failed.push(path.to_string());
        }
    }
    Ok((tree.to_string(), failed))
}

/// One reviewer's work: a group, the group's diff (its index in the diffs of
/// `ask_groups`), and for a group that lists sites the one file it reads.
struct Unit<'a> {
    group: &'a Group,
    members: &'a [&'a Rule],
    diff: usize,
    reads: Reads,
}

/// What a unit reads of its group's diff.
enum Reads {
    /// The whole diff, with the commit messages when its group reads them.
    Whole,
    /// One file, with its new text around the hunks.
    File(FileDiff),
}

impl Reads {
    fn file(&self) -> Option<&FileDiff> {
        match self {
            Reads::File(file) => Some(file),
            Reads::Whole => None,
        }
    }
}

/// The findings of <open> that <group>, with <members>, holds: those of its
/// rules, or project-facts findings that this group raised.
fn held_by<'a>(group: &Group, members: &[&Rule], open: &'a [Finding]) -> Vec<&'a Finding> {
    open.iter()
        .filter(|finding| {
            if finding.rule == PROJECT_FACTS {
                group.project_facts && finding.group == group.name
            } else {
                members.iter().any(|rule| rule.slug == finding.rule)
            }
        })
        .collect()
}

fn group_covers(members: &[&Rule], paths: &[String], files: &Globs) -> bool {
    members.iter().any(|rule| rule.matches(paths, files))
}

/// The units of group <at>, <group> with <members>, over its view of the
/// change: a group that lists sites gets one per changed
/// file its rules cover, by either path of a rename, or one per changed file
/// in the review diff when it holds an open finding, and one for the commit messages when it
/// reads them; any other group gets one for the whole diff, with the commit
/// messages when it reads them (`Diff::text_for`).
fn units_of<'a>(
    group: &'a Group,
    members: &'a [&'a Rule],
    at: usize,
    view: &GroupView<'_>,
    files: &Globs,
) -> Vec<Unit<'a>> {
    let unit = |file: Option<FileDiff>| Unit {
        group,
        members,
        diff: at,
        reads: file.map_or(Reads::Whole, Reads::File),
    };
    if !group.enumerate {
        return vec![unit(None)];
    }
    let mut units: Vec<Unit> = view
        .diff
        .patch
        .files()
        .filter(|file| !view.held.is_empty() || group_covers(members, &file.paths(), files))
        .cloned()
        .map(|file| unit(Some(file)))
        .collect();
    if let Some(messages) = view.diff.commit_messages_for(group) {
        units.push(unit(Some(messages.file())));
    }
    // A group judges its findings even when the change leaves it no file to
    // read, as a fix that only deletes lines does.
    if units.is_empty() && (!view.capture_evidence.is_empty() || !view.held.is_empty()) {
        units.push(unit(None));
    }
    units
}

/// What the reviewer of <unit> is told, given the <text> of the diff and the
/// <context> of its file.
fn prompt_for(
    unit: &Unit,
    view: &GroupView<'_>,
    held: &[&Finding],
    project_text: &str,
    brief: Option<&crate::lists::spec_check::Brief>,
    text: &str,
    context: &str,
) -> prompt::Parts {
    prompt::build(&prompt::Input {
        group: unit.group,
        rules: unit.members,
        project_text,
        brief,
        diff: text,
        context,
        open: held,
        commits: view.diff.commits.as_deref(),
        denoised: view.diff.left_out.is_some(),
        capture_evidence: &view.capture_evidence,
    })
}

/// <diff> with all the branch's current commit messages, when <group> reads
/// commit messages and holds an open finding on them: the reviewer then
/// judges the finding against the messages as they are now, whichever of
/// them changed since the last review.
fn with_current_messages(group: &Group, diff: &Diff, held: &[&Finding]) -> Diff {
    if group.commit_text && held.iter().any(|f| f.file == files::COMMIT_MESSAGE) {
        Diff {
            messages: Messages::all_changed(diff.messages.current.clone()),
            ..diff.clone()
        }
    } else {
        diff.clone()
    }
}

struct GroupView<'a> {
    diff: Diff,
    held: Vec<&'a Finding>,
    capture_evidence: String,
    /// The path and size of each file in `capture_evidence`.
    capture_files: Vec<(String, usize)>,
}

/// Leave uncovered design and capture files out of the diff for new findings.
/// When the group holds open findings, show uncovered capture changes as
/// evidence for closing them. Every unit of the group gets that evidence.
/// Leave out the files the diff changes only in comments too, unless the
/// group's rules judge what a comment says or the group holds open findings,
/// whose fix may be in any file.
fn view_of<'a>(
    group: &Group,
    members: &[&Rule],
    diff: &Diff,
    files: &Globs,
    open: &'a [Finding],
) -> GroupView<'a> {
    let held = held_by(group, members, open);
    let diff = &with_current_messages(group, diff, &held);
    let mut excluded = Vec::new();
    let mut capture_evidence = String::new();
    let mut capture_files = Vec::new();
    let only_comments = &diff.changed.only_comments;
    for file in diff.patch.files() {
        let paths = file.paths();
        if group.comments != Comments::Judged
            && held.is_empty()
            && paths.iter().all(|path| only_comments.contains(path))
        {
            excluded.push(file.path.clone());
            continue;
        }
        let kinds: Vec<_> = paths
            .iter()
            .filter_map(|path| files.kind_of(path))
            .collect();
        if kinds.is_empty() || group_covers(members, &paths, files) {
            continue;
        }
        excluded.push(file.path.clone());
        if !held.is_empty() && kinds.iter().all(|kind| *kind == FileKind::Capture) {
            capture_evidence.push_str(&file.text);
            capture_files.push((file.path.clone(), file.text.len()));
        }
    }
    GroupView {
        diff: diff.without(&excluded),
        held,
        capture_evidence,
        capture_files,
    }
}

/// The files of its units, <paths>, that group <at> of <picked> does not
/// read: none when it holds a finding of <open>, and otherwise each file
/// where other groups of <picked> hold open findings of <open>. A closed
/// finding of <open>, which its group checks against the head, keeps no other
/// group from its file: it is not open until its group says so.
fn not_read<'a>(
    picked: &[(&Group, Vec<&Rule>)],
    at: usize,
    paths: impl Iterator<Item = FilePaths<'a>>,
    open: &[Finding],
) -> Vec<String> {
    let (group, members) = &picked[at];
    if !held_by(group, members, open).is_empty() {
        return Vec::new();
    }
    let held: Vec<_> = picked
        .iter()
        .flat_map(|(group, members)| held_by(group, members, open))
        .filter(|finding| finding.is_open())
        .collect();
    paths
        .filter(|file| {
            file.iter()
                .any(|path| held.iter().any(|finding| names_file(path, &finding.file)))
        })
        .map(|file| file.path.to_string())
        .collect()
}

#[derive(PartialEq, Eq)]
pub enum ReviewKind {
    Branch,
    Check,
}

fn judges_code(
    group: &Group,
    members: &[&Rule],
    units: &[Unit],
    diff: &Diff,
    files: &Globs,
    held: &[&Finding],
) -> bool {
    if held.iter().any(|finding| {
        finding.file != files::COMMIT_MESSAGE
            && files.includes_code(std::slice::from_ref(&finding.file))
    }) {
        return true;
    }
    if group.enumerate {
        return units
            .iter()
            .filter_map(|unit| unit.reads.file())
            .any(|file| {
                file.path != files::COMMIT_MESSAGE && {
                    let paths = file.paths();
                    // With no open findings, units_of already checked coverage.
                    (held.is_empty() || group_covers(members, &paths, files))
                        && files.includes_code(&paths)
                }
            });
    }
    diff.patch.files().any(|file| {
        let paths = file.paths();
        group_covers(members, &paths, files) && files.includes_code(&paths)
    })
}

/// What a review of <picked> over <diff> asks before any reviewer starts:
/// each group's view of the diff, the files of each group's units that it
/// does not read, each group's diff without them, and the units that read
/// something. `plan_within_limit` makes one that keeps to `MAX_READ_BYTES`,
/// and `plan_past_limit` one the person approved; `ask_groups` asks it.
pub struct Plan<'p, 'o> {
    picked: &'p [(&'p Group, Vec<&'p Rule>)],
    diff: &'p Diff,
    views: Vec<GroupView<'o>>,
    not_read: Vec<Vec<String>>,
    diffs: Vec<Diff>,
    units: Vec<Vec<Unit<'p>>>,
}

/// The plan of `ask_groups` for <picked> over <diff>, with the design and
/// capture files <files> and the open findings <open>.
fn plan<'p, 'o>(
    picked: &'p [(&'p Group, Vec<&'p Rule>)],
    diff: &'p Diff,
    files: &Globs,
    open: &'o [Finding],
) -> Plan<'p, 'o> {
    let views: Vec<_> = picked
        .iter()
        .map(|(group, members)| view_of(group, members, diff, files, open))
        .collect();
    // The units a first review asks, and the files of each group's units that
    // it does not read now. A unit of the whole view reads every file of it,
    // and the commit messages when its group reads them.
    let first: Vec<Vec<Unit>> = picked
        .iter()
        .enumerate()
        .map(|(at, (group, members))| units_of(group, members, at, &views[at], files))
        .collect();
    let not_read: Vec<Vec<String>> = first
        .iter()
        .enumerate()
        .map(|(at, units)| {
            if open.is_empty() {
                return Vec::new();
            }
            let mut read = Vec::new();
            let mut reads_commit_messages = false;
            for unit in units {
                match unit.reads.file() {
                    Some(file) => read.push(file),
                    None => {
                        read.extend(views[at].diff.patch.files());
                        reads_commit_messages =
                            views[at].diff.commit_messages_for(unit.group).is_some();
                    }
                }
            }
            let paths = read.into_iter().map(FileDiff::path_names);
            let commit_path = reads_commit_messages.then_some(FilePaths {
                path: files::COMMIT_MESSAGE,
                renamed_from: None,
            });
            not_read(picked, at, paths.chain(commit_path), open)
        })
        .collect();
    // Each group's diff: its view without the files the group does not read.
    let diffs: Vec<Diff> = not_read
        .iter()
        .zip(&views)
        .map(|(paths, view)| view.diff.without(paths))
        .collect();
    // Builds asks only the units that can read their files.
    let units: Vec<Vec<Unit>> = first
        .into_iter()
        .map(|units| {
            units
                .into_iter()
                .filter(|unit| match unit.reads.file() {
                    Some(file) => !not_read[unit.diff].contains(&file.path),
                    None => {
                        let view = &views[unit.diff];
                        !diffs[unit.diff].text_for(unit.group).trim().is_empty()
                            || !view.capture_evidence.is_empty()
                            || !view.held.is_empty()
                    }
                })
                .collect()
        })
        .collect();
    Plan {
        picked,
        diff,
        views,
        not_read,
        diffs,
        units,
    }
}

impl Plan<'_, '_> {
    /// Each unit that would read more than `MAX_READ_BYTES` of diff, with
    /// the files that make it too large; None when every unit fits.
    fn too_large(&self) -> Option<TooLarge> {
        let over: Vec<Oversized> = self
            .units
            .iter()
            .flatten()
            .filter_map(|unit| {
                let read = self.reads(unit);
                let bytes: usize = read.iter().map(|(_, size)| size).sum();
                (bytes > MAX_READ_BYTES).then(|| Oversized {
                    group: unit.group.name.clone(),
                    file: unit.reads.file().map(|file| file.path.clone()),
                    bytes,
                    files: largest_until_fit(read, bytes),
                })
            })
            .collect();
        (!over.is_empty()).then_some(TooLarge(over))
    }

    /// The path and size of each piece of diff that <unit> reads: its one
    /// file, or each file of its group's diff, the commit messages when the
    /// group reads them, and each capture file its group gets as evidence.
    fn reads(&self, unit: &Unit) -> Vec<(String, usize)> {
        match &unit.reads {
            Reads::File(file) => vec![(file.path.clone(), file.text.len())],
            Reads::Whole => {
                let diff = &self.diffs[unit.diff];
                let mut read: Vec<(String, usize)> = diff
                    .patch
                    .files()
                    .map(|file| (file.path.clone(), file.text.len()))
                    .collect();
                if let Some(messages) = diff.commit_messages_for(unit.group) {
                    let file = messages.file();
                    read.push((file.path.clone(), file.text.len()));
                }
                read.extend(self.views[unit.diff].capture_files.iter().cloned());
                read
            }
        }
    }
}

/// The most bytes of diff one reviewer call reads. The limit is a safeguard,
/// in the person's words: "a diff too large for one reviewer's prompt holds
/// what no code review should read, so the review fails, builds puts the
/// review on the person's decision stack with the files that made it too
/// large, and the person decides; no agent raises the limit, splits the diff
/// or works around it." It sits above 99% of the prompts reviewers were
/// given in bae and builds (bae's 99th percentile was 820,829 bytes), and
/// below what the smallest reviewer's context holds (Codex's 475,000 tokens,
/// about 1.3 MB of diff at the 2.78 bytes a token measured on bae's diffs).
pub const MAX_READ_BYTES: usize = 1_000_000;

/// A reviewer call that would read more than `MAX_READ_BYTES` of diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oversized {
    pub group: String,
    /// The one file the call reads, for a group that lists sites.
    pub file: Option<String>,
    pub bytes: usize,
    /// The largest files the call reads, with their sizes, largest first,
    /// down to the one whose removal brings the rest within the limit.
    pub files: Vec<(String, usize)>,
}

/// The reviewer calls of a review that would read more than
/// `MAX_READ_BYTES` of diff, so no reviewer started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TooLarge(pub Vec<Oversized>);

impl TooLarge {
    /// The files that make the calls too large, each once, largest first.
    pub fn files(&self) -> Vec<(String, usize)> {
        let mut files: Vec<(String, usize)> = Vec::new();
        for (path, size) in self.0.iter().flat_map(|over| &over.files) {
            if !files.iter().any(|(known, _)| known == path) {
                files.push((path.clone(), *size));
            }
        }
        files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        files
    }

    /// What went over the limit, one line for each call.
    pub fn text(&self) -> String {
        self.0
            .iter()
            .map(|over| {
                let what = match &over.file {
                    Some(file) => format!("{}, reading {file},", over.group),
                    None => over.group.clone(),
                };
                let files: Vec<String> = over
                    .files
                    .iter()
                    .map(|(path, size)| format!("{path} ({size} bytes)"))
                    .collect();
                format!(
                    "{what} would read {} bytes of diff, over the limit of {MAX_READ_BYTES} bytes a reviewer reads; the files that make it too large: {}\n",
                    over.bytes,
                    files.join(", ")
                )
            })
            .collect()
    }
}

/// A copy review or a test case's replay that would give a reviewer more
/// than the limit fails, naming the files.
impl From<TooLarge> for crate::fail::Fail {
    fn from(too_large: TooLarge) -> Self {
        crate::fail::Fail::Message(format!(
            "{}no reviewer started: no agent raises the limit, splits the diff or works around it",
            too_large.text()
        ))
    }
}

/// The largest of <read>, which comes to <bytes> in all, largest first, until
/// the rest is within `MAX_READ_BYTES`.
fn largest_until_fit(mut read: Vec<(String, usize)>, bytes: usize) -> Vec<(String, usize)> {
    read.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut rest = bytes;
    read.into_iter()
        .take_while(|(_, size)| {
            let over = rest > MAX_READ_BYTES;
            rest -= size;
            over
        })
        .collect()
}

/// The plan of a review of <picked> over <diff>, with the open findings
/// <open>, when every reviewer call keeps to `MAX_READ_BYTES`; otherwise the
/// calls that would read more, with the files that make them too large.
pub fn plan_within_limit<'p, 'o>(
    scope: Scope,
    picked: &'p [(&'p Group, Vec<&'p Rule>)],
    diff: &'p Diff,
    open: &'o [Finding],
) -> std::result::Result<Plan<'p, 'o>, TooLarge> {
    let plan = plan(picked, diff, scope.files, open);
    match plan.too_large() {
        Some(too_large) => Err(too_large),
        None => Ok(plan),
    }
}

/// The plan of a review of <picked> over <diff>, with the open findings
/// <open>, whatever its reviewers read: only for a branch whose question
/// over the limit the person answered (`over_cap.rs`).
pub fn plan_past_limit<'p, 'o>(
    scope: Scope,
    picked: &'p [(&'p Group, Vec<&'p Rule>)],
    diff: &'p Diff,
    open: &'o [Finding],
) -> Plan<'p, 'o> {
    plan(picked, diff, scope.files, open)
}

/// Asks the reviewers of <picked> and checks what comes back: one per group,
/// except that a group that lists sites gets one per changed file its rule
/// covers by either path of a rename, each given that file's diff and its new
/// text around the hunks. A group's diff includes a design or capture file
/// only when a rule of the group covers it (`view_of`).
/// Each call also gets the findings of <open> in its group's rules, and
/// closes each one whose problem the code no longer has. A group that holds
/// findings of <open> also reads uncovered code in the diff and receives
/// uncovered capture changes as evidence for its open findings. Of the other groups, none reads a file where a
/// group of <picked> holds findings of <open>, and each reads every other
/// file it reads on a first review. The calls of a group come back as one
/// call with the findings of all.
/// The groups and the diff are <plan>'s (`plan_within_limit`,
/// `plan_past_limit`).
pub fn ask_groups(
    scope: Scope,
    reviewer: &crate::review::Program,
    kind: ReviewKind,
    plan: Plan,
    brief: Option<&crate::lists::spec_check::Brief>,
) -> Asked {
    let (material, files) = (scope.material, scope.files);
    let Plan {
        picked,
        diff,
        views,
        not_read,
        diffs,
        units,
    } = plan;
    let reviewers: Vec<_> = picked
        .iter()
        .enumerate()
        .map(|(at, (group, members))| {
            if kind == ReviewKind::Branch {
                reviewer.for_branch_review(|| {
                    judges_code(
                        group,
                        members,
                        &units[at],
                        &diffs[at],
                        files,
                        &views[at].held,
                    )
                })
            } else {
                reviewer.clone()
            }
        })
        .collect();
    let quotes: Vec<Vec<DiffFile>> = diffs.iter().map(Diff::quotes).collect();
    // The reviewers read the repository at the commit under review.
    let checkout = match diff.source.as_ref().map(files::Source::checkout) {
        Some(Ok(checkout)) => Some(checkout),
        Some(Err(why)) => {
            let why = why.text();
            return Asked {
                calls: picked
                    .iter()
                    .enumerate()
                    .map(|(at, (group, members))| {
                        bare_call(&reviewers[at], group, members, Some(why.clone()))
                    })
                    .collect(),
                repeat: Ok(call::Tokens::ZERO),
                nothing_to_read: Vec::new(),
                not_read: Vec::new(),
            };
        }
        None => None,
    };
    let units: Vec<Unit> = units.into_iter().flatten().collect();
    // Each open finding of a group is listed in one of its units: the one on
    // the finding's own file, else the group's first. A unit that reads one
    // file asks only its own findings, and the reviewer opens any other file a
    // fix changed.
    let mut owned: Vec<Vec<&Finding>> = vec![Vec::new(); units.len()];
    for (at, view) in views.iter().enumerate() {
        let mine = || (0..units.len()).filter(|&i| units[i].diff == at);
        for &finding in &view.held {
            let on_file = mine().find(|&i| {
                let file = units[i].reads.file();
                file.is_some_and(|file| {
                    file.paths()
                        .iter()
                        .any(|path| names_file(path, &finding.file))
                })
            });
            if let Some(i) = on_file.or(mine().next()) {
                owned[i].push(finding);
            }
        }
    }
    let one = |at: usize, pass: usize| {
        let unit = &units[at];
        let reviewer = &reviewers[unit.diff];
        let group = unit.group;
        let read = &diffs[unit.diff];
        let (text_diff, context) = match &unit.reads {
            Reads::File(file) => {
                match files::context(read.source.as_ref(), &file.path, &file.text) {
                    Ok(context) => (file.text.clone(), context),
                    Err(why) => {
                        return bare_call(reviewer, group, unit.members, Some(why.text()));
                    }
                }
            }
            Reads::Whole => (read.text_for(group), String::new()),
        };
        let names = prompt::answer_names(group, unit.members);
        let view = &views[unit.diff];
        let parts = prompt_for(
            unit,
            view,
            &owned[at],
            &material.project_text,
            brief,
            &text_diff,
            &context,
        );
        let selected = reviewer.select(&group.model);
        let setup = prompt::setup(group, unit.members, &selected);
        let given_ids: Vec<i64> = owned[at].iter().map(|f| f.id).collect();
        let exchange_of = |parts: &prompt::Parts,
                           (model, output, tokens): (&str, &str, call::Tokens),
                           started_at,
                           began: crate::clock::Moment| NewExchange {
            model: model.to_string(),
            unit: unit
                .reads
                .file()
                .map(|f| f.path.clone())
                .unwrap_or_default(),
            pass: pass as i64,
            system: reviewer.instructions(&parts.system).into_owned(),
            message: parts.message.clone(),
            output: output.to_string(),
            tokens,
            started_at,
            ms: began.elapsed().as_millis() as i64,
        };
        let checkout = checkout.as_ref().map(|c| c.path.as_path());
        let started_at = crate::clock::now();
        let began = crate::clock::Moment::now();
        let mut output = call::run(
            &selected,
            &names,
            &given_ids,
            group.enumerate,
            &parts,
            checkout,
        );
        let mut exchanges = vec![exchange_of(
            &parts,
            (&output.model, &output.output, output.usage.tokens),
            started_at,
            began,
        )];
        // The reviewer may give a finding no verdict or two: ask again about
        // only those findings, and keep the verdicts it gave right.
        let unanswered = match &output.answer {
            Ok(answer) => answer.follow_up.unanswered.clone(),
            Err(_) => Vec::new(),
        };
        if !unanswered.is_empty() {
            let held: Vec<&Finding> = owned[at]
                .iter()
                .filter(|finding| unanswered.contains(&finding.id))
                .copied()
                .collect();
            let again_parts = prompt_for(
                unit,
                view,
                &held,
                &material.project_text,
                brief,
                &text_diff,
                &context,
            );
            let started_at = crate::clock::now();
            let began = crate::clock::Moment::now();
            let again = call::run_again(&selected, &unanswered, &again_parts, checkout);
            exchanges.push(exchange_of(
                &again_parts,
                (&again.model, &again.output, again.usage.tokens),
                started_at,
                began,
            ));
            output = call::with_again(output, again);
        }
        if !output.diagnostics.is_empty() {
            let label = match unit.reads.file() {
                Some(file) => format!("{} reviewing {}", group.name, file.path),
                None => group.name.clone(),
            };
            call::note_diagnostics(label, &output.diagnostics);
        }
        let mut call = checked(
            scope,
            group,
            unit.members,
            &quotes[unit.diff],
            setup,
            output,
        );
        call.exchanges.extend(exchanges);
        call
    };
    // The first call of each group runs alone with the others of its group
    // held back: it writes the group's system prompt to the cache, and the
    // rest read it from there. A group's later passes repeat the same
    // prompts after that, so they read the cache too.
    let mut first: Vec<usize> = Vec::new();
    for (i, unit) in units.iter().enumerate() {
        if !first
            .iter()
            .any(|&j| units[j].group.name == unit.group.name)
        {
            first.push(i);
        }
    }
    let rest: Vec<usize> = (0..units.len()).filter(|i| !first.contains(i)).collect();
    let mut done: Vec<Vec<NewCall>> = units.iter().map(|_| Vec::new()).collect();
    for (i, call) in first.iter().zip(reviewers_map(&first, |&i| one(i, 0))) {
        done[*i].push(call);
    }
    for (i, call) in rest.iter().zip(reviewers_map(&rest, |&i| one(i, 0))) {
        done[*i].push(call);
    }
    let most = units.iter().map(|u| u.group.passes).max().unwrap_or(1);
    let mut repeat = Ok(call::Tokens::ZERO);
    for pass in 1..most {
        let again: Vec<usize> = (0..units.len())
            .filter(|&i| units[i].group.passes > pass)
            .collect();
        for (i, call) in again.iter().zip(reviewers_map(&again, |&i| one(i, pass))) {
            repeat = repeat.and_then(|total| call::sum_tokens([total, call.usage.tokens]));
            done[*i].push(call);
        }
    }
    let mut calls: Vec<NewCall> = Vec::new();
    for (unit, made) in units.iter().zip(done) {
        for call in made {
            match calls.iter_mut().find(|c| c.group == unit.group.name) {
                Some(held) => merge(held, call),
                None => calls.push(call),
            }
        }
    }
    for call in &mut calls {
        if call.failure.is_some() {
            call.follow_up.clear();
        }
    }
    // A group that covers a path some commit changed has nothing to read when
    // a later commit changed that path back or deleted it: the range diff
    // holds none of its files. Nor has a group whose view of a
    // diff of design files alone is empty, since it judges none of them. Such
    // a group has nothing to find, so its answer is no findings. When other
    // groups hold the open findings in every file a group would read, builds
    // does not ask that group.
    let mut nothing_to_read = Vec::new();
    for (at, (group, members)) in picked.iter().enumerate() {
        if not_read[at].is_empty() && !units.iter().any(|unit| unit.group.name == group.name) {
            calls.push(bare_call(&reviewers[at], group, members, None));
            nothing_to_read.push(group.name.clone());
        }
    }
    Asked {
        calls,
        repeat,
        nothing_to_read,
        not_read: picked
            .iter()
            .zip(not_read)
            .filter(|(_, paths)| !paths.is_empty())
            .map(|((group, _), paths)| (group.name.clone(), paths))
            .collect(),
    }
}

/// What a review asked: one call per group, the tokens of the passes after
/// each group's first, the groups that had no file to read in the diff, and
/// the files each group did not read because other groups hold the open
/// findings in them.
pub struct Asked {
    pub calls: Vec<NewCall>,
    pub repeat: call::TokenTotal,
    /// Groups that found no file of theirs in the diff: each has a call with
    /// no findings that ran no reviewer.
    pub nothing_to_read: Vec<String>,
    /// Each group with the files of the diff it did not read, because other
    /// groups hold the open findings in them. A group that read none of the
    /// diff's files has no call.
    pub not_read: Vec<(String, Vec<String>)>,
}

/// The open findings a reviewer can judge and those a deleted file resolves.
/// The commit messages are not files in the tree, so the reviewer judges
/// their findings.
pub fn split_deleted_findings(
    worktree: &Path,
    head: &str,
    open: Vec<Finding>,
) -> Result<(Vec<Finding>, Vec<i64>)> {
    if open.is_empty() {
        return Ok((open, Vec::new()));
    }
    let tree = crate::git::text(worktree, &["ls-tree", "-r", "--name-only", head])?;
    let (present, deleted): (Vec<_>, Vec<_>) = open.into_iter().partition(|finding| {
        finding.file == files::COMMIT_MESSAGE
            || tree.lines().any(|path| names_file(path, &finding.file))
    });
    Ok((
        present,
        deleted.into_iter().map(|finding| finding.id).collect(),
    ))
}

/// A call of <group> that ran no reviewer: failed with <failure>, or, with
/// none, an answer of no findings.
fn bare_call(
    reviewer: &crate::review::Program,
    group: &Group,
    members: &[&Rule],
    failure: Option<String>,
) -> NewCall {
    let selected = reviewer.select(&group.model);
    NewCall {
        group: group.name.clone(),
        model: selected.model_name(),
        prompt: prompt::setup(group, members, &selected),
        rules: prompt::answer_names(group, members),
        usage: call::Usage::ZERO,
        sites: None,
        failure,
        verdicts: Vec::new(),
        findings: Vec::new(),
        follow_up: Default::default(),
        exchanges: Vec::new(),
    }
}

/// <held> with <more>: merge adds the tokens, joins the verdicts (`finding`
/// when either is), collects the findings, follow-up verdicts and sites, and
/// keeps the failures.
fn merge(held: &mut NewCall, more: NewCall) {
    held.exchanges.extend(more.exchanges);
    let usage_error = held.usage.merge(more.usage).err();
    let mut failures: Vec<_> = [held.failure.take(), more.failure, usage_error]
        .into_iter()
        .flatten()
        .collect();
    for (rule, verdict) in more.verdicts {
        match held.verdicts.iter_mut().find(|(r, _)| *r == rule) {
            Some((_, held_verdict)) => {
                if verdict == "finding" {
                    *held_verdict = verdict;
                }
            }
            None => held.verdicts.push((rule, verdict)),
        }
    }
    for (id, verdict) in more.follow_up {
        match held.follow_up.entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(verdict);
            }
            Entry::Occupied(entry) => match (entry.get(), &verdict) {
                (call::FollowUp::Fixed, call::FollowUp::StillOpen(reason))
                | (call::FollowUp::StillOpen(reason), call::FollowUp::Fixed) => {
                    failures.push(call::disagreement(id, reason));
                }
                _ => {}
            },
        }
    }
    if !failures.is_empty() {
        held.failure = Some(failures.join(". "));
    }
    for finding in more.findings {
        let same = held.findings.iter().any(|f| {
            f.rule == finding.rule
                && f.file == finding.file
                && crate::review::check::squash(&f.code)
                    == crate::review::check::squash(&finding.code)
        });
        if !same {
            held.findings.push(finding);
        }
    }
    held.sites = match (held.sites.take(), more.sites) {
        (Some(a), Some(b)) => Some(
            json!([
                serde_json::from_str::<serde_json::Value>(&a).unwrap_or_default(),
                serde_json::from_str::<serde_json::Value>(&b).unwrap_or_default()
            ])
            .to_string(),
        ),
        (a, b) => a.or(b),
    };
}

/// The call as the store holds it: builds keeps with the reason it dropped
/// it each finding whose clause is not in its rule, that is on the commit
/// messages when <group> does not read them, that is on a design or capture file of
/// <scope>'s repo when its rule judges none of its kind, whose code is not in
/// <quotes>, or whose code sits only on comment lines when its rule's group
/// judges no code comment.
fn checked(
    scope: Scope,
    group: &Group,
    members: &[&Rule],
    quotes: &[DiffFile],
    setup: String,
    output: call::Output,
) -> NewCall {
    let (material, files) = (scope.material, scope.files);
    let mut call = NewCall {
        group: group.name.clone(),
        model: output.model,
        prompt: setup,
        rules: prompt::answer_names(group, members),
        usage: output.usage,
        sites: None,
        failure: None,
        verdicts: Vec::new(),
        findings: Vec::new(),
        follow_up: Default::default(),
        exchanges: Vec::new(),
    };
    let answer = match output.answer {
        Ok(answer) => answer,
        Err(why) => {
            call.failure = Some(why);
            return call;
        }
    };
    call.follow_up = answer.follow_up.verdicts;
    call.verdicts = answer.verdicts;
    call.sites = answer.sites;
    for raw in answer.findings {
        // The project facts judge no design or capture file: they are about
        // the code and the spec.
        let (rule_text, blocking, rule) = if raw.rule == PROJECT_FACTS {
            (material.project_text.as_str(), false, None)
        } else {
            let rule = members
                .iter()
                .find(|r| r.slug == raw.rule)
                .expect("the answer's rules were checked against the group's");
            (rule.text.as_str(), rule.blocking, Some(*rule))
        };
        let mut site = None;
        let check_failed = if !clause_in(&raw.clause, rule_text) {
            Some("its clause is not in the rule's text".to_string())
        } else if raw.file == files::COMMIT_MESSAGE && !group.commit_text {
            Some(format!(
                "it is on the commit messages ({}), which group {} does not read",
                files::COMMIT_MESSAGE,
                group.name
            ))
        } else if let Some(kind) = files
            .kind_of(&raw.file)
            .filter(|kind| !rule.is_some_and(|rule| rule.judges(*kind)))
        {
            let kind = kind.word();
            Some(format!(
                "it is on {kind} file {}, and rule {} judges no {kind} file",
                raw.file, raw.rule
            ))
        } else if let Err(why) =
            code_site(quotes, &raw.file, raw.line, &raw.code).map(|found| site = Some(found))
        {
            Some(why)
        } else if material.skips_comments(&raw.rule)
            && only_on_comment_lines(quotes, &raw.file, &raw.code)
        {
            Some(format!(
                "its code is only comment lines, and the group of rule {} judges no code comment",
                raw.rule
            ))
        } else {
            None
        };
        let (file, line) = match site {
            Some(site) => (
                site.file.to_string(),
                FindingLine::Verified(site.source.owned()),
            ),
            None => (raw.file, FindingLine::Reported(raw.line)),
        };
        call.findings.push(NewFinding {
            rule: raw.rule,
            clause: raw.clause,
            file,
            line,
            code: raw.code,
            problem: raw.problem,
            blocking,
            check_failed,
        });
    }
    call
}

/// The commit of the rules checkout at <root>, empty when it is no repo.
pub fn rules_version(root: &Path) -> String {
    git(root)
        .args(["rev-parse", "HEAD"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}
