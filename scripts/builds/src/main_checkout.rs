//! A repo's main checkout (the folder that holds the common .git, such as
//! ~/dev/bae) against origin/main. The main checkout is the person's, and
//! agents and the coordinator read code there, so `builds land` fast-forwards
//! its main to origin/main after each push. Agents still never edit, build or
//! commit there: land moves main only when git can fast-forward it without
//! touching the person's commits or uncommitted edits. A clean checkout on
//! another branch goes back to main first. A checkout that holds the person's
//! own commits or edits stays as it is, and builds puts a your-step question
//! on the project's stack, once, that names the checkout and the cause. In
//! agent-instructions the fast-forward also installs the landed change: the
//! checkout's post-merge hook runs install.sh. `builds main sync` and
//! `builds fix` bring each project's main checkout forward the same way.
//!
//! This module reads the checkout's refs as they are and fetches nothing.

use std::path::Path;

use crate::side_git::run;

/// Where a main checkout stands against origin/main.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    /// The branch checked out, or None when HEAD is detached.
    pub on: Option<String>,
    /// The commits on origin/main that the checkout's main lacks.
    pub behind: usize,
    /// The commits on the checkout's main that origin/main lacks.
    pub ahead: usize,
}

impl Standing {
    /// Reads the standing of the main checkout at <main>. Errs with what git
    /// said when it cannot, such as when the checkout has no main branch or
    /// no origin/main.
    pub fn read(main: &Path) -> Result<Standing, String> {
        let on = run(main, &["branch", "--show-current"])?.trim().to_string();
        let counts = run(
            main,
            &[
                "rev-list",
                "--left-right",
                "--count",
                "refs/heads/main...refs/remotes/origin/main",
            ],
        )?;
        let numbers: Vec<usize> = counts
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| format!("git rev-list --count printed {counts:?}"))?;
        let [ahead, behind] = numbers[..] else {
            return Err(format!("git rev-list --count printed {counts:?}"));
        };
        Ok(Standing {
            on: (!on.is_empty()).then_some(on),
            behind,
            ahead,
        })
    }
}

/// Why a main checkout with <on> checked out (None for a detached HEAD) is
/// not on main, as a clause about the checkout; None when it is on main.
/// A merge there would move that branch, not main.
pub fn off_main(on: Option<&str>) -> Option<String> {
    match on {
        Some("main") => None,
        Some(branch) => Some(format!("is on branch {branch}, not main")),
        None => Some("is on a detached HEAD, not main".to_string()),
    }
}

/// How `bring_forward` left a main checkout.
#[derive(Debug, PartialEq, Eq)]
pub enum Forward {
    /// The checkout's main already has every commit of origin/main.
    Current,
    /// builds fast-forwarded it; holds what git and its hooks printed.
    Moved(String),
    /// The checkout holds the person's own commits or edits, which stop the
    /// fast-forward; holds the cause as a clause about the checkout.
    Person(String),
}

/// Brings the main checkout at <main> to origin/main without touching the
/// person's work: a checkout whose main lacks commits of origin/main and that
/// is clean on another branch goes back to main, and main fast-forwards; a
/// checkout that lacks nothing stays as it is. A checkout with commits of the person's on main, on a
/// detached HEAD that no branch holds, or with uncommitted edits to tracked
/// files that stop the fast-forward or the switch stays as it is. Errs with
/// what git said when it cannot read or move the checkout for another reason.
pub fn bring_forward(main: &Path) -> Result<Forward, String> {
    let standing = Standing::read(main)?;
    if standing.behind == 0 {
        return Ok(Forward::Current);
    }
    if standing.ahead > 0 {
        return Ok(Forward::Person(format!(
            "has {} on main that origin/main lacks",
            crate::text::counted(standing.ahead, "commit", "commits")
        )));
    }
    if let Some(why) = off_main(standing.on.as_deref()) {
        let edits = run(main, &["status", "--porcelain", "--untracked-files=no"])?;
        if !edits.trim().is_empty() {
            return Ok(Forward::Person(format!("{why} and has uncommitted edits")));
        }
        if standing.on.is_none() {
            let held = run(
                main,
                &["branch", "--contains", "HEAD", "--format=%(refname)"],
            )?;
            if held.trim().is_empty() {
                return Ok(Forward::Person(format!("{why}, at commits no branch has")));
            }
        }
        moving(main, &["checkout", "-q", "main"])?;
    }
    match moving(main, &["merge", "--ff-only", "origin/main"]) {
        Ok(said) => Ok(Forward::Moved(said)),
        // Only git's own words for edits in the way are the person's work;
        // any other refusal (a held lock, a permission error) is builds' to
        // report.
        Err(said) if said.contains("would be overwritten") || said.contains("local changes") => {
            Ok(Forward::Person(format!(
                "has edits that stop git from fast-forwarding it: {said}"
            )))
        }
        Err(said) => Err(said),
    }
}

/// Runs git <args> in <main>, which changes the checkout, and returns what
/// it printed, or what it said when it failed.
fn moving(main: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = boards::git(main);
    command.args(args);
    let (ok, said) = crate::merged_command::merged(command);
    if ok { Ok(said) } else { Err(said) }
}

/// The title of the stack entry that asks the person to clear their own work
/// from the main checkout at <main>.
fn step_title(main: &Path) -> String {
    format!("Clear your work from {} so it follows main", main.display())
}

/// Puts a your-step question on the stack of <project>, for the person's own
/// work in the main checkout at <main> that stops the fast-forward, unless
/// that question is already open. Returns its id when it asked. <writer> is
/// the stamp of the question, or why there is none, which fails the call only
/// when there is a question to write.
pub fn stack_person_step(
    places: &crate::places::Places,
    project: &str,
    main: &Path,
    cause: &str,
    writer: Result<&crate::lists::Stamp, &str>,
) -> crate::fail::Result<Option<crate::lists::Id>> {
    use crate::lists::question::{Effect, NewQuestion, QuestionKind};
    let title = step_title(main);
    let store = crate::lists::store::Store::named(places, project)?;
    let open = |lists: &crate::lists::Lists| {
        lists
            .questions
            .iter()
            .any(|question| question.title == title)
    };
    if open(&store.load()?) {
        return Ok(None);
    }
    let stamp = writer.map_err(|why| crate::fail::Fail::Message(why.to_string()))?;
    store.write(stamp, "ask the person to clear the main checkout", |db| {
        let lists = crate::lists::store::read(db)?;
        if open(&lists) {
            return Ok(None);
        }
        let details = format!(
            "The main checkout {} {cause}, so builds cannot bring it to origin/main without touching your work. Commit and push your commits, or discard your edits, or check out main there; builds then fast-forwards it on the next landing or fix run, and agents read the landed code there.",
            main.display()
        );
        let new = NewQuestion {
            title: title.clone(),
            details,
            kind: QuestionKind::YourStep,
            effect: Effect::SlowsAgents,
            blocks_nothing: Some(
                "no item waits on it; the checkout stays behind origin/main until you act"
                    .to_string(),
            ),
            first: None,
            plan: None,
            origin: None,
        };
        Ok(Some(crate::lists::question::ask(db, new, stamp)?))
    })
}

/// What `settle` and `settle_all` did.
#[derive(Debug, Default)]
pub struct Settled {
    /// The lines that say what happened to each checkout.
    pub lines: Vec<String>,
    /// Why builds could not put a question it had on the stack, when it could
    /// not.
    pub unasked: Option<String>,
}

/// Brings the main checkout at <main> forward (`bring_forward`) and says what
/// happened: a checkout with the person's work gets a your-step question on
/// <project>'s stack, once, when <project> is known, stamped as <writer> says
/// (`stack_person_step`). Says nothing for a checkout that is current.
pub fn settle(
    places: &crate::places::Places,
    project: Option<&str>,
    main: &Path,
    writer: Result<&crate::lists::Stamp, &str>,
) -> Settled {
    let mut unasked = None;
    let lines = match bring_forward(main) {
        Ok(Forward::Current) => Vec::new(),
        Ok(Forward::Moved(said)) => {
            let mut lines = vec![format!(
                "fast-forwarded the main checkout {} to origin/main",
                main.display()
            )];
            if !said.is_empty() {
                lines.push(said);
            }
            lines
        }
        Ok(Forward::Person(cause)) => {
            let line = format!("the main checkout {} {cause}", main.display());
            match project.map(|project| stack_person_step(places, project, main, &cause, writer)) {
                None => vec![format!(
                    "{line}; its repo is in no project, so builds has no stack to ask the person on"
                )],
                Some(Ok(Some(id))) => {
                    vec![format!("{line}; asked the person on the stack ({id})")]
                }
                Some(Ok(None)) => vec![format!(
                    "{line}; the question to the person is already on the stack"
                )],
                Some(Err(error)) => {
                    let why = error.text();
                    let line =
                        format!("{line}; builds could not ask the person on the stack: {why}");
                    unasked = Some(why);
                    vec![line]
                }
            }
        }
        Err(error) => vec![format!(
            "builds could not bring the main checkout {} forward: {error}",
            main.display()
        )],
    };
    Settled { lines, unasked }
}

/// Brings forward the main checkout of each repo of <only>, or of every
/// project when it is None, once each (`settle`), and says what it did.
/// A repo that two projects hold is asked about on the first one.
pub fn settle_all(
    places: &crate::places::Places,
    only: Option<&str>,
    writer: Result<&crate::lists::Stamp, &str>,
) -> crate::fail::Result<Settled> {
    let mut by_repo: std::collections::BTreeMap<String, String> = Default::default();
    for store in crate::lists::store::stores(places)? {
        if only.is_some_and(|only| only != store.project) {
            continue;
        }
        for repo in store.repos()? {
            by_repo.entry(repo).or_insert_with(|| store.project.clone());
        }
    }
    let mut all = Settled::default();
    for (repo, project) in by_repo {
        let main = main_checkout_path(&places.home, &repo);
        if main.is_dir() {
            let one = settle(places, Some(&project), &main, writer);
            all.lines.extend(one.lines);
            all.unasked = all.unasked.or(one.unasked);
        } else {
            all.lines.push(format!(
                "repo {repo} of project {project} has no main checkout at {}",
                main.display()
            ));
        }
    }
    Ok(all)
}

/// An install that failed, as install.sh records it.
#[derive(Debug, PartialEq, Eq)]
pub struct FailedInstall {
    pub commit: String,
    /// The step install.sh was running when it stopped.
    pub step: String,
}

/// The failed install that the file `builds-install` of the git folder of the
/// main checkout at <main> records. install.sh writes the file (`ok COMMIT`
/// or `failed COMMIT STEP`), since an install that fails before it builds
/// `builds` has no program to write it. None when the file is missing or
/// records a successful install; Err with what git said or what the file
/// holds when that cannot be read.
pub fn failed_install(main: &Path) -> Result<Option<FailedInstall>, String> {
    let dir = run(main, &["rev-parse", "--git-common-dir"])?;
    let file = main.join(dir.trim()).join("builds-install");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("reading {}: {error}", file.display())),
    };
    let line = text.trim();
    let malformed = || {
        format!(
            "{} holds {line:?}, which is neither `ok COMMIT` nor `failed COMMIT STEP`",
            file.display()
        )
    };
    match line.split_once(' ') {
        Some(("ok", _)) => Ok(None),
        Some(("failed", rest)) => {
            let (commit, step) = rest.split_once(' ').ok_or_else(malformed)?;
            Ok(Some(FailedInstall {
                commit: commit.to_string(),
                step: step.to_string(),
            }))
        }
        _ => Err(malformed()),
    }
}

/// What the failed install of <main> says: the commit, the step, and that
/// the builds on PATH is older than origin/main until an install succeeds.
/// None when the last install did not fail.
pub fn failed_install_words(main: &Path) -> Option<String> {
    match failed_install(main) {
        Ok(Some(FailedInstall { commit, step })) => Some(format!(
            "the install of {} in {} failed at {step}, so the builds on PATH is older than origin/main until an install succeeds",
            &commit[..commit.len().min(8)],
            main.display()
        )),
        Ok(None) => None,
        Err(error) => Some(format!(
            "builds could not read how the last install of {} ended: {error}",
            main.display()
        )),
    }
}

/// The command that installs the main checkout at <main> again, once the
/// cause of the failure is fixed.
pub fn install_command(main: &Path) -> String {
    crate::text::shell_word(&format!("{}/install.sh", main.display()))
}

/// `builds main sync [--project P] [--by WHO]`: brings the main checkout of
/// each repo of the project, or of every project, to origin/main
/// (`settle_all`), and says what it did. It needs a name to write as, from
/// `--by` or the claim at <cwd>, only to put a question on the stack, and
/// fails after the other checkouts when it has a question and no name.
pub fn cmd_sync(
    tool: &crate::tool::Tool,
    args: &crate::args::Args,
    cwd: &Path,
) -> crate::fail::Result<()> {
    args.exactly(0)?;
    let writer = crate::lists::Stamp::resolve(tool.now, args, cwd).map_err(crate::fail::Fail::text);
    let writer = writer.as_ref().map_err(String::as_str);
    let Settled { lines, unasked } = settle_all(&tool.places, args.value("project")?, writer)?;
    if lines.is_empty() {
        crate::output::say("every main checkout that exists is current");
    }
    for line in lines {
        crate::output::say(line);
    }
    if let Some(why) = unasked {
        crate::fail!("{why}");
    }
    Ok(())
}

/// Where the main checkout of <repo> is on this Mac, whether or not it exists.
pub fn main_checkout_path(home: &Path, repo: &str) -> std::path::PathBuf {
    home.join(crate::host::clone_path(repo))
}

/// The main checkout (`<home>/dev/<repo>`) of each repo of <repos> that has
/// one on this Mac, each once, in repo order.
pub fn main_checkouts<'a>(
    home: &Path,
    repos: impl Iterator<Item = &'a str>,
) -> Vec<std::path::PathBuf> {
    let repos: std::collections::BTreeSet<&str> = repos.collect();
    repos
        .into_iter()
        .map(|repo| main_checkout_path(home, repo))
        .filter(|main| main.is_dir())
        .collect()
}

#[cfg(test)]
#[path = "main_checkout_tests.rs"]
mod tests;
