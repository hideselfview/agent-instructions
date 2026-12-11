//! The commit hook and the landing check of a Bazel repo, a repo whose top
//! holds MODULE.bazel (`is_bazel_repo`). The repo declares its checks in
//! Bazel (`builds help`, COMMIT CHECKS): `bazel run //:format -- <file>...`
//! formats files, and `--config=check` adds the lint aspects to a build and
//! runs only the tests tagged `check`. builds picks the targets and runs
//! Bazel through bazel.rs; it reads no list of checks.
//!
//! The hook (`hook`), over the staged files:
//! 1. refuses a staged file that also has unstaged changes, since the
//!    formatter would stage the unstaged part too;
//! 2. formats the staged files that exist with `//:format`, under the check's
//!    configuration (`format_words`), and stages again each file whose bytes
//!    changed;
//! 3. compares the target graph of HEAD with the staged one (affected.rs),
//!    and picks the altered tests tagged `check`, and the rules whose own
//!    definition or source files changed, whose lints the aspects run, none
//!    tagged `no-hook` (`picks`);
//! 4. refuses while a source file of the main repo that those targets read, or
//!    a BUILD or .bzl file that defines an altered target (`read_by`), is
//!    unstaged or untracked (`differing`): Bazel reads the working tree, not
//!    the index, so this makes what it checks what the commit holds; then
//!    refuses an altered target that asks for more than 4 cores
//!    (`over_core_limit`);
//! 5. runs `bazel test --config=check --keep_going` over those that read a
//!    staged file other than build plumbing (`is_plumbing`), and only analyzes
//!    the rest with `bazel build --nobuild`, as the landing does (`split_picked`),
//!    with Bazel's output passed through and its result the hook's.
//!
//! The hook's Bazel actions go before every agent's other actions in
//! NativeLink's queue (`Queue::Blocking`), since a commit waits on them.
//!
//! Then the hook runs the checkout's own `scripts/hooks/pre-commit`, when it
//! is executable, for a check that no Bazel target can be, such as one that
//! compares the index with HEAD.
//!
//! The landing check (`landing`) refuses an altered target that asks for more
//! than 4 cores as the hook does, and picks the Rust targets that the
//! result alters against origin/main (affected.rs), and the altered tests
//! tagged `check` (`landing_picks`). It runs `bazel test --config=check
//! --keep_going` over those that read a changed file other than build
//! plumbing (`is_plumbing`), whose lints the aspect runs, and only analyzes
//! the rest with `bazel build --nobuild`: a plumbing change busts the cache
//! of every action it touches, and the next build that real work runs checks
//! what it breaks (decision 1509 in project builds). It names no other
//! target, so it builds no app: an app's targets are not Rust rules. Its
//! actions have the hook's place in the queue, since the branch cannot land
//! until they finish.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::affected::{Altered, tagged};
use crate::args::Args;
use crate::bazel::{Download, Invocation, Queue, Verb};
use crate::checkout::Checkout;
use crate::cleanup::Room;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::output::note;
use crate::places::Places;
use crate::priority::Priority;
use boards::{git, git_text};

/// The file whose presence at a repo's top makes it a Bazel repo.
pub const MODULE: &str = "MODULE.bazel";

/// The target that formats the files named after `--`.
const FORMAT: &str = "//:format";

/// The checkout's own pre-commit hook, which runs after Bazel's checks.
const OWN_HOOK: &str = "scripts/hooks/pre-commit";

/// Bazel's exit code when a test command built every target and found no
/// test to run: the targets have lints but no test tagged `check`.
const NO_TESTS: i32 = 4;

/// Whether the repo whose top is <top> declares its checks in Bazel.
pub fn is_bazel_repo(top: &Path) -> bool {
    top.join(MODULE).is_file()
}

/// The words after `test` that check <targets>: the lint aspects and the
/// tests tagged `check`, every target even after one fails, and a target
/// this Mac's platform cannot build skipped as `//...` skips it.
pub fn check_words(targets: &[String]) -> Vec<String> {
    let mut words = vec!["--config=check".to_string(), "--keep_going".to_string()];
    words.extend(
        crate::bazel::affected_words(Verb::Test, targets.to_vec()).expect("test takes targets"),
    );
    words
}

/// The words after `build` that analyze <targets> as `check_words` checks
/// them, and build nothing: the lint aspects and the tests are analyzed, none
/// run.
pub fn analysis_words(targets: &[String]) -> Vec<String> {
    let mut words = check_words(targets);
    words.insert(2, "--nobuild".to_string());
    words
}

/// Whether <path>, relative to a repo's top, changes only how the repo
/// builds, never what a target compiles: MODULE.bazel and its lock, a
/// .bazelrc, a file under bazel/, a BUILD or BUILD.bazel file, a Cargo.toml or
/// Cargo.lock, the crate universe's lock file, or a patch of a Bazel module.
pub fn is_plumbing(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.starts_with("bazel/")
        || matches!(
            name,
            "MODULE.bazel"
                | "MODULE.bazel.lock"
                | "BUILD"
                | "BUILD.bazel"
                | "Cargo.toml"
                | "Cargo.lock"
                | "cargo-bazel-lock.json"
        )
        || name.starts_with(".bazelrc")
        || name.ends_with(".patch")
}

/// The labels among <sources>, the source files that the picked targets
/// read, whose path <changed> names.
pub fn read_labels(sources: &[String], changed: &[String]) -> Vec<String> {
    sources
        .iter()
        .filter(|label| path_of(label).is_some_and(|path| changed.contains(&path)))
        .cloned()
        .collect()
}

/// The query of the targets among <picks> that read a changed source file:
/// those that read one of <labels>, and, when the landing
/// deletes a Rust source file that no target reads any more, <deleted>, the
/// targets whose own definition or sources differ, since a glob may have read
/// it. None when neither applies.
pub fn read_by_source(picks: &str, labels: &[String], deleted: Option<&str>) -> Option<String> {
    let reading = crate::affected::set_of(labels)
        .map(|files| format!("({picks}) intersect rdeps(//..., {files})"));
    let deleting = deleted.map(|altered| format!("({picks}) intersect {altered}"));
    let parts: Vec<String> = reading.into_iter().chain(deleting).collect();
    (!parts.is_empty()).then(|| parts.join(" + "))
}

/// The words after `run` that format <files>: with `--config=check`, so that
/// the run has the configuration of the check after it, and Bazel keeps the
/// analysis cache that a change of configuration would discard.
pub fn format_words(files: &[String]) -> Vec<String> {
    let mut words = vec![
        "--config=check".to_string(),
        FORMAT.to_string(),
        "--".to_string(),
    ];
    words.extend(files.iter().cloned());
    words
}

/// The query of the targets the hook checks for <altered>, what the staged
/// files alter: its tests tagged `check`, and the rules whose own definition
/// or source files changed, other than filegroups, which compile and lint
/// nothing (a check that reads a filegroup is among the tests). None when
/// nothing is altered. Neither takes a target tagged `manual`, and the hook
/// takes none tagged `no-hook`: a check too long for a commit to wait on,
/// which the landing runs.
pub fn picks(altered: &Altered) -> Option<String> {
    let reach = altered.reach()?;
    let tests = check_tests(&reach);
    let picked = match altered.directly() {
        Some(owners) => {
            format!("{tests} + (kind(rule, {owners}) except kind(filegroup, {owners}))")
        }
        None => tests,
    };
    Some(format!(
        "let picked = {picked} in $picked except {}",
        tagged("no-hook", "$picked")
    ))
}

/// The query of the tests tagged `check` among the targets of <reach>.
fn check_tests(reach: &str) -> String {
    tagged("check", &format!("tests({reach})"))
}

/// The query of the targets a landing checks for <altered>, what its changes
/// alter: of those, the tests tagged `check` and the Rust rules, none tagged
/// `manual`. None when nothing is altered.
pub fn landing_picks(altered: &Altered) -> Option<String> {
    let reach = altered.reach()?;
    Some(format!(
        r#"{} + kind("^rust_", {reach})"#,
        check_tests(&reach)
    ))
}

/// The query of the targets among every one that <altered> holds, those tagged
/// `manual` too, that ask NativeLink for more than 4 cores: an
/// `exec_properties` key `cpu_count`, or one of an exec group such as
/// `test.cpu_count`, above 4. An action that asks for that many cores waits
/// until one worker has them all free while other actions run. The query reads
/// the loaded targets, so it sees a count that a macro computes. None when
/// nothing is altered.
pub fn over_core_limit(altered: &Altered) -> Option<String> {
    let every = altered.every()?;
    Some(format!(
        r#"attr(exec_properties, "[{{ .]cpu_count=([5-9]|[1-9][0-9]+)[,}}]", {every})"#
    ))
}

/// What the hook and land say of the targets that ask for more than 4 cores
/// among those a change alters, `altered`, in the checkout at <top>; None when
/// none does.
fn core_limit_refusal(
    top: &Path,
    altered: &Altered,
    project: Option<&str>,
) -> Result<Option<String>> {
    let Some(query) = over_core_limit(altered) else {
        return Ok(None);
    };
    let over = crate::affected::query(top, &query, project)?;
    Ok((!over.is_empty()).then(|| {
        format!(
            "no target may ask NativeLink for more than 4 cores (`cpu_count` in `exec_properties`), and these do; ask for 4 at most, and split a longer test into shards (`shard_count`):\n  {}",
            over.join("\n  ")
        )
    }))
}

/// The query of the source files that <targets> read.
pub fn sources_of(targets: &[String]) -> String {
    let quoted: Vec<String> = targets
        .iter()
        .map(|target| format!("\"{target}\""))
        .collect();
    format!(r#"kind("source file", deps(set({})))"#, quoted.join(" "))
}

/// The query of the files that the hook reads for the targets it checks,
/// <picked>, and for the core limit of what <altered> holds: the source files
/// of the first, and the BUILD and .bzl files that define the second. None
/// when the hook reads neither.
pub fn read_by(picked: &[String], altered: &Altered) -> Option<String> {
    let sources = (!picked.is_empty()).then(|| sources_of(picked));
    let definitions = altered.every().map(|every| format!("buildfiles({every})"));
    let parts: Vec<String> = sources.into_iter().chain(definitions).collect();
    (!parts.is_empty()).then(|| parts.join(" + "))
}

/// The path, relative to the repo's top, of <label>, a source file of the
/// main repo: `//<package>:<name>` is `<package>/<name>`. None for a label
/// of another repo.
pub fn path_of(label: &str) -> Option<String> {
    let (package, name) = label.strip_prefix("//")?.split_once(':')?;
    Some(if package.is_empty() {
        name.to_string()
    } else {
        format!("{package}/{name}")
    })
}

/// The paths that `git status --porcelain=v1 -z` printed in <status> as
/// changed in the working tree since the index, or untracked.
pub fn unstaged_or_untracked(status: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut entries = status.split('\0').filter(|entry| !entry.is_empty());
    while let Some(entry) = entries.next() {
        let (Some(code), Some(path)) = (entry.get(..2), entry.get(3..)) else {
            continue;
        };
        let mut letters = code.chars();
        let (staged, unstaged) = (letters.next(), letters.next());
        // A rename or copy in the index is followed by its old path.
        if matches!(staged, Some('R' | 'C')) {
            entries.next();
        }
        if code == "??" || unstaged.is_some_and(|letter| letter != ' ') {
            paths.push(path.to_string());
        }
    }
    paths
}

/// The paths of <sources> that <dirty> names, in <sources>' order.
pub fn differing(sources: &[String], dirty: &[String]) -> Vec<String> {
    sources
        .iter()
        .filter(|source| dirty.contains(source))
        .cloned()
        .collect()
}

/// The priority of an invocation in the checkout at <top>
/// (priority.rs `priority_of`).
fn priority(top: &Path) -> Result<Priority> {
    let checkout = Checkout::at_keeping_env(top)?;
    crate::priority::priority_of(&Places::from_env()?, checkout.as_ref())
}

/// Every staged path, deleted ones included.
pub fn staged_paths(top: &Path) -> Result<Vec<String>> {
    let text = git_text(
        git(top).args(["diff", "--cached", "--name-only", "-z", "--no-renames"]),
        "list the staged files",
    )?;
    Ok(crate::git::nul_list(&text))
}

/// The bytes of <file> under <top>, or None when there is no such file.
fn contents(top: &Path, file: &str) -> Result<Option<Vec<u8>>> {
    let path = top.join(file);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if crate::fail::gone(&error) => Ok(None),
        Err(error) => fail!("reading {}: {error}", path.display()),
    }
}

/// The worktree `builds checks run <args>` runs the pre-commit hook's checks
/// in: the one <args> name, else the current directory.
pub fn run_worktree(args: &Args) -> &Path {
    args.positional()
        .first()
        .map_or(Path::new("."), |worktree| Path::new(worktree.as_str()))
}

/// `builds checks run`: the hook of the repo that holds the worktree.
pub fn cmd_run(room: Room, args: &Args) -> Result<()> {
    let dir = run_worktree(args);
    let top = git_text(
        git(dir).args(["rev-parse", "--show-toplevel"]),
        &format!("find the top of {}", dir.display()),
    )?;
    let top = PathBuf::from(top.trim());
    if !is_bazel_repo(&top) {
        note(format!(
            "{} has no {MODULE}, so it declares no checks",
            top.display()
        ));
        return Ok(());
    }
    hook(room, &top)
}

/// Which of <files> have changes in the working tree that are not staged.
fn unstaged_among(top: &Path, files: &[String]) -> Result<Vec<String>> {
    let text = git_text(
        git(top)
            .args(["diff", "--name-only", "-z", "--"])
            .args(files),
        "list the unstaged changes",
    )?;
    Ok(crate::git::nul_list(&text))
}

/// The hook of the repo at <top>; see the module's comment.
fn hook(room: Room, top: &Path) -> Result<()> {
    let staged = staged_paths(top)?;
    if staged.is_empty() {
        return Ok(());
    }
    let partly = unstaged_among(top, &staged)?;
    if !partly.is_empty() {
        fail!(
            "refusing to run: {} staged and also changed in the working tree after staging: {}. The formatter would stage the rest too; stage the rest of each file or put it aside (git add -p, git restore -p), then commit again",
            if partly.len() == 1 {
                "this file is"
            } else {
                "these files are"
            },
            partly.join(", ")
        );
    }
    let priority = priority(top)?;
    format(room, top, &staged, priority)?;
    let bazel = check_staged(room, top, priority);
    let own = own_hook(top);
    bazel?;
    own
}

/// Formats the files of <staged> that exist with `//:format` and stages
/// again each one whose bytes changed.
fn format(room: Room, top: &Path, staged: &[String], priority: Priority) -> Result<()> {
    let mut before = Vec::new();
    for file in staged {
        if let Some(bytes) = contents(top, file)? {
            before.push((file.clone(), bytes));
        }
    }
    if before.is_empty() {
        return Ok(());
    }
    let files: Vec<String> = before.iter().map(|(file, _)| file.clone()).collect();
    let args = format_words(&files);
    let code = crate::bazel::run(
        room,
        &Invocation {
            checkout: top.to_path_buf(),
            verb: Verb::Run,
            args,
            priority,
            queue: Queue::Blocking,
            download: Download::TopLevel,
            project: None,
            app: false,
        },
    )?;
    if code != 0 {
        fail!("bazel run {FORMAT} failed (exit {code}), so nothing is committed");
    }
    let mut changed = Vec::new();
    for (file, bytes) in &before {
        if contents(top, file)?.as_ref() != Some(bytes) {
            changed.push(file.as_str());
        }
    }
    if !changed.is_empty() {
        git_text(
            git(top).args(["add", "--"]).args(&changed),
            "stage the files the format changed",
        )?;
        note(format!(
            "formatted and staged again: {}",
            changed.join(", ")
        ));
    }
    Ok(())
}

/// The tree that the commit of the checkout at <top> follows: HEAD's, or the
/// empty tree before the first commit.
fn head_tree(top: &Path) -> Result<String> {
    match crate::git::resolve_revision(top, "HEAD")? {
        Some(head) => crate::affected::committed(top, &head),
        None => Ok(crate::git::text(top, &["mktree"])?.trim().to_string()),
    }
}

/// Steps 3 to 5 of the hook.
fn check_staged(room: Room, top: &Path, priority: Priority) -> Result<()> {
    let altered = crate::affected::between(top, &head_tree(top)?, &crate::affected::staged(top)?)?;
    let picks = picks(&altered);
    let picked = match &picks {
        Some(picks) => crate::affected::query(top, picks, None)?,
        None => Vec::new(),
    };
    if let Some(read) = read_by(&picked, &altered) {
        let files: Vec<String> = crate::affected::query(top, &read, None)?
            .iter()
            .filter_map(|label| path_of(label))
            .collect();
        let status = git_text(
            git(top).args(["status", "--porcelain=v1", "-z", "--untracked-files=all"]),
            "list the files that differ from the index",
        )?;
        let differ = differing(&files, &unstaged_or_untracked(&status));
        if !differ.is_empty() {
            fail!(
                "these files that the checks read differ from what you staged: stage them or move them out of the way:\n  {}",
                differ.join("\n  ")
            );
        }
    }
    if let Some(refusal) = core_limit_refusal(top, &altered, None)? {
        fail!("{refusal}");
    }
    let (Some(picks), false) = (picks, picked.is_empty()) else {
        note("no check reads these files");
        return Ok(());
    };
    let changed = staged_paths(top)?;
    let (read, analyzed) = split_picked(top, None, &altered, &picks, &picked, &changed)?;
    if !read.is_empty() {
        hook_run(room, &test_invocation(top, &read, priority, None))?;
    }
    if !analyzed.is_empty() {
        hook_run(room, &analysis_invocation(top, &analyzed, priority, None))?;
    }
    Ok(())
}

/// Runs <invocation> for the hook, which fails with Bazel's exit code unless
/// it found nothing to run.
fn hook_run(room: Room, invocation: &Invocation) -> Result<()> {
    match crate::bazel::run(room, invocation)? {
        0 | NO_TESTS => Ok(()),
        code => {
            note("the checks failed, so nothing is committed");
            Err(Fail::Exit(code))
        }
    }
}

/// Runs the checkout's own pre-commit hook in <top> when it is executable,
/// with the hook's environment, so it reads the index the commit uses.
fn own_hook(top: &Path) -> Result<()> {
    let path = top.join(OWN_HOOK);
    if !crate::worktree::is_executable(&path) {
        return Ok(());
    }
    let status = std::process::Command::new(&path)
        .current_dir(top)
        .stdin(Stdio::null())
        .stdout(crate::output::inherit())
        .stderr(crate::output::inherit())
        .status()
        .context(|| format!("running {}", path.display()))?;
    if !status.success() {
        fail!("{OWN_HOOK} failed, so nothing is committed");
    }
    Ok(())
}

/// The check of a landing's result checked out at <top>: Bazel's in a Bazel
/// repo; a repo with no MODULE.bazel declares none.
pub fn check_result(
    room: Room,
    top: &Path,
    project: Option<&str>,
    out: &mut crate::output::Report,
) -> Result<std::result::Result<(), String>> {
    if is_bazel_repo(top) {
        return landing(room, top, project, out);
    }
    out.say(format!("the repo has no {MODULE}, so no check runs"));
    Ok(Ok(()))
}

/// The targets of <picked>, what <picks> queries among those <altered> holds,
/// that a change of the paths <changed> builds and tests, and the others,
/// which it only analyzes: those that read a changed file other than build
/// plumbing, and, when it deletes a Rust file, those whose own definition or
/// sources differ. A change of only build plumbing builds and tests none.
fn split_picked(
    top: &Path,
    project: Option<&str>,
    altered: &Altered,
    picks: &str,
    picked: &[String],
    changed: &[String],
) -> Result<(Vec<String>, Vec<String>)> {
    let changed: Vec<String> = changed
        .iter()
        .filter(|path| !is_plumbing(path))
        .cloned()
        .collect();
    let sources = crate::affected::query(top, &sources_of(picked), project)?;
    let labels = read_labels(&sources, &changed);
    let deleted = changed
        .iter()
        .any(|path| path.ends_with(".rs") && !top.join(path).exists());
    let deleting = altered.directly().filter(|_| deleted);
    let read = match read_by_source(picks, &labels, deleting.as_deref()) {
        Some(query) => crate::affected::query(top, &query, project)?,
        None => Vec::new(),
    };
    let analyzed = picked
        .iter()
        .filter(|target| !read.contains(target))
        .cloned()
        .collect();
    Ok((read, analyzed))
}

/// The Bazel run of the analysis of <targets>: `bazel build --nobuild`.
fn analysis_invocation(
    top: &Path,
    targets: &[String],
    priority: Priority,
    project: Option<&str>,
) -> Invocation {
    Invocation {
        verb: Verb::Build,
        args: analysis_words(targets),
        ..test_invocation(top, targets, priority, project)
    }
}

/// The check of a landing's result checked out at <top>: Ok(Err) with what
/// land prints when Bazel's checks of what the result's changes against
/// origin/main alter (`landing_picks`) fail: those that read a changed
/// source file are built and tested, the rest only analyzed. <project> is the landing's, which the
/// invocation's owner file names. <out> gets what the check found.
fn landing(
    room: Room,
    top: &Path,
    project: Option<&str>,
    out: &mut crate::output::Report,
) -> Result<std::result::Result<(), String>> {
    let altered = crate::affected::between(
        top,
        &crate::affected::committed(top, "origin/main")?,
        &crate::affected::committed(top, "HEAD")?,
    )?;
    if let Some(refusal) = core_limit_refusal(top, &altered, project)? {
        return Ok(Err(format!(
            "CHECK FAILED on the result, nothing pushed: {refusal}"
        )));
    }
    let Some(picks) = landing_picks(&altered) else {
        out.say("the landing's changes alter no Rust target and no check test, so no check runs");
        return Ok(Ok(()));
    };
    let picked = crate::affected::query(top, &picks, project)?;
    if picked.is_empty() {
        out.say("the landing's changes alter no Rust target and no check test, so no check runs");
        return Ok(Ok(()));
    }
    let changed = crate::git::paths_between(top, "origin/main", "HEAD")?;
    let (read, analyzed) = split_picked(top, project, &altered, &picks, &picked, &changed)?;
    out.say(format!(
        "checking the {} Rust targets and check tests that read a changed source file, and analyzing the other {} that the landing's changes alter",
        read.len(),
        analyzed.len()
    ));
    let priority = priority(top)?;
    if !read.is_empty() {
        let invocation = test_invocation(top, &read, priority, project);
        if let Some(failed) = run_landing_check(
            room,
            &invocation,
            "bazel test --config=check",
            &[0, NO_TESTS],
        )? {
            return Ok(Err(failed));
        }
    }
    if !analyzed.is_empty() {
        let invocation = analysis_invocation(top, &analyzed, priority, project);
        if let Some(failed) = run_landing_check(
            room,
            &invocation,
            "bazel build --nobuild --config=check",
            &[0],
        )? {
            return Ok(Err(failed));
        }
    }
    Ok(Ok(()))
}

/// Runs <invocation>, a step of a landing's check that <command> names: the
/// text land prints when its exit code is not among <accepted>, else None.
fn run_landing_check(
    room: Room,
    invocation: &Invocation,
    command: &str,
    accepted: &[i32],
) -> Result<Option<String>> {
    let (code, kept) = crate::bazel::run_output(room, invocation)?;
    Ok((!accepted.contains(&code)).then(|| {
        format!(
            "CHECK FAILED on the result, nothing pushed: {command} (exit {code})\n{}{}",
            kept.stdout,
            kept.stderr.trim_end()
        )
    }))
}

/// The Bazel run of the check tests of <targets>, for a commit's hook or a
/// landing.
fn test_invocation(
    top: &Path,
    targets: &[String],
    priority: Priority,
    project: Option<&str>,
) -> Invocation {
    Invocation {
        checkout: top.to_path_buf(),
        verb: Verb::Test,
        args: check_words(targets),
        priority,
        queue: Queue::Blocking,
        download: Download::Reports,
        project: project.map(str::to_string),
        app: false,
    }
}

#[cfg(test)]
#[path = "bazel_checks_tests.rs"]
mod tests;
