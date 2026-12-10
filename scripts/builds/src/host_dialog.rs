//! What builds does when a system dialog covers the apps of a Mac
//! (host_display.rs `WaitReason::SystemAlert` and `LoginWindowDialog`) while
//! actions that ask for a display wait in NativeLink's queue, since a Mac's
//! display worker takes none while a dialog covers its screen
//! (nativelink_service.rs). It tells the person, loudly, and while the dialog
//! stands it repeats the notification every `REPEAT_SECONDS` seconds, keeps
//! one your-step question first on the stack of each project with the host,
//! the dialog and what waits, and closes the question with the time the
//! dialog ended.
//!
//! `builds fix` (fix.rs, every 5 minutes) reads the dialogs and the
//! scheduler's queue and calls `reconcile`. The stack holds all the state a
//! call needs except when it last notified, which the file
//! `host-dialog-notices.json` in builds' caches folder keeps.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::Result;
use crate::host::place;
use crate::host_display::WaitReason;
use crate::lists::question::{self, NewQuestion};
use crate::lists::store::{self, Store};
use crate::lists::{Effect, Lists, QuestionKind, Stamp};
use crate::places::Places;

/// How long a dialog goes on before the person hears of it again.
pub const REPEAT_SECONDS: i64 = 300;

/// The name on the records this module writes.
const BY: &str = "builds";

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

/// `2 actions that ask for a display, in NativeLink's queue`, for <count>
/// actions.
fn waiting_words(count: usize) -> String {
    format!(
        "{} that {} for a display, in NativeLink's queue",
        crate::text::counted(count, "action", "actions"),
        if count == 1 { "asks" } else { "ask" }
    )
}

fn notice_for(host: &str, dialogs: &[WaitReason], waiting: usize) -> Notice {
    Notice {
        title: format!("Dialog on {} holds builds", place(host)),
        text: format!(
            "On {}, {}. Waiting: {}.",
            place(host),
            WaitReason::join_words(dialogs),
            waiting_words(waiting)
        ),
    }
}

fn details_for(host: &str, dialogs: &[WaitReason], waiting: usize) -> String {
    format!(
        "On {}, {}. Its display worker takes no action until the dialog ends, and {} wait for a Mac that can show windows. Answer or close the dialog at that Mac. builds closes this question itself when the dialog ends.",
        place(host),
        WaitReason::join_words(dialogs),
        waiting_words(waiting)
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

/// <store>'s lists in <loaded>, or why there are none.
fn lists_of<'a>(loaded: &'a [store::Loaded], store: &Store) -> Result<&'a Lists> {
    store::project_lists(loaded, &store.project).map_err(fail::Fail::Message)
}

/// Puts the question for the dialog of <host> on <store>'s stack, or
/// changes the details of the question that is there. The question blocks
/// nothing, since the queue does not say which item's actions wait.
fn ask_in(
    store: &Store,
    host: &str,
    dialogs: &[WaitReason],
    waiting: usize,
    stamp: &Stamp,
) -> Result<()> {
    store.write(stamp, &format!("dialog on {host}"), |db| {
        let lists = store::read(db)?;
        let details = details_for(host, dialogs, waiting);
        match lists.open_your_step(&question_title(host)) {
            Some(id) => question::edit(db, id, None, Some(details), None, None)?,
            None => {
                question::ask(
                    db,
                    NewQuestion {
                        title: question_title(host),
                        details,
                        kind: QuestionKind::YourStep,
                        effect: Effect::SlowsAgents,
                        blocks_nothing: Some(
                            "the queue does not say which item's actions wait".to_string(),
                        ),
                        first: Some(
                            "the Mac takes no action that shows windows until the dialog ends"
                                .to_string(),
                        ),
                        plan: None,
                        origin: None,
                    },
                    stamp,
                )?;
            }
        }
        Ok(())
    })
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

/// Brings the stack and the person's notifications up to date with what
/// <observed> shows of each host's dialogs, while <waiting> actions that ask
/// for a display wait in NativeLink's queue, at <now>.
///
/// - A host with a dialog while such actions wait: its question is on the
///   stack of each project, and the person gets a notification through
///   <notify> when they got none for the dialog in the last `REPEAT_SECONDS`
///   seconds.
/// - A host with no dialog: its question closes and its notification record
///   goes.
///
/// A host that <observed> does not name stays as it is. <loaded> holds each
/// store's lists as read before the call: a store whose lists already say
/// what the dialogs say is not written. Calls are safe to repeat and to run
/// in two processes at once: each write finds the question by its title.
pub fn reconcile(
    places: &Places,
    loaded: &[store::Loaded],
    observed: &[Observation],
    waiting: usize,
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
        if waiting == 0 {
            continue;
        }
        let details = details_for(&seen.host, &seen.dialogs, waiting);
        for store in &stores {
            let lists = lists_of(loaded, store)?;
            let said = lists
                .open_your_step(&question_title(&seen.host))
                .and_then(|id| lists.question(id))
                .is_some_and(|question| question.details == details);
            if !said {
                ask_in(store, &seen.host, &seen.dialogs, waiting, &stamp)?;
            }
        }
        let due = notified
            .iter()
            .find(|n| n.host == seen.host)
            .is_none_or(|n| now - n.at >= REPEAT_SECONDS);
        if due {
            notify(&notice_for(&seen.host, &seen.dialogs, waiting))?;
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
