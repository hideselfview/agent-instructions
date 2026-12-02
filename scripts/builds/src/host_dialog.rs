//! What builds does when a system dialog covers the apps of a host that
//! holds a step (host_display.rs `WaitReason::SystemAlert` and
//! `LoginWindowDialog`): within a minute it tells the person, loudly, and
//! while the dialog stands it repeats the notification every
//! `REPEAT_SECONDS` seconds, keeps one your-step question first on the
//! stack with the host, the dialog and each held build, makes each held
//! build's item wait on it, and closes the question with the time the dialog
//! ended.
//!
//! Whatever process reads the dialog first calls `reconcile`: the build whose
//! step the dialog holds (`Held::take_window`, once a minute) and the
//! dashboard's daemon (daemon/model.rs, with each reading of the hosts). The
//! stack holds all the state a call needs except when it last notified,
//! which the file `host-dialog-notices.json` in builds' caches folder keeps.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail::Result;
use crate::host::place;
use crate::host_display::WaitReason;
use crate::lists::item::add_wait;
use crate::lists::question::{self, NewQuestion};
use crate::lists::record::close;
use crate::lists::store::{self, Store};
use crate::lists::{Effect, How, Id, Lists, QuestionKind, Stamp, Wait};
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
    /// The lane's word (`mac`).
    pub lane: String,
    /// The app checkout (side-N) that runs the build.
    pub checkout: String,
    pub step: String,
    /// The worktree the build is for, whose running item waits on the
    /// question; None when builds does not know it.
    pub worktree: Option<String>,
}

impl HeldBuild {
    /// `the mac app build of bae on checkout side-3, step test`.
    fn words(&self) -> String {
        format!(
            "the {} app build of {} on checkout {}, step {}",
            self.lane, self.repo, self.checkout, self.step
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

fn dialog_words(dialogs: &[WaitReason]) -> String {
    dialogs
        .iter()
        .map(WaitReason::words)
        .collect::<Vec<_>>()
        .join(", and ")
}

fn builds_words(builds: &[&HeldBuild]) -> String {
    builds
        .iter()
        .map(|build| build.words())
        .collect::<Vec<_>>()
        .join("; ")
}

fn notice_for(host: &str, dialogs: &[WaitReason], builds: &[&HeldBuild]) -> Notice {
    Notice {
        title: format!("Dialog on {} holds builds", place(host)),
        text: format!(
            "On {}, {}. Waiting: {}.",
            place(host),
            dialog_words(dialogs),
            builds_words(builds)
        ),
    }
}

fn details_for(host: &str, dialogs: &[WaitReason], builds: &[&HeldBuild]) -> String {
    format!(
        "On {}, {}. builds holds these steps until the dialog ends: {}. Answer or close the dialog at that Mac. builds closes this question itself when the dialog ends.",
        place(host),
        dialog_words(dialogs),
        builds_words(builds)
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

/// The open your-step question of <lists> that names the dialog of <host>.
fn open_question(lists: &Lists, host: &str) -> Option<Id> {
    let title = question_title(host);
    lists
        .questions
        .iter()
        .find(|question| question.kind == QuestionKind::YourStep && question.title == title)
        .map(|question| question.id)
}

/// Puts the question for the dialog of <host> on <store>'s stack when
/// <builds> have items there, and makes each such item wait on it; changes
/// the details of the question that is there. Returns whether the stack
/// has the question after the write.
fn ask_in(
    store: &Store,
    host: &str,
    dialogs: &[WaitReason],
    builds: &[&HeldBuild],
    when_no_item_waits: bool,
    stamp: &Stamp,
) -> Result<bool> {
    store.write(stamp, &format!("dialog on {host}"), |db| {
        let lists = store::read(db)?;
        let details = details_for(host, dialogs, builds);
        let existing = open_question(&lists, host);
        let items = waiting_items(&lists, builds, existing);
        let id = match existing {
            Some(id) => {
                question::edit(db, id, None, Some(details), None, None)?;
                id
            }
            None if items.is_empty() && !when_no_item_waits => return Ok(false),
            None => question::ask(
                db,
                NewQuestion {
                    title: question_title(host),
                    details,
                    kind: QuestionKind::YourStep,
                    effect: Effect::SlowsAgents,
                    blocks_nothing: items
                        .is_empty()
                        .then(|| "no running item is for a held build".to_string()),
                    first: Some(
                        "builds holds steps on the whole host until the dialog ends".to_string(),
                    ),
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
        Ok(true)
    })
}

/// Closes the question for the dialog of <host> on <store>'s stack, with
/// the time the dialog ended, when it is open.
fn end_in(store: &Store, host: &str, stamp: &Stamp) -> Result<()> {
    store.write(stamp, &format!("dialog ended on {host}"), |db| {
        if let Some(id) = open_question(&store::read(db)?, host) {
            close(
                db,
                id,
                How::Done(format!(
                    "the dialog on {} ended at {}",
                    place(host),
                    crate::text::local_second(stamp.at)
                )),
                stamp,
            )?;
        }
        Ok(())
    })
}

/// Brings the stack and the person's notifications up to date with what
/// <observed> shows of each host's dialogs, given the steps <held> that
/// hosts hold, at <now>.
///
/// - A host with a dialog and a held build: its question is on the stack,
///   with each held build's item waiting on it, and the person gets a
///   notification through <notify> when they got none for the dialog in the
///   last `REPEAT_SECONDS` seconds. The question goes on the first store
///   that has an item of a held build, and on the first store when none has.
/// - A host with no dialog: its question closes and its notification record
///   goes.
///
/// A host that <observed> does not name stays as it is. Calls are safe to
/// repeat and to run in two processes at once: each write finds the question
/// by its title.
pub fn reconcile(
    places: &Places,
    observed: &[Observation],
    held: &[HeldBuild],
    now: i64,
    notify: &dyn Fn(&Notice) -> Result<()>,
) -> Result<()> {
    let stamp = Stamp {
        at: now,
        by: BY.to_string(),
    };
    let stores = store::stores(places)?;
    let file = notices_file(&places.home);
    let mut notified: Vec<Notified> = crate::readings_file::read(&file)?;
    let before = notified.clone();
    for seen in observed {
        let builds: Vec<&HeldBuild> = held.iter().filter(|b| b.host == seen.host).collect();
        if seen.dialogs.is_empty() {
            for store in &stores {
                end_in(store, &seen.host, &stamp)?;
            }
            notified.retain(|n| n.host != seen.host);
            continue;
        }
        if builds.is_empty() {
            continue;
        }
        let mut asked = false;
        for store in &stores {
            asked |= ask_in(store, &seen.host, &seen.dialogs, &builds, false, &stamp)?;
        }
        if !asked && let Some(first) = stores.first() {
            ask_in(first, &seen.host, &seen.dialogs, &builds, true, &stamp)?;
        }
        let due = notified
            .iter()
            .find(|n| n.host == seen.host)
            .is_none_or(|n| now - n.at >= REPEAT_SECONDS);
        if due {
            notify(&notice_for(&seen.host, &seen.dialogs, &builds))?;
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

/// The steps that health's locks show a host holds for a dialog, each with
/// the worktree of the build that runs it, found by the checkout the build
/// started from.
pub fn held_in(health: &crate::health::Health) -> Vec<HeldBuild> {
    health
        .locks
        .iter()
        .filter_map(|lock| {
            let holder = lock.holder.as_ref()?;
            let step = holder.run.as_ref()?.step.as_ref()?;
            let wait = step.waits.as_ref()?;
            if dialogs_of(&wait.reasons).is_empty() {
                return None;
            }
            Some(HeldBuild {
                host: wait.host.clone(),
                repo: lock.repo.clone(),
                lane: lock.lane.word().to_string(),
                checkout: lock.checkout.clone(),
                step: step.name.clone(),
                worktree: holder.started_from.as_deref().and_then(|from| {
                    health
                        .worktrees
                        .iter()
                        .find(|tree| tree.checkout == from)
                        .map(|tree| tree.path.clone())
                }),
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
            Ok(Some(display)) => Some(Observation::of(&host.name, &display.reasons(false))),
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
