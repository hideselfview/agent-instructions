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
use crate::lists::store::{self, Store};
use crate::lists::{Effect, QuestionKind, Stamp};
use crate::places::Places;
use crate::ui_test_settings::Setting;

/// The name on the records this module writes.
const BY: &str = "builds";

/// The title of the question for <setting> on host <host> for <user>, which
/// also finds it again.
fn title(host: &str, setting: Setting, user: &str) -> String {
    format!(
        "{} lacks {}",
        crate::ui_test_settings::capitalized(&place(host)),
        setting.what(user)
    )
}

fn details(host: &str, setting: Setting, user: &str) -> String {
    let place = place(host);
    format!(
        "XCTest asks for a password on the screen of {place}, or times out turning on automation mode, so UI tests there run nothing and a mac app build that reaches them waits on the prompt. Run `{}` on {place}, or run `builds host setup {host}` from a terminal there. builds closes this question when its next reading of {place} shows the setting on.",
        setting.command(user)
    )
}

/// One question to ask: <setting> is off on <host> for <user>.
struct Missing<'a> {
    host: &'a str,
    setting: Setting,
    user: &'a str,
}

/// Asks each of <missing> that is not open on <store>'s stack, in one write.
fn ask_in(store: &Store, missing: &[Missing], stamp: &Stamp) -> Result<()> {
    store.write(stamp, "UI test settings that are off", |db| {
        let lists = store::read(db)?;
        for one in missing {
            let title = title(one.host, one.setting, one.user);
            if lists.open_your_step(&title).is_some() {
                continue;
            }
            question::ask(
                db,
                NewQuestion {
                    title,
                    details: details(one.host, one.setting, one.user),
                    kind: QuestionKind::YourStep,
                    effect: Effect::SlowsAgents,
                    blocks_nothing: Some(
                        "UI tests on the host hang or run nothing until the setting is on, whichever item runs them".to_string(),
                    ),
                    first: Some(
                        "a missing setting makes a mac app build hang on a prompt on the host's screen".to_string(),
                    ),
                    plan: None,
                    origin: None,
                },
                stamp,
            )?;
        }
        Ok(())
    })
}

/// Brings the stacks of <stores> up to date with <reads>: each setting a
/// Mac lacks has its question, and each setting a Mac has on has none. A host
/// whose reading failed, and a host that is no Mac, stay as they are. Each
/// store is read once; a store that fails does not stop the others, and the
/// error names each store that failed. Calls are safe to repeat and to run in
/// two processes at once, since each write finds the question by its title.
pub fn reconcile_in(stores: &[Store], reads: &[HostInstalled], now: i64) -> Result<()> {
    let stamp = Stamp {
        at: now,
        by: BY.to_string(),
    };
    let mut readings = Vec::new();
    for read in reads {
        if let Some(mac) = read.read.as_ref().ok().and_then(|read| read.mac.as_ref()) {
            readings.push((read.host.as_str(), &mac.ui_tests));
        }
    }
    let mut failed = Vec::new();
    for store in stores {
        let each = || -> Result<()> {
            let lists = store::read(&*store.open_existing()?)?;
            let mut asks = Vec::new();
            for (host, settings) in &readings {
                for setting in Setting::ALL {
                    let title = title(host, setting, &settings.user);
                    if settings.missing.contains(&setting) {
                        if lists.open_your_step(&title).is_none() {
                            asks.push(Missing {
                                host,
                                setting,
                                user: &settings.user,
                            });
                        }
                    } else if lists.open_your_step(&title).is_some() {
                        question::close_your_step(
                            store,
                            &title,
                            &format!("{} on {host}", setting.key()),
                            &|| {
                                format!(
                                    "a reading of {} at {} shows the setting on",
                                    place(host),
                                    crate::text::local_second(stamp.at)
                                )
                            },
                            &stamp,
                        )?;
                    }
                }
            }
            if asks.is_empty() {
                Ok(())
            } else {
                ask_in(store, &asks, &stamp)
            }
        };
        if let Err(error) = each() {
            failed.push(format!("project {}: {}", store.project, error.text()));
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        crate::fail!("{}", failed.join("; "))
    }
}

/// `reconcile_in` for every project's stack.
pub fn reconcile(places: &Places, reads: &[HostInstalled], now: i64) -> Result<()> {
    reconcile_in(&store::stores(places)?, reads, now)
}

#[cfg(test)]
#[path = "host_setting_stack_tests.rs"]
mod tests;
