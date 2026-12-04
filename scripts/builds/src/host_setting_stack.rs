//! The stack's your-step question for each setting that UI tests need and a
//! host lacks (ui_test_settings.rs). The reading that makes health's line
//! for the setting calls `reconcile`: each missing setting has one open
//! question first on the stack of every project, naming the host and the
//! command that turns the setting on, and the question closes once a reading
//! shows the setting on.

use crate::fail::Result;
use crate::host::place;
use crate::host_installed::HostInstalled;
use crate::lists::question::{self, NewQuestion};
use crate::lists::record::close;
use crate::lists::store::{self, Store};
use crate::lists::{Effect, How, Id, Lists, QuestionKind, Stamp};
use crate::places::Places;
use crate::ui_test_settings::Setting;

/// The name on the records this module writes.
const BY: &str = "builds";

/// The title of the question for <setting> on host <host> for <user>, which
/// also finds it again.
fn title(host: &str, setting: Setting, user: &str) -> String {
    let place = place(host);
    let mut chars = place.chars();
    let start: String = chars
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    format!("{start}{} lacks {}", chars.as_str(), setting.what(user))
}

fn details(host: &str, setting: Setting, user: &str) -> String {
    let place = place(host);
    format!(
        "XCTest asks for a password on the screen of {place}, or times out turning on automation mode, so UI tests there run nothing and a mac app build that reaches them waits on the prompt. Run `{}` on {place}, or run `builds host setup {host}` from a terminal there. builds closes this question when its next reading of {place} shows the setting on.",
        setting.command(user)
    )
}

/// The open your-step question of <lists> titled <title>.
fn open_question(lists: &Lists, title: &str) -> Option<Id> {
    lists
        .questions
        .iter()
        .find(|question| question.kind == QuestionKind::YourStep && question.title == title)
        .map(|question| question.id)
}

/// Asks the question for <setting> on <store>'s stack when it is not open
/// there.
fn ask_in(store: &Store, host: &str, setting: Setting, user: &str, stamp: &Stamp) -> Result<()> {
    let title = title(host, setting, user);
    if open_question(&store::read(&*store.open_existing()?)?, &title).is_some() {
        return Ok(());
    }
    store.write(stamp, &format!("{} on {host}", setting.key()), |db| {
        if open_question(&store::read(db)?, &title).is_some() {
            return Ok(());
        }
        question::ask(
            db,
            NewQuestion {
                title: title.clone(),
                details: details(host, setting, user),
                kind: QuestionKind::YourStep,
                effect: Effect::SlowsAgents,
                blocks_nothing: Some(
                    "UI tests on the host hang or run nothing until the setting is on, whichever item runs them".to_string(),
                ),
                first: Some(
                    "a missing setting made mac app builds hang on a prompt for hours".to_string(),
                ),
                plan: None,
                origin: None,
            },
            stamp,
        )?;
        Ok(())
    })
}

/// Closes the question for <setting> on <store>'s stack when it is open. A
/// store with no such question is read and not written, so that every health
/// reading takes no write lock there.
fn end_in(store: &Store, host: &str, setting: Setting, user: &str, stamp: &Stamp) -> Result<()> {
    let title = title(host, setting, user);
    if open_question(&store::read(&*store.open_existing()?)?, &title).is_none() {
        return Ok(());
    }
    store.write(stamp, &format!("{} on {host}", setting.key()), |db| {
        if let Some(id) = open_question(&store::read(db)?, &title) {
            close(
                db,
                id,
                How::Done(format!(
                    "a reading of {} at {} shows the setting on",
                    place(host),
                    crate::text::local_second(stamp.at)
                )),
                stamp,
            )?;
        }
        Ok(())
    })
}

/// Brings the stacks of <stores> up to date with <reads>: each setting a
/// Mac lacks has its question, and each setting a Mac has on has none. A host
/// whose reading failed, and a host that is no Mac, stay as they are. Calls
/// are safe to repeat and to run in two processes at once, since each write
/// finds the question by its title.
pub fn reconcile_in(stores: &[Store], reads: &[HostInstalled], now: i64) -> Result<()> {
    let stamp = Stamp {
        at: now,
        by: BY.to_string(),
    };
    for read in reads {
        let Some(mac) = read.read.as_ref().ok().and_then(|read| read.mac.as_ref()) else {
            continue;
        };
        let settings = &mac.ui_tests;
        for setting in Setting::ALL {
            for store in stores {
                if settings.missing.contains(&setting) {
                    ask_in(store, &read.host, setting, &settings.user, &stamp)?;
                } else {
                    end_in(store, &read.host, setting, &settings.user, &stamp)?;
                }
            }
        }
    }
    Ok(())
}

/// `reconcile_in` for every project's stack.
pub fn reconcile(places: &Places, reads: &[HostInstalled], now: i64) -> Result<()> {
    reconcile_in(&store::stores(places)?, reads, now)
}

#[cfg(test)]
#[path = "host_setting_stack_tests.rs"]
mod tests;
