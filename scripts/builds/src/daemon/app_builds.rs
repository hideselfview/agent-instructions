//! The app checkouts as build lanes, as the page draws them apart from the
//! worktree cards: nobody owns an app checkout and builds take turns in it,
//! so each shows who builds in it now, what runs, and who waits.

use serde::Serialize;

use super::cards::{ItemWait, QueuedBuild};
use super::core_jobs::{Builder, CoreJob, Running, Step};
use super::model::{CheckoutPage, RepoPage};
use crate::fail::Result;
use crate::health::{Holder, LockHealth};
use crate::holder_run::RunTimes;
use crate::status::LaneChange;

#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct Program {
    pub name: String,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum Now {
    /// Nobody holds the lock.
    Idle,
    /// A build holds the lock and its programs run.
    Building {
        /// The agent, worktree and branch of the item that runs in the
        /// worktree it was started from; None when it names no worktree.
        builder: Option<Box<Builder>>,
        /// Whether its step runs or waits for cores, from the core ledger;
        /// None when no job of the worktree is in the ledger.
        step: Option<Box<Step>>,
        /// The branch (or ref) the running build is for, read from the
        /// build's own command line; None when it names none.
        branch: Option<String>,
        /// How long it waited for a checkout, how long it has built, and the
        /// step it runs; None when it keeps no record of its run.
        run: Option<RunTimes>,
        programs: Vec<Program>,
        cpu: f64,
        memory: u64,
    },
    /// The lock is held by a build that no longer runs.
    Stuck {
        minutes: i64,
        /// What still runs in the holder's tree, as plain commands.
        running: Vec<String>,
    },
}

/// One app checkout of a lane: a row of the lane's card.
#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct AppBuild {
    /// The app checkout, `side-N`, or `host:name` for one on another Mac.
    pub checkout: String,
    /// A branch, or `detached at <commit>`.
    pub checked_out: String,
    pub disk_kib: Option<u64>,
    /// Is it a checkout on another Mac? Its disk, CPU and memory are not
    /// read from here.
    pub remote: bool,
    /// When and why builds added it; None for one a person added.
    pub added_by_builds: Option<LaneChange>,
    pub now: Now,
}

/// One build waiting for a checkout of the lane.
#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct Waiting {
    /// The branch the build is for, else what it is ("your test app").
    pub branch: String,
    /// The worktree it was started from; None when its folder is unknown.
    pub worktree: Option<String>,
    pub minutes: i64,
}

/// One app build lane of a repo: its checkouts, and the one queue they share.
#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct AppLane {
    pub lane: String,
    /// The checkouts that build for the lane, local ones first by name, then
    /// those on other Macs.
    pub checkouts: Vec<AppBuild>,
    /// What waits for a lock of the lane, next first.
    pub waiting: Vec<Waiting>,
    /// The checkouts builds removed from the lane lately, oldest first.
    pub removed_by_builds: Vec<LaneChange>,
    /// Whether the lane's platform has a build-app, which the lane's menu
    /// offers as Build….
    pub build_app: bool,
}

/// What an `app-build` or `build-app` command line asks for.
struct Asked {
    /// The branch or ref it builds.
    branch: String,
    /// The steps it names; empty when it asks for every step or, for
    /// `build-app`, for the test app.
    steps: Vec<String>,
    /// Is it `build-app`, the person's test app?
    test_app: bool,
}

/// Reads <command>: `app-build <repo> [--lane <lane>] <branch> <step>...
/// [--test <lane> <class>]...` names its branch as the second plain word and
/// its steps as the plain words after it; `build-app <repo> <lane> [<ref>]`
/// names its optional third, `origin/main` when it names none. The build
/// that runs a lane's share of a request adds `--lane <lane>` after the repo.
fn asked(command: &str) -> Option<Asked> {
    let mut words = command.split_whitespace();
    let name = words
        .by_ref()
        .map(|word| word.rsplit('/').next().unwrap_or(word))
        .find(|name| *name == "app-build" || *name == "build-app")?;
    let mut plain: Vec<&str> = Vec::new();
    let mut flags = false;
    while let Some(word) = words.next() {
        if word == "--lane" {
            words.next();
        } else if word.starts_with('-') {
            flags = true;
        } else if !flags {
            plain.push(word);
        }
    }
    match name {
        "app-build" => Some(Asked {
            branch: plain.get(1)?.to_string(),
            steps: plain[2..].iter().map(|step| step.to_string()).collect(),
            test_app: false,
        }),
        _ => Some(Asked {
            branch: plain.get(2).copied().unwrap_or("origin/main").to_string(),
            steps: Vec::new(),
            test_app: true,
        }),
    }
}

fn branch_of(command: &str) -> Option<String> {
    asked(command).map(|asked| asked.branch)
}

fn minutes_word(minutes: i64) -> String {
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    format!("{minutes} {unit}")
}

/// What a build asked for, in words: its steps, the test app, or every step.
fn asked_words(asked: &Asked) -> String {
    if asked.test_app {
        "asked for the test app".to_string()
    } else if asked.steps.is_empty() {
        "asked for every step".to_string()
    } else {
        format!("asked for {}", asked.steps.join(" "))
    }
}

/// "8m" or "3h": <minutes> as a card's line says how long ago.
fn short_age(minutes: i64) -> String {
    if minutes >= 60 {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
}

/// How long a running build has built, waited and run its step, in words:
/// " for 7 minutes after waiting 25 minutes, running macos-tests for 4
/// minutes"; empty when it keeps no record of its run.
fn run_words(run: Option<&RunTimes>) -> String {
    let Some(run) = run else {
        return String::new();
    };
    let step = match &run.step {
        Some(step) => format!(", running {} for {}", step.name, minutes_word(step.minutes)),
        None => String::new(),
    };
    format!(
        " for {} after waiting {}{step}",
        minutes_word(run.building_minutes),
        minutes_word(run.waited_minutes)
    )
}

/// What a repo's app build lanes, whose locks are <locks> and whose queues
/// are <queues>, do for <branch>: the lane, whether the
/// build runs, and in words how far it is: the checkout that builds it, how
/// long it has built after how long a wait and the step it runs, or its
/// place in the lane's queue and how long it has waited, then the steps it
/// asked for. The running build first; None when no build of the branch runs
/// or waits.
pub fn build_for(
    locks: &[LockHealth],
    queues: &[crate::health::LaneQueue],
    branch: &str,
) -> Option<ItemWait> {
    let named = |command: &str| asked(command).filter(|asked| asked.branch == branch);
    for lock in locks {
        let Some(holder) = lock.holder.as_ref().filter(|h| h.driver_running) else {
            continue;
        };
        if let Some(asked) = named(&holder.command) {
            return Some(ItemWait::AppBuild {
                lane: lock.lane,
                running: true,
                how: format!(
                    "builds in {}{}, {}",
                    lock.checkout,
                    run_words(holder.run.as_ref()),
                    asked_words(&asked)
                ),
                queued: None,
            });
        }
    }
    for queue in queues {
        for (at, waiting) in queue.queue.iter().enumerate() {
            if let Some(asked) = named(&waiting.command) {
                let (steps, sentence) = if asked.test_app {
                    (None, "to build the test app".to_string())
                } else if asked.steps.is_empty() {
                    (None, "to run every step".to_string())
                } else {
                    (
                        Some(asked.steps.join(" ")),
                        format!("to run {}", asked.steps.join(" ")),
                    )
                };
                return Some(ItemWait::AppBuild {
                    lane: queue.lane,
                    running: false,
                    how: format!(
                        "place {} in the queue, waiting {}, {}",
                        at + 1,
                        minutes_word(waiting.minutes),
                        asked_words(&asked)
                    ),
                    queued: Some(QueuedBuild {
                        place: at + 1,
                        of: queue.queue.len(),
                        line: format!(
                            "Its agent asked {} ago {}.",
                            short_age(waiting.minutes),
                            sentence
                        ),
                        steps,
                    }),
                });
            }
        }
    }
    None
}

/// <command> without its program's folder and cut to a line.
fn plain_command(command: &str) -> String {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or("");
    let program = program.rsplit('/').next().unwrap_or(program);
    let line: Vec<&str> = std::iter::once(program).chain(words).collect();
    let line = line.join(" ");
    if line.chars().count() > 60 {
        format!("{}…", line.chars().take(60).collect::<String>())
    } else {
        line
    }
}

fn find<'a>(repo: &'a RepoPage, checkout: &str) -> Option<&'a CheckoutPage> {
    repo.checkouts.iter().find(|c| c.live && c.name == checkout)
}

/// The app checkout, or its branch, that a build started from.
fn started_from(repo: &RepoPage, from: Option<&str>) -> Option<String> {
    let from = from?;
    let name = from.rsplit('/').next().unwrap_or(from);
    Some(match find(repo, name) {
        Some(c) => c.branch.clone().unwrap_or_else(|| name.to_string()),
        None => name.to_string(),
    })
}

/// The jobs of the core ledger, and how to name who a worktree's job is for.
pub struct Cores<'a> {
    pub jobs: &'a [CoreJob],
    pub running: &'a Running,
    /// The folder of each checkout by its label, `bae/side-3`, which is how a
    /// build names the checkout it started from.
    pub folders: &'a std::collections::HashMap<String, String>,
}

impl Cores<'_> {
    /// Where the step of the build that <step_of> names stands in the
    /// ledger, for the build that started from <from>: waiting when a job of
    /// its worktree waits, else running.
    fn step(&self, folder: &str, step_of: &str) -> Option<Step> {
        let mut of = self
            .jobs
            .iter()
            .filter(|job| job.worktree.as_deref() == Some(folder) && job.what.starts_with(step_of));
        let first = of.next()?;
        let waiting = std::iter::once(first)
            .chain(of)
            .find(|job| matches!(job.step, Step::Waiting { .. }));
        Some(waiting.unwrap_or(first).step.clone())
    }
}

/// What a holder of a lock builds now, as a row says it. A row of a checkout
/// on this Mac gives <local>, the start of the names of its jobs
/// (`lock::job_prefix`), and the holder's place must be a checkout the page
/// lists; a row of another Mac gives none, and names only the worktree.
fn now_of(
    cores: &Cores,
    local: Option<&str>,
    holder: Option<&Holder>,
    programs: Vec<Program>,
    cpu: f64,
    memory: u64,
) -> Result<Now> {
    Ok(match holder {
        None => Now::Idle,
        Some(holder) if !holder.driver_running => Now::Stuck {
            minutes: holder.minutes,
            running: holder.running.iter().map(|r| plain_command(r)).collect(),
        },
        Some(holder) => {
            let (builder, step) = match (holder.started_from.as_deref(), local) {
                (None, _) => (None, None),
                (Some(from), Some(prefix)) => {
                    let Some(folder) = cores.folders.get(from) else {
                        crate::fail!(
                            "the lock's holder started in {from}, which is no checkout the page lists"
                        );
                    };
                    (
                        Some(Box::new(super::core_jobs::builder(cores.running, folder))),
                        cores.step(folder, prefix).map(Box::new),
                    )
                }
                (Some(from), None) => (
                    Some(Box::new(Builder {
                        worktree: from.rsplit('/').next().unwrap_or(from).to_string(),
                        item: None,
                    })),
                    None,
                ),
            };
            Now::Building {
                builder,
                step,
                branch: branch_of(&holder.command),
                run: holder.run.clone(),
                programs,
                cpu,
                memory,
            }
        }
    })
}

/// The programs of <processes>, each counted.
fn programs_of<'a>(names: impl Iterator<Item = &'a str>) -> Vec<Program> {
    let mut programs: Vec<Program> = Vec::new();
    for name in names {
        match programs.iter_mut().find(|p| p.name == name) {
            Some(program) => program.count += 1,
            None => programs.push(Program {
                name: name.to_string(),
                count: 1,
            }),
        }
    }
    programs
}

/// The row of the app checkout <c>.
fn local_row(repo: &RepoPage, cores: &Cores, c: &CheckoutPage, lane: &str) -> Result<AppBuild> {
    let holder = repo
        .locks
        .iter()
        .find(|l| l.lane.word() == lane && l.checkout == c.name)
        .and_then(|l| l.holder.as_ref());
    let programs = programs_of(c.activity.processes.iter().map(|p| p.name.as_str()));
    Ok(AppBuild {
        checkout: c.name.clone(),
        checked_out: match &c.branch {
            Some(branch) => branch.clone(),
            None => match c.git.as_ref().and_then(|g| g.head()) {
                Some(head) => format!(
                    "detached at {}",
                    head.sha.chars().take(7).collect::<String>()
                ),
                None => "detached".to_string(),
            },
        },
        disk_kib: c.total_kib,
        remote: false,
        added_by_builds: None,
        now: now_of(
            cores,
            Some(&crate::lock::job_prefix(&repo.name, &c.name)),
            holder,
            programs,
            c.activity.cpu,
            c.activity.memory,
        )?,
    })
}

/// The row of the checkout <lock> is for on another Mac: only the lock and
/// its holder are known here.
fn remote_row(cores: &Cores, lock: &LockHealth) -> Result<AppBuild> {
    let programs = lock
        .holder
        .as_ref()
        .map(|h| {
            let names: Vec<String> = h
                .running
                .iter()
                .map(|r| plain_command(r).split(' ').next().unwrap_or("").to_string())
                .collect();
            programs_of(names.iter().map(String::as_str))
        })
        .unwrap_or_default();
    Ok(AppBuild {
        checkout: lock.checkout.clone(),
        checked_out: match lock.holder.as_ref().and_then(|h| h.app_head.as_ref()) {
            Some(head) => format!("detached at {}", head.chars().take(7).collect::<String>()),
            None => "detached".to_string(),
        },
        disk_kib: None,
        remote: true,
        added_by_builds: None,
        now: now_of(cores, None, lock.holder.as_ref(), programs, 0.0, 0)?,
    })
}

/// Who waits for the lane <lane> of <repo>, next first.
fn waiting_in(repo: &RepoPage, lane: &str) -> Vec<Waiting> {
    let Some(queue) = repo.queues.iter().find(|q| q.lane.word() == lane) else {
        return Vec::new();
    };
    queue
        .queue
        .iter()
        .map(|waiting| Waiting {
            branch: started_from(repo, waiting.started_from.as_deref()).unwrap_or_else(|| {
                if waiting.command.contains("build-app") {
                    "your test app".to_string()
                } else {
                    "a build".to_string()
                }
            }),
            worktree: waiting
                .started_from
                .as_deref()
                .map(|from| from.rsplit('/').next().unwrap_or(from).to_string()),
            minutes: waiting.minutes,
        })
        .collect()
}

/// One lane per app build lane of <repo> that has a checkout, mac first: each
/// live app checkout here, then each checkout on another Mac (its lock is
/// the only thing read from here), each with when and why builds added it,
/// the lane's queue, and the checkouts builds removed from it lately. Fails
/// for a lane with checkouts whose record (`RepoPage::lanes`) the page lacks.
pub fn build(repo: &RepoPage, cores: &Cores) -> Result<Vec<AppLane>> {
    let mut found: Vec<AppLane> = Vec::new();
    // Every lane the page shows a checkout or a lock of, and every lane it
    // has a record of, in the platforms' order.
    let mut words: Vec<&str> = repo
        .lanes
        .iter()
        .map(|recorded| recorded.lane.as_str())
        .chain(repo.locks.iter().map(|lock| lock.lane.word()))
        .chain(
            repo.checkouts
                .iter()
                .filter(|c| c.live && c.app_checkout)
                .filter_map(|c| c.app_lane.as_deref()),
        )
        .collect();
    words.sort_by(|a, b| crate::lane::Lane::word_order(a).cmp(&crate::lane::Lane::word_order(b)));
    words.dedup();
    for word in words {
        let mut checkouts: Vec<AppBuild> = repo
            .checkouts
            .iter()
            .filter(|c| c.live && c.app_checkout && c.app_lane.as_deref() == Some(word))
            .map(|c| local_row(repo, cores, c, word))
            .collect::<Result<_>>()?;
        checkouts.sort_by(|a, b| a.checkout.cmp(&b.checkout));
        checkouts.extend(
            repo.locks
                .iter()
                .filter(|l| {
                    l.lane.word() == word && crate::app_remote::split(&l.checkout).is_some()
                })
                .map(|l| remote_row(cores, l))
                .collect::<Result<Vec<_>>>()?,
        );
        if checkouts.is_empty() {
            continue;
        }
        let Some(recorded) = repo.lanes.iter().find(|recorded| recorded.lane == word) else {
            crate::fail!(
                "the page shows checkouts of {}'s {word} lane, but it read no record of that lane's checkouts",
                repo.name
            );
        };
        for row in &mut checkouts {
            row.added_by_builds = recorded
                .added_by_builds
                .iter()
                .find(|added| added.checkout == row.checkout)
                .cloned();
        }
        found.push(AppLane {
            lane: word.to_string(),
            checkouts,
            waiting: waiting_in(repo, word),
            removed_by_builds: recorded.removed_by_builds.clone(),
            build_app: recorded.build_app,
        });
    }
    Ok(found)
}

#[cfg(test)]
#[path = "app_builds_tests.rs"]
mod tests;
