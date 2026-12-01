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
//! `builds health` bring each project's main checkout forward the same way.
//!
//! This module reads the checkout's refs as they are and fetches nothing.

use std::path::Path;

use crate::health::{Advice, Finding, FindingKind};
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
    let output = boards::git(main)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("running git {args:?} in {}: {error}", main.display()))?;
    let mut said = String::from_utf8_lossy(&output.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&output.stderr));
    let said = said.trim().to_string();
    if output.status.success() {
        Ok(said)
    } else {
        Err(said)
    }
}

/// The title of the stack entry that asks the person to clear their own work
/// from the main checkout at <main>.
fn step_title(main: &Path) -> String {
    format!("Clear your work from {} so it follows main", main.display())
}

/// Puts a your-step question on the stack of <project>, for the person's own
/// work in the main checkout at <main> that stops the fast-forward, unless
/// that question is already open. Returns its id when it asked.
pub fn stack_person_step(
    places: &crate::places::Places,
    project: &str,
    main: &Path,
    cause: &str,
    stamp: &crate::lists::Stamp,
) -> crate::fail::Result<Option<crate::lists::Id>> {
    use crate::lists::question::{Effect, NewQuestion, QuestionKind};
    let title = step_title(main);
    let store = crate::lists::store::Store::named(places, project)?;
    store.write(stamp, "ask the person to clear the main checkout", |db| {
        let lists = crate::lists::store::read(db)?;
        if lists.questions.iter().any(|question| question.title == title) {
            return Ok(None);
        }
        let details = format!(
            "The main checkout {} {cause}, so builds cannot bring it to origin/main without touching your work. Commit and push your commits, or discard your edits, or check out main there; builds then fast-forwards it on the next landing or health run, and agents read the landed code there.",
            main.display()
        );
        let new = NewQuestion {
            title,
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

/// Brings the main checkout at <main> forward (`bring_forward`) and returns
/// the lines that say what happened: a checkout with the person's work gets a
/// your-step question on <project>'s stack, once, when <project> is known.
/// Says nothing for a checkout that is current.
pub fn settle(
    places: &crate::places::Places,
    project: Option<&str>,
    main: &Path,
    stamp: &crate::lists::Stamp,
) -> Vec<String> {
    match bring_forward(main) {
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
            let Some(project) = project else {
                return vec![format!(
                    "{line}; its repo is in no project, so builds has no stack to ask the person on"
                )];
            };
            match stack_person_step(places, project, main, &cause, stamp) {
                Ok(Some(id)) => vec![format!("{line}; asked the person on the stack ({id})")],
                Ok(None) => vec![format!(
                    "{line}; the question to the person is already on the stack"
                )],
                Err(error) => vec![format!(
                    "{line}; builds could not ask the person on the stack: {}",
                    error.text()
                )],
            }
        }
        Err(error) => vec![format!(
            "builds could not bring the main checkout {} forward: {error}",
            main.display()
        )],
    }
}

/// Brings forward the main checkout of each repo of <only>, or of every
/// project when it is None, once each (`settle`), and returns the lines.
/// A repo that two projects hold is asked about on the first one.
pub fn settle_all(
    places: &crate::places::Places,
    only: Option<&str>,
    stamp: &crate::lists::Stamp,
) -> crate::fail::Result<Vec<String>> {
    let mut by_repo: std::collections::BTreeMap<String, String> = Default::default();
    for store in crate::lists::store::stores(places)? {
        if only.is_some_and(|only| only != store.project) {
            continue;
        }
        for repo in store.repos()? {
            by_repo.entry(repo).or_insert_with(|| store.project.clone());
        }
    }
    let mut lines = Vec::new();
    for (repo, project) in by_repo {
        let main = places.home.join(crate::host::clone_path(&repo));
        if main.is_dir() {
            lines.extend(settle(places, Some(&project), &main, stamp));
        } else {
            lines.push(format!(
                "repo {repo} of project {project} has no main checkout at {}",
                main.display()
            ));
        }
    }
    Ok(lines)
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
/// (`settle_all`), and says what it did.
pub fn cmd_sync(
    tool: &crate::tool::Tool,
    args: &crate::args::Args,
    cwd: &Path,
) -> crate::fail::Result<()> {
    args.exactly(0)?;
    let stamp = crate::lists::Stamp::resolve(tool.now, args, cwd)?;
    let lines = settle_all(&tool.places, args.value("project")?, &stamp)?;
    if lines.is_empty() {
        crate::output::say("every main checkout that exists is current");
    }
    for line in lines {
        crate::output::say(line);
    }
    Ok(())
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
        .map(|repo| home.join(crate::host::clone_path(repo)))
        .filter(|main| main.is_dir())
        .collect()
}

/// The finding for each main checkout of a project's repo on this Mac
/// (`<home>/dev/<repo>`) whose main lacks commits that origin/main has, or
/// that git could not read. A repo two projects hold counts once, and a repo
/// with no main checkout here is no finding.
pub fn findings(
    home: &Path,
    loaded: &std::result::Result<Vec<crate::lists::store::Loaded>, String>,
) -> Vec<Finding> {
    let Ok(loaded) = loaded else {
        return Vec::new();
    };
    let repos = loaded
        .iter()
        .filter_map(|store| store.lists.as_ref().ok())
        .flat_map(|lists| lists.repos.iter().map(String::as_str));
    main_checkouts(home, repos)
        .into_iter()
        .flat_map(|main| {
            let install = failed_install_words(&main).map(|words| {
                Advice::run(
                    format!("install: {words}; once the cause is fixed, run"),
                    install_command(&main),
                )
            });
            finding(&main).into_iter().chain(install)
        })
        .map(|advice| Finding::new(FindingKind::MainCheckout, advice))
        .collect()
}

/// What health says about the main checkout at <main>, or None when its main
/// has every commit that origin/main has.
fn finding(main: &Path) -> Option<Advice> {
    let standing = match Standing::read(main) {
        Ok(standing) => standing,
        Err(error) => {
            return Some(Advice::said(format!(
                "checkout: builds could not read the main checkout {}: {error}",
                main.display()
            )));
        }
    };
    if standing.behind == 0 {
        return None;
    }
    let lacks = format!(
        "checkout: the main checkout {} lacks {} that origin/main has",
        main.display(),
        crate::text::counted(standing.behind, "commit", "commits")
    );
    if standing.ahead > 0 || off_main(standing.on.as_deref()).is_some() {
        // builds has asked the person on the stack (`settle`) when their own
        // work is what stops it.
        return Some(Advice::said(format!(
            "{lacks}; if the person's own work stops builds from moving it, the stack asks the person, and otherwise `builds main sync` moves it"
        )));
    }
    Some(Advice::run(
        format!("{lacks}; bring it forward with"),
        "builds main sync".to_string(),
    ))
}

#[cfg(test)]
#[path = "main_checkout_tests.rs"]
mod tests;
