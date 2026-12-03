//! `builds pause` and `builds resume`: while builds is paused, no new job
//! starts on any host and nothing that asks for one fails. A job that asks
//! for cores waits before it books them (reservations.rs), and `builds agent
//! run` and `builds agent resume` refuse (agent_command.rs), so a session
//! that can act on the refusal starts no agent. A running job finishes.
//!
//! The pause is one record, the file `paused` in the core ledger's folder,
//! so a waiting job's watch of the folder sees a pause begin and end: its
//! line holds who paused builds, when and why.

use std::path::PathBuf;

use crate::fail;
use crate::fail::Result;
use crate::places::Places;

/// A pause of builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pause {
    pub by: String,
    /// When it began, in seconds since 1970.
    pub since: i64,
    pub why: String,
}

impl Pause {
    /// The line that says builds is paused: "builds is paused by WHO since
    /// WHEN: WHY".
    pub fn line(&self) -> String {
        format!(
            "builds is paused by {} since {}: {}",
            self.by,
            crate::text::local_minute(self.since),
            self.why
        )
    }
}

fn file_of(places: &Places) -> PathBuf {
    crate::reservations::dir_of(places).join("paused")
}

/// The pause now, or None when builds runs.
pub fn read(places: &Places) -> Result<Option<Pause>> {
    let file = file_of(places);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if crate::fail::gone(&error) => return Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let fields: Vec<&str> = text.trim_end_matches('\n').splitn(3, '\t').collect();
    match fields[..] {
        [by, since, why] => match since.parse() {
            Ok(since) => Ok(Some(Pause {
                by: by.to_string(),
                since,
                why: why.to_string(),
            })),
            Err(_) => fail!("{} is no pause: {text:?}", file.display()),
        },
        _ => fail!("{} is no pause: {text:?}", file.display()),
    }
}

/// Pauses builds as <by> at <now> for <why>. A pause that runs already keeps
/// its beginning and takes the new who and why.
pub fn set(places: &Places, by: &str, why: &str, now: i64) -> Result<Pause> {
    let (_, _lock) = crate::reservations::open(places)?;
    let since = read(places)?.map_or(now, |pause| pause.since);
    let pause = Pause {
        by: crate::reservations::field(by),
        since,
        why: crate::reservations::field(why),
    };
    crate::whole_file::write(
        &file_of(places),
        format!("{}\t{}\t{}\n", pause.by, pause.since, pause.why),
    )?;
    Ok(pause)
}

/// Ends the pause; false when builds was not paused.
pub fn clear(places: &Places) -> Result<bool> {
    let (_, _lock) = crate::reservations::open(places)?;
    let file = file_of(places);
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(error) if crate::fail::gone(&error) => Ok(false),
        Err(error) => fail!("removing {}: {error}", file.display()),
    }
}

/// Fails, naming the pause, when builds is paused: for the commands that
/// refuse to start work rather than wait.
pub fn refuse_while_paused(places: &Places, what: &str) -> Result<()> {
    match read(places)? {
        Some(pause) => fail!("{what} starts no work: {}", pause.line()),
        None => Ok(()),
    }
}

/// `builds pause --why TEXT [--by WHO]`.
pub fn cmd_pause(places: &Places, args: &crate::args::Args, cwd: &std::path::Path) -> Result<()> {
    let by = crate::lists::store::resolve_by(args, cwd)?;
    let pause = set(places, &by, args.require("why")?, crate::app_timing::now())?;
    crate::output::say(pause.line());
    Ok(())
}

/// `builds resume [--by WHO]`.
pub fn cmd_resume(places: &Places, args: &crate::args::Args, cwd: &std::path::Path) -> Result<()> {
    let by = crate::lists::store::resolve_by(args, cwd)?;
    if clear(places)? {
        crate::output::say(format!("builds runs again, resumed by {by}"));
    } else {
        crate::output::say("builds was not paused");
    }
    Ok(())
}

#[cfg(test)]
#[path = "pause_tests.rs"]
mod tests;
