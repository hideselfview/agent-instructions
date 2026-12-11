//! The cleanup: the one process on a host that deletes build output from the
//! build volume, and only while the volume is under the floor (floor.rs),
//! besides what nothing references, such as the build roots of gone
//! checkouts, and Bazel's output bases of gone checkouts and free worktrees
//! (bazel_outputs.rs).
//! A capped store's writer deletes too, to make room for what it writes: it
//! deletes the store's least recently used units (store_room.rs).
//! launchd (cleanup_service.rs) runs `builds cleanup` every CLEANUP_HOURS hours and when a command asks it to (`ask`).
//! The cleanup renames each folder it deletes into the trash and removes the
//! trash (evict.rs, trash.rs).
//!
//! Landing and `builds fix` delete nothing. Each Bazel invocation that
//! builds, tests or runs (bazel.rs) asks for a cleanup under the floor
//! (`require_room`) and goes on; under the hard floor, where a build would
//! fail, it fails and says what the service is doing. `builds prune` asks
//! for a cleanup too.
//!
//! At most one cleanup runs on a host at a time: it holds the cleanup lock
//! (places.rs `cleanup_lock`), and the manager starts no second run of a job
//! that runs. A cleanup that finishes records when, how long it took, how
//! many folders it deleted and the free space before and after
//! (`cleanup_record`).

use std::fs::File;
use std::time::Instant;

use crate::cleanup_service::{MANAGER, kickstart};
use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::{Places, Rules};
use crate::prune::Run;
use crate::system::System;
use crate::text::{human, local_minute, minutes_since};
use crate::tool::{Tool, volume_space};

/// What a command says when a cleanup already runs.
pub const BUSY: &str = "a cleanup of the build volume is already running";

/// What one finished cleanup did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Last {
    /// When it finished, in seconds since 1970.
    pub at: i64,
    pub seconds: u64,
    pub folders: usize,
    pub free_before_kib: u64,
    pub free_after_kib: u64,
}

impl Last {
    fn file_text(&self) -> String {
        format!(
            "{} {} {} {} {}\n",
            self.at, self.seconds, self.folders, self.free_before_kib, self.free_after_kib
        )
    }

    fn parse(text: &str) -> Option<Last> {
        let mut words = text.split_whitespace();
        let mut number = || words.next()?.parse::<i64>().ok();
        let last = Last {
            at: number()?,
            seconds: number()? as u64,
            folders: number()? as usize,
            free_before_kib: number()? as u64,
            free_after_kib: number()? as u64,
        };
        words.next().is_none().then_some(last)
    }

    /// `finished 14:02 (5m ago), took 40s, deleted 3 folders, free 18 GB -> 52 GB`
    pub fn text(&self, now: i64) -> String {
        format!(
            "finished {} ({}m ago), took {}s, deleted {}, free {} -> {}",
            local_minute(self.at),
            minutes_since(now, self.at),
            self.seconds,
            crate::text::counted(self.folders, "folder", "folders"),
            human(self.free_before_kib),
            human(self.free_after_kib)
        )
    }
}

/// The last cleanup that finished; None when none has.
pub fn last(places: &Places) -> Result<Option<Last>> {
    let path = places.cleanup_record();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => fail!("reading {}: {error}", path.display()),
    };
    match Last::parse(&text) {
        Some(last) => Ok(Some(last)),
        None => fail!(
            "{} holds {text:?}, not what a cleanup records",
            path.display()
        ),
    }
}

fn record(places: &Places, last: &Last) -> Result<()> {
    crate::whole_file::write(&places.cleanup_record(), last.file_text())
}

/// A running cleanup's hold on the cleanup lock.
pub struct Running {
    _lock: File,
}

fn hold(places: &Places) -> Result<Option<Running>> {
    let dir = places.daemon_dir();
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    Ok(
        crate::flock::try_lock_creating(&places.cleanup_lock(), libc::LOCK_EX)?
            .map(|lock| Running { _lock: lock }),
    )
}

/// The cleanup lock, once no cleanup runs: waits up to <limit> for a running
/// one to end, and fails when it does not.
pub fn hold_when_idle(places: &Places, limit: std::time::Duration) -> Result<Running> {
    let start = std::time::Instant::now();
    loop {
        if let Some(running) = hold(places)? {
            return Ok(running);
        }
        if start.elapsed() >= limit {
            fail!(
                "a cleanup of the build volume still runs {} minutes after builds began to wait for it, so builds cannot load the cleanup service again",
                limit.as_secs() / 60
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Does a cleanup run on this host now?
pub fn is_running(places: &Places) -> Result<bool> {
    crate::flock::is_held(&places.cleanup_lock())
}

/// What happened to a request for a cleanup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    Started,
    AlreadyRunning,
}

/// Asks the service manager to run a cleanup, and returns at once. Starts
/// nothing while a cleanup runs, since that one does what a second would.
/// Fails when the manager has not loaded the job (`builds install` loads it).
pub fn ask(places: &Places, system: &System) -> Result<Asked> {
    if is_running(places)? {
        return Ok(Asked::AlreadyRunning);
    }
    if MANAGER.read_job(system, places.uid)?.is_none() {
        fail!(
            "the cleanup service is not installed under launchd; `builds install` installs it, and `builds host setup <name>` installs it on a host"
        );
    }
    kickstart(system, places.uid)?;
    Ok(Asked::Started)
}

/// What the service is doing and did last, for a message.
pub fn state(places: &Places, system: &System, now: i64) -> String {
    let job = match MANAGER.read_job(system, places.uid) {
        Ok(Some(job)) => format!("the cleanup service (launchd) has {}", job.text()),
        Ok(None) => {
            "the cleanup service is not installed under launchd; `builds install` installs it"
                .to_string()
        }
        Err(error) => format!("the cleanup service's state is unknown: {}", error.text()),
    };
    let last = match last(places) {
        Ok(Some(last)) => format!("its last cleanup {}", last.text(now)),
        Ok(None) => "no cleanup has finished".to_string(),
        Err(error) => error.text(),
    };
    let alone = match left_alone(places) {
        Ok(roots) if roots.is_empty() => String::new(),
        Ok(roots) => format!(
            "; it left the checkouts of {} alone, since the .build-dirs of each one does not read, so the floor retires none of them",
            roots.join(", ")
        ),
        Err(error) => format!("; {}", error.text()),
    };
    let running = match is_running(places) {
        Ok(true) => "; a cleanup runs now".to_string(),
        Ok(false) => String::new(),
        Err(error) => format!("; whether a cleanup runs is unknown: {}", error.text()),
    };
    format!("{job}; {last}{alone}{running}")
}

/// What the check of the volume's free space reads, which the program's
/// entry passes down to each Bazel invocation.
#[derive(Clone, Copy)]
pub struct Room<'a> {
    pub system: &'a System,
    pub rules: &'a Rules,
    /// When the command started, in seconds since 1970.
    pub now: i64,
}

/// What a build does about the volume's free space before it starts: nothing
/// while the volume has the floor free; under the floor, ask the service for
/// a cleanup and go on; under the hard floor, where the build would fail, ask
/// and fail, saying what the service is doing. The build deletes nothing
/// itself.
pub fn require_room(places: &Places, room: Room) -> Result<()> {
    let Room { system, rules, now } = room;
    let free = volume_space(&places.root)?.free_kib;
    let floor = rules.floor_kib;
    if free >= floor {
        return Ok(());
    }
    let asked = ask(places, system);
    let hard = rules.hard_floor_kib;
    if free < hard {
        fail!(
            "the build volume has {} free, under the {} hard floor, so this build stops before it starts. {}. {}",
            human(free),
            human(hard),
            state(places, system, now),
            match asked {
                Ok(Asked::Started) => "builds asked it to run a cleanup".to_string(),
                Ok(Asked::AlreadyRunning) => "a cleanup is running now".to_string(),
                Err(error) => format!("builds could not ask it to run a cleanup: {}", error.text()),
            }
        );
    }
    note(format!(
        "warning: the build volume has {} free, under the {} floor; {}. Builds stop under {}.",
        human(free),
        human(floor),
        match asked {
            Ok(Asked::Started) => "builds asked the cleanup service to run".to_string(),
            Ok(Asked::AlreadyRunning) => "a cleanup is running".to_string(),
            Err(error) => format!(
                "builds could not ask the cleanup service to run: {}",
                error.text()
            ),
        },
        human(hard)
    ));
    Ok(())
}

/// `builds cleanup`: the service's run. Takes the cleanup lock, cleans
/// (prune.rs `clean`) and records what it did.
/// It takes the lock without waiting: another run on this host does what this
/// one would, so this one exits.
pub fn cmd_cleanup(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    if !args.positional().is_empty() {
        fail!("{}", crate::command::Command::Cleanup.usage_text());
    }
    tool.places.require_volume()?;
    let Some(_running) = hold(&tool.places)? else {
        note(BUSY);
        return Ok(());
    };
    let started = Instant::now();
    let free_before_kib = tool.free_kib()?;
    let cleaned = crate::prune::clean(tool, Run::Real)?;
    record_left_alone(&tool.places, &cleaned.left_alone)?;
    record(
        &tool.places,
        &Last {
            at: crate::clock::now(),
            seconds: started.elapsed().as_secs(),
            folders: cleaned.folders,
            free_before_kib,
            free_after_kib: tool.free_kib()?,
        },
    )
}

/// Records <roots>, the build roots a cleanup left alone, or that it left
/// none.
fn record_left_alone(places: &Places, roots: &[std::path::PathBuf]) -> Result<()> {
    let file = places.cleanup_left_alone();
    if roots.is_empty() {
        return crate::whole_file::remove_if_present(&file).map(drop);
    }
    let text: String = roots
        .iter()
        .map(|root| format!("{}\n", root.display()))
        .collect();
    crate::whole_file::write(&file, text)
}

/// The build roots the last cleanup left alone (`record_left_alone`).
pub fn left_alone(places: &Places) -> Result<Vec<String>> {
    let text = crate::whole_file::read_if_present(&places.cleanup_left_alone(), |path| {
        std::fs::read_to_string(path)
    })?;
    Ok(text
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default())
}

/// `builds prune [--dry-run]`: asks the service for a cleanup, or says that
/// one runs. A dry run deletes nothing, so it runs here and says what the
/// cleanup would delete.
pub fn cmd_prune(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    tool.places.require_volume()?;
    if args.switch("dry-run") {
        return crate::prune::clean(tool, Run::Dry).map(drop);
    }
    let state = || state(&tool.places, &tool.system, tool.now);
    match ask(&tool.places, &tool.system)? {
        Asked::Started => note(format!("asked the cleanup service to run. {}", state())),
        Asked::AlreadyRunning => note(format!("{BUSY}. {}", state())),
    }
    Ok(())
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
