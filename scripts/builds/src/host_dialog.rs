//! What builds does when a system dialog covers the apps of a Mac that work
//! waits for (host_display.rs `WaitReason::SystemAlert` and
//! `LoginWindowDialog`): a host that holds a step of an app build, or any
//! Mac while actions that ask for a display wait in NativeLink's queue, since
//! a Mac's display worker takes none while a dialog covers its screen
//! (nativelink_service.rs). It tells the person, loudly, and while the
//! dialog stands it repeats the notification every `REPEAT_SECONDS`
//! seconds, keeps one your-step question first on the stack with the host,
//! the dialog and what waits, makes each held build's item wait on it, and
//! closes the question with the time the dialog ended.
//!
//! Whatever process reads the dialog first calls `reconcile`: the build whose
//! step the dialog holds (app_job.rs `AppJob::hold_display`, once a minute),
//! the dashboard's daemon (daemon/model.rs, with each reading of the hosts)
//! and `builds fix` (fix.rs, every 5 minutes, with the scheduler's queue).
//! The stack holds all the state a call needs except when it last notified,
//! which the file `host-dialog-notices.json` in builds' caches folder keeps.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::Result;
use crate::host::place;
use crate::host_display::WaitReason;
use crate::lists::item::add_wait;
use crate::lists::question::{self, NewQuestion};
use crate::lists::store::{self, Store};
use crate::lists::{Effect, Id, Lists, QuestionKind, Stamp, Wait};
use crate::places::Places;

/// How long a dialog goes on before the person hears of it again.
pub const REPEAT_SECONDS: i64 = 300;

/// The name on the records this module writes.
const BY: &str = "builds";

/// A build whose step a host holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldBuild {
    pub host: String,
    pub repo: String,
    /// The app's word (`mac`).
    pub lane: String,
    /// The tree the build runs in (app_job.rs `AppJob::tree`).
    pub tree: String,
    pub step: String,
    /// The worktree the build is for, whose running item waits on the
    /// question; None when builds does not know it.
    pub worktree: Option<String>,
}

impl HeldBuild {
    /// `the mac app build of bae in side-3, step test`.
    fn words(&self) -> String {
        format!(
            "the {} app build of {} in {}, step {}",
            self.lane, self.repo, self.tree, self.step
        )
    }
}

/// What a host's display showed when a process read it: <dialogs> are the
/// reasons that name a dialog (`dialogs_of`), none when the dialog is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub host: String,
    pub dialogs: Vec<WaitReason>,
}

impl Observation {
    /// What <reasons>, the reasons host <host> gives a step, show of a
    /// dialog.
    pub fn of(host: &str, reasons: &[WaitReason]) -> Observation {
        Observation {
            host: host.to_string(),
            dialogs: dialogs_of(reasons),
        }
    }
}

/// The reasons of <reasons> that name a dialog over the apps.
pub fn dialogs_of(reasons: &[WaitReason]) -> Vec<WaitReason> {
    reasons
        .iter()
        .filter(|reason| {
            matches!(
                reason,
                WaitReason::SystemAlert { .. } | WaitReason::LoginWindowDialog { .. }
            )
        })
        .cloned()
        .collect()
}

/// A notification for the person's Mac.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub text: String,
}

/// The title of the stack question for the dialog on host <host>, which also
/// finds it again.
fn question_title(host: &str) -> String {
    format!("A system dialog covers the apps on {}", place(host))
}

/// What a dialog on a host keeps waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Waiting<'a> {
    /// The steps of these app builds, which the host holds.
    Builds(Vec<&'a HeldBuild>),
    /// This many actions that ask for a display, in NativeLink's queue.
    Queued(usize),
}

impl Waiting<'_> {
    fn is_empty(&self) -> bool {
        match self {
            Waiting::Builds(builds) => builds.is_empty(),
            Waiting::Queued(count) => *count == 0,
        }
    }

    /// The held builds, whose items wait on the question.
    fn builds(&self) -> &[&HeldBuild] {
        match self {
            Waiting::Builds(builds) => builds,
            Waiting::Queued(_) => &[],
        }
    }

    /// `the mac app build of bae in side-3, step test`, or `2 actions that
    /// ask for a display, in NativeLink's queue`.
    fn words(&self) -> String {
        match self {
            Waiting::Builds(builds) => builds
                .iter()
                .map(|build| build.words())
                .collect::<Vec<_>>()
                .join("; "),
            Waiting::Queued(count) => format!(
                "{} that {} for a display, in NativeLink's queue",
                crate::text::counted(*count, "action", "actions"),
                if *count == 1 { "asks" } else { "ask" }
            ),
        }
    }
}

fn notice_for(host: &str, dialogs: &[WaitReason], waiting: &Waiting) -> Notice {
    Notice {
        title: format!("Dialog on {} holds builds", place(host)),
        text: format!(
            "On {}, {}. Waiting: {}.",
            place(host),
            WaitReason::join_words(dialogs),
            waiting.words()
        ),
    }
}

fn details_for(host: &str, dialogs: &[WaitReason], waiting: &Waiting) -> String {
    let holds = match waiting {
        Waiting::Builds(_) => format!(
            "builds holds these steps until the dialog ends: {}",
            waiting.words()
        ),
        Waiting::Queued(_) => format!(
            "Its display worker takes no action until the dialog ends, and {} wait for a Mac that can show windows",
            waiting.words()
        ),
    };
    format!(
        "On {}, {}. {holds}. Answer or close the dialog at that Mac. builds closes this question itself when the dialog ends.",
        place(host),
        WaitReason::join_words(dialogs),
    )
}

/// The file of the times builds last notified the person of each host's
/// dialog.
fn notices_file(home: &Path) -> PathBuf {
    home.join("Library/Caches/builds/host-dialog-notices.json")
}

/// When builds last notified of a dialog on a host, seconds since 1970.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Notified {
    host: String,
    at: i64,
}

/// The open items of <lists> that run in a worktree of one of <builds>, and
/// do not wait on question <question> yet.
fn waiting_items(lists: &Lists, builds: &[&HeldBuild], question: Option<Id>) -> Vec<Id> {
    let worktrees: BTreeSet<&str> = builds
        .iter()
        .filter_map(|build| build.worktree.as_deref())
        .collect();
    lists
        .items
        .iter()
        .filter(|item| {
            item.backlog.is_none()
                && item
                    .running
                    .iter()
                    .any(|run| worktrees.contains(run.worktree.as_str()))
                && !question.is_some_and(|id| item.waits.contains(&Wait::Question(id)))
        })
        .map(|item| item.id)
        .collect()
}

/// <store>'s lists in <loaded>, or why there are none.
fn lists_of<'a>(loaded: &'a [store::Loaded], store: &Store) -> Result<&'a Lists> {
    store::project_lists(loaded, &store.project).map_err(fail::Fail::Message)
}

/// Puts the question for the dialog of <host> on <store>'s stack, and makes
/// each item there that runs for a held build of <waiting> wait on it;
/// changes the details of the question that is there. The question blocks
/// nothing when no such item exists.
fn ask_in(
    store: &Store,
    host: &str,
    dialogs: &[WaitReason],
    waiting: &Waiting,
    stamp: &Stamp,
    names_every_build: bool,
) -> Result<()> {
    store.write(stamp, &format!("dialog on {host}"), |db| {
        let lists = store::read(db)?;
        let details = details_for(host, dialogs, waiting);
        let existing = lists.open_your_step(&question_title(host));
        let items = waiting_items(&lists, waiting.builds(), existing);
        let id = match existing {
            Some(id) => {
                if names_every_build {
                    question::edit(db, id, None, Some(details), None, None)?;
                }
                id
            }
            None => question::ask(
                db,
                NewQuestion {
                    title: question_title(host),
                    details,
                    kind: QuestionKind::YourStep,
                    effect: Effect::SlowsAgents,
                    blocks_nothing: items.is_empty().then(|| match waiting {
                        Waiting::Builds(_) => "no running item is for a held build".to_string(),
                        Waiting::Queued(_) => {
                            "the queue does not say which item's actions wait".to_string()
                        }
                    }),
                    first: Some(match waiting {
                        Waiting::Builds(_) => {
                            "builds holds steps on the whole host until the dialog ends".to_string()
                        }
                        Waiting::Queued(_) => {
                            "the Mac takes no action that shows windows until the dialog ends"
                                .to_string()
                        }
                    }),
                    plan: None,
                    origin: None,
                },
                stamp,
            )?,
        };
        for item in items {
            add_wait(db, item, Wait::Question(id))?;
            question::clear_blocks_nothing(db, id)?;
        }
        Ok(())
    })
}

/// Ends the wait of the item that runs for <build> on the question for the
/// dialog of its host, once the build leaves that host, so that the item
/// does not wait on a dialog that holds none of its steps. The question
/// stays while the dialog does.
pub fn release(places: &Places, build: &HeldBuild, now: i64) -> Result<()> {
    let Some(worktree) = build.worktree.as_deref() else {
        return Ok(());
    };
    let stamp = Stamp {
        at: now,
        by: BY.to_string(),
    };
    for store in store::stores_holding_any(places, &[build.repo.as_str()])? {
        store.write(
            &stamp,
            &format!("{} left dialog on {}", worktree, build.host),
            |db| {
                let lists = store::read(db)?;
                let Some(question) = lists.open_your_step(&question_title(&build.host)) else {
                    return Ok(());
                };
                for item in &lists.items {
                    if item.running.iter().any(|run| run.worktree == worktree)
                        && item.waits.contains(&Wait::Question(question))
                    {
                        crate::lists::item::remove_wait(db, item.id, &Wait::Question(question))?;
                    }
                }
                let lists = store::read(db)?;
                if !lists
                    .items
                    .iter()
                    .any(|item| item.waits.contains(&Wait::Question(question)))
                {
                    question::edit(
                        db,
                        question,
                        None,
                        Some(format!(
                            "A dialog covers the apps of {}. The build that waited for it left for another host. Answer or close the dialog at that Mac. builds closes this question itself when the dialog ends, and names each build that holds a step there again.",
                            place(&build.host)
                        )),
                        None,
                        Some("no running item is for a held build".to_string()),
                    )?;
                }
                Ok(())
            },
        )?;
    }
    Ok(())
}

/// Closes the question for the dialog of <host> on <store>'s stack, with
/// the time the dialog ended, when it is open.
fn end_in(store: &Store, host: &str, stamp: &Stamp) -> Result<()> {
    question::close_your_step(
        store,
        &question_title(host),
        &format!("dialog ended on {host}"),
        &|| {
            format!(
                "the dialog on {} ended at {}",
                place(host),
                crate::text::local_second(stamp.at)
            )
        },
        stamp,
    )
}

/// The work that a reading of the dialogs knows waits for them.
#[derive(Clone, Copy)]
pub enum Held<'a> {
    /// Every held step, as health shows them.
    Every(&'a [HeldBuild]),
    /// A build's own step, which its own process knows of.
    Own(&'a HeldBuild),
    /// This many actions that ask for a display, in NativeLink's queue: a
    /// dialog on any Mac keeps its display worker from taking them.
    Queued(usize),
}

/// Brings the stack and the person's notifications up to date with what
/// <observed> shows of each host's dialogs, given the work <held> that waits
/// for them, at <now>.
///
/// - A host with a dialog and a held build: its question is on the stack,
///   with each held build's item waiting on it, and the person gets a
///   notification through <notify> when they got none for the dialog in the
///   last `REPEAT_SECONDS` seconds. The question goes on the stack of each
///   project that has a repo of a held build.
/// - A host with a dialog while actions that ask for a display wait in the
///   queue (`Held::Queued`): the same, on the stack of each project, with no
///   item waiting on it, since the queue does not say whose actions they
///   are.
/// - A host with no dialog: its question closes and its notification record
///   goes.
///
/// A reading that knows only one build's own step (`Held::Own`) leaves the
/// details of a question that is there as they are: they name every held
/// build, which only a reading of every step knows.
///
/// A host that <observed> does not name stays as it is. <loaded> holds each
/// store's lists as read after <held>: a store whose lists already say what
/// the dialogs say is not written. Calls are safe to repeat and to run in two
/// processes at once: each write finds the question by its title.
pub fn reconcile(
    places: &Places,
    loaded: &[store::Loaded],
    observed: &[Observation],
    held: Held,
    now: i64,
    notify: &dyn Fn(&Notice) -> Result<()>,
) -> Result<()> {
    let (held, queued, names_every_build) = match held {
        Held::Every(every) => (every, None, true),
        Held::Own(own) => (std::slice::from_ref(own), None, false),
        Held::Queued(count) => (&[][..], Some(count), true),
    };
    let stamp = Stamp {
        at: now,
        by: BY.to_string(),
    };
    let stores = store::stores(places)?;
    let file = notices_file(&places.home);
    let mut notified: Vec<Notified> = crate::readings_file::read(&file)?;
    let before = notified.clone();
    for seen in observed {
        let waiting = match queued {
            Some(count) => Waiting::Queued(count),
            None => Waiting::Builds(held.iter().filter(|b| b.host == seen.host).collect()),
        };
        if seen.dialogs.is_empty() {
            for store in &stores {
                if lists_of(loaded, store)?
                    .open_your_step(&question_title(&seen.host))
                    .is_some()
                {
                    end_in(store, &seen.host, &stamp)?;
                }
            }
            notified.retain(|n| n.host != seen.host);
            continue;
        }
        if waiting.is_empty() {
            continue;
        }
        let asked = match &waiting {
            Waiting::Builds(builds) => store::stores_holding_any(
                places,
                &builds
                    .iter()
                    .map(|build| build.repo.as_str())
                    .collect::<Vec<_>>(),
            )?,
            Waiting::Queued(_) => stores.clone(),
        };
        for store in asked {
            let lists = lists_of(loaded, &store)?;
            let existing = lists.open_your_step(&question_title(&seen.host));
            let said = existing
                .and_then(|id| lists.question(id))
                .is_some_and(|question| {
                    !names_every_build
                        || question.details == details_for(&seen.host, &seen.dialogs, &waiting)
                });
            if !said || !waiting_items(lists, waiting.builds(), existing).is_empty() {
                ask_in(
                    &store,
                    &seen.host,
                    &seen.dialogs,
                    &waiting,
                    &stamp,
                    names_every_build,
                )?;
            }
        }
        let due = notified
            .iter()
            .find(|n| n.host == seen.host)
            .is_none_or(|n| now - n.at >= REPEAT_SECONDS);
        if due {
            notify(&notice_for(&seen.host, &seen.dialogs, &waiting))?;
            notified.retain(|n| n.host != seen.host);
            notified.push(Notified {
                host: seen.host.clone(),
                at: now,
            });
        }
    }
    if notified != before {
        crate::readings_file::write(&file, &notified)?;
    }
    Ok(())
}

/// The steps of the apps' builds that run now (app_jobs.rs) that a host
/// holds for a dialog.
pub fn held_in(running: &[crate::app_jobs::Running]) -> Vec<HeldBuild> {
    running
        .iter()
        .filter_map(|build| {
            let step = build.step.as_ref()?;
            let wait = step.waits.as_ref()?;
            (!dialogs_of(&wait.reasons).is_empty()).then(|| HeldBuild {
                host: wait.host.clone(),
                repo: build.repo.clone(),
                lane: build.lane.word().to_string(),
                tree: build.tree.clone(),
                step: step.name.clone(),
                worktree: build.worktree.clone(),
            })
        })
        .collect()
}

/// What each host of <scans> shows of dialogs; a host whose scan failed, and
/// one that is no Mac, show nothing, and builds leaves their records as they
/// are.
pub fn observations_of(
    scans: &[(
        crate::host::Host,
        std::result::Result<crate::host_scan::Scan, String>,
    )],
) -> Vec<Observation> {
    scans
        .iter()
        .filter_map(|(host, scan)| match &scan.as_ref().ok()?.display {
            Ok(Some(display)) => Some(Observation::of(
                &host.name,
                &display.reasons(crate::host_display::Windows::default()),
            )),
            _ => None,
        })
        .collect()
}

/// Posts <notice> on this Mac with a sound.
pub fn post(system: &crate::system::System, notice: &Notice) -> Result<()> {
    use crate::fail::Context;
    let output = system
        .command(crate::system::Program::Osascript)?
        .args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title (item 2 of argv) sound name \"Basso\"",
            "-e",
            "end run",
        ])
        .arg(&notice.text)
        .arg(&notice.title)
        .output()
        .context(|| "running osascript".to_string())?;
    if !output.status.success() {
        crate::fail!(
            "posting a notification: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "host_dialog_tests.rs"]
mod tests;
