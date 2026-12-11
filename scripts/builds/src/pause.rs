//! `builds pause` and `builds resume`: while builds is paused, no new Bazel
//! build or `builds simulator run` starts, except the person's, and nothing
//! that asks for one fails: it waits (`wait_while_paused_here`). `builds
//! agent run` and `builds agent resume` refuse (agent_command.rs), so a
//! session that can act on the refusal starts no agent. A running build
//! finishes.
//!
//! The pause is one record, the file `Places::pause_file`: its line holds who
//! paused builds, when and why.

use std::time::{Duration, Instant};

use crate::clock::Moment;
use crate::fail;
use crate::fail::{Context, Result};
use crate::lock_wake::Change;
use crate::places::Places;

/// How often a paused wait says again that builds is paused.
const PAUSE_SAY: Duration = Duration::from_secs(60);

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
    crate::flock::lock_creating(&places.pause_file().with_extension("lock"), libc::LOCK_EX)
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

/// What a paused wait reads the time from and sleeps on; tests give a fake
/// one.
pub trait Waiter {
    fn now(&mut self) -> Duration;
    /// Returns once the pause's record may have changed, and no later than
    /// <at_most> from now.
    fn until_changed(&mut self, at_most: Duration) -> Result<()>;
}

/// Waits for a change in the pause file's folder, by the clock that counts
/// through sleep (clock.rs).
struct Watched {
    start: Moment,
    change: Change,
}

impl Waiter for Watched {
    fn now(&mut self) -> Duration {
        self.start.elapsed()
    }

    fn until_changed(&mut self, at_most: Duration) -> Result<()> {
        self.change
            .wait(&[], "to end the pause", Some(Instant::now() + at_most))
    }
}

/// Waits while <read> says builds is paused, reading again after each of
/// <waiter>'s waits, and gives <say> the pause's line when the wait starts and
/// once a minute after. A pause that cannot be read keeps the wait going and
/// is said in the same way. The wait never times out: it ends when the pause
/// does, and fails only when <waiter> does.
pub fn wait_while_paused(
    read: &mut dyn FnMut() -> Result<Option<Pause>>,
    waiter: &mut dyn Waiter,
    say: &mut dyn FnMut(String),
) -> Result<()> {
    let mut said: Option<Duration> = None;
    loop {
        let line = match read() {
            Ok(None) => return Ok(()),
            Ok(Some(pause)) => format!("{}; this build starts when it ends", pause.line()),
            Err(why) => format!(
                "builds cannot read whether it is paused ({}); this build starts once it can",
                why.text()
            ),
        };
        let now = waiter.now();
        let at = match said {
            Some(at) if now.saturating_sub(at) < PAUSE_SAY => at,
            _ => {
                say(line);
                said = Some(now);
                now
            }
        };
        waiter.until_changed((at + PAUSE_SAY).saturating_sub(now))?;
    }
}

/// `wait_while_paused` on this Mac's pause, saying each line to the caller.
pub fn wait_while_paused_here(places: &Places) -> Result<()> {
    let file = places.pause_file();
    let folder = file.parent().expect("the pause file has a folder");
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    // The watch starts before the first read, so no change after it is missed.
    let mut waiter = Watched {
        start: Moment::now(),
        change: Change::start(folder)?,
    };
    wait_while_paused(&mut || read(places), &mut waiter, &mut |line| {
        crate::output::note(line)
    })
}

/// `builds pause --why TEXT [--by WHO]`.
pub fn cmd_pause(places: &Places, args: &crate::args::Args, cwd: &std::path::Path) -> Result<()> {
    let by = crate::lists::store::resolve_by(args, cwd)?;
    let pause = set(places, &by, args.require("why")?, crate::clock::now())?;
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
