//! `builds pause` and `builds resume`: while builds is paused, no new Bazel
//! build or `builds simulator run` starts, except the person's, and nothing
//! that asks for one fails: it waits (bazel.rs `wait_while_paused`). `builds
//! agent run` and `builds agent resume` refuse (agent_command.rs), so a
//! session that can act on the refusal starts no agent. A running build
//! finishes.
//!
//! The pause is one record, the file `Places::pause_file`: its line holds who
//! paused builds, when and why.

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

/// <text> as one field of the pause's line, which tabs separate.
fn field(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// The lock that `set` and `clear` hold, so that neither writes over the
/// record the other just read.
fn lock(places: &Places) -> Result<std::fs::File> {
    let path = places.pause_file().with_extension("lock");
    let file = crate::flock::open_creating(&path)?;
    crate::flock::lock(&file, libc::LOCK_EX, &path)?;
    Ok(file)
}

/// The pause now, or None when builds runs.
pub fn read(places: &Places) -> Result<Option<Pause>> {
    let file = places.pause_file();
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
    let _lock = lock(places)?;
    let since = read(places)?.map_or(now, |pause| pause.since);
    let pause = Pause {
        by: field(by),
        since,
        why: field(why),
    };
    crate::whole_file::write(
        &places.pause_file(),
        format!("{}\t{}\t{}\n", pause.by, pause.since, pause.why),
    )?;
    Ok(pause)
}

/// Ends the pause; false when builds was not paused.
pub fn clear(places: &Places) -> Result<bool> {
    let _lock = lock(places)?;
    let file = places.pause_file();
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
