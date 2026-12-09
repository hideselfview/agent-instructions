//! The cleanup: the one process on a host that deletes whole build folders
//! from the build volume, and what nothing references, such as the clone
//! store's files that no other file is a clone of. Builds delete too, to make
//! room for what they write: a capped store's writer deletes the store's
//! least recently used units (store_room.rs), and builds deletes cargo's build
//! copies in a worktree's folders after each `builds cargo` run and before an
//! app build (units/runs.rs, units/room.rs). The service manager (launchd or
//! systemd, cleanup_service.rs) runs `builds cleanup` every CLEANUP_HOURS
//! hours and when a command asks it to (`ask`). The cleanup deletes whole
//! folders: it renames each into the trash and removes the trash (evict.rs,
//! trash.rs), never a cargo unit inside a folder it keeps.
//!
//! `builds setup`, `builds cargo`, provisioning, landing and `builds fix` delete
//! nothing. `setup`, which runs before every hook and build, asks for a
//! cleanup under the floor (`require_room`) and goes on; under the hard
//! floor, where a build would fail, it fails and says what the service is
//! doing. `builds prune` asks for a cleanup too, with the
//! options it was given.
//!
//! At most one cleanup runs on a host at a time: it holds the cleanup lock
//! (places.rs `cleanup_lock`), and the manager starts no second run of a job
//! that runs. A cleanup that finishes records when, how long it took, how
//! many folders it deleted and the free space before and after
//! (`cleanup_record`).

use std::fs::File;
use std::time::Instant;

use crate::cleanup_service::{kickstart, manager_here};
use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;
use crate::prune::Run;
use crate::text::{human, local_minute, minutes_since};
use crate::tool::Tool;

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

/// What `builds prune` asked a cleanup to do beyond its defaults.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Request {
    /// Also delete build folders nothing wrote to for this many minutes; 0
    /// for none.
    pub idle: u64,
    /// Apply `idle` to the folders that stay warm as well.
    pub warm: bool,
}

impl Request {
    fn file_text(&self) -> String {
        format!("{} {}\n", self.idle, u8::from(self.warm))
    }

    fn parse(text: &str) -> Option<Request> {
        let (idle, warm) = text.trim().split_once(' ')?;
        Some(Request {
            idle: idle.parse().ok()?,
            warm: match warm {
                "0" => false,
                "1" => true,
                _ => return None,
            },
        })
    }

    /// The options of `builds prune` that make this request, which each
    /// host's own prune takes too.
    fn words(&self) -> Vec<String> {
        let mut words = Vec::new();
        if self.idle > 0 {
            words.push("--idle".to_string());
            words.push(self.idle.to_string());
        }
        if self.warm {
            words.push("--include-warm".to_string());
        }
        words
    }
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

/// Asks the service manager to run a cleanup with <request>, and returns at
/// once. Starts nothing while a cleanup runs: that one does what a second
/// would, except <request>'s options, which the running one does not read.
/// Fails when the manager has not loaded the job (`builds install` loads it).
pub fn ask(tool: &Tool, request: Request) -> Result<Asked> {
    if is_running(&tool.places)? {
        return Ok(Asked::AlreadyRunning);
    }
    let manager = manager_here();
    if manager.read_job(&tool.system, tool.places.uid)?.is_none() {
        fail!(
            "the cleanup service is not installed under {}; `builds install` installs it, and `builds host setup <name>` installs it on a host",
            manager.word()
        );
    }
    let dir = tool.places.daemon_dir();
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    if request != Request::default() {
        crate::whole_file::write(&tool.places.cleanup_request(), request.file_text())?;
    }
    kickstart(manager, &tool.system, tool.places.uid)?;
    Ok(Asked::Started)
}

/// What the service is doing and did last, for a message.
pub fn state(tool: &Tool) -> String {
    let manager = manager_here();
    let job = match manager.read_job(&tool.system, tool.places.uid) {
        Ok(Some(job)) => format!(
            "the cleanup service ({}) has {}",
            manager.word(),
            job.text()
        ),
        Ok(None) => format!(
            "the cleanup service is not installed under {}; `builds install` installs it",
            manager.word()
        ),
        Err(error) => format!("the cleanup service's state is unknown: {}", error.text()),
    };
    let last = match last(&tool.places) {
        Ok(Some(last)) => format!("its last cleanup {}", last.text(tool.now)),
        Ok(None) => "no cleanup has finished".to_string(),
        Err(error) => error.text(),
    };
    let alone = match left_alone(&tool.places) {
        Ok(roots) if roots.is_empty() => String::new(),
        Ok(roots) => format!(
            "; it left the build folders of {} alone, since the .build-dirs of each one's checkout does not read, so neither the caps nor the floor delete them",
            roots.join(", ")
        ),
        Err(error) => format!("; {}", error.text()),
    };
    let running = match is_running(&tool.places) {
        Ok(true) => "; a cleanup runs now".to_string(),
        Ok(false) => String::new(),
        Err(error) => format!("; whether a cleanup runs is unknown: {}", error.text()),
    };
    format!("{job}; {last}{alone}{running}")
}

/// What `builds setup`, `builds cargo` and the other commands that need free
/// space do about the volume's: nothing while it has the floor free; under
/// the floor, ask the service for a cleanup and go on; under the hard floor,
/// where a build would fail, ask and fail, saying what the service is doing.
/// The command deletes nothing itself.
pub fn require_room(tool: &Tool) -> Result<()> {
    let free = tool.free_kib()?;
    let floor = tool.rules.floor_kib;
    if free >= floor {
        return Ok(());
    }
    let asked = ask(tool, Request::default());
    let hard = tool.rules.hard_floor_kib;
    if free < hard {
        fail!(
            "the build volume has {} free, under the {} hard floor, so this build stops before it starts. {}. {}",
            human(free),
            human(hard),
            state(tool),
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
        human(tool.rules.hard_floor_kib)
    ));
    Ok(())
}

/// `builds cleanup`: the service's run. Reads what `builds prune` asked for,
/// takes the cleanup lock, cleans (prune.rs `clean`) while it holds tokens
/// of the host's pool for the cores it uses (work_tokens.rs), and records
/// what it did.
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
    let request_file = tool.places.cleanup_request();
    let request = match std::fs::read_to_string(&request_file) {
        Ok(text) => {
            std::fs::remove_file(&request_file)
                .context(|| format!("deleting {}", request_file.display()))?;
            match Request::parse(&text) {
                Some(request) => request,
                None => fail!("{} holds {text:?}, not a request", request_file.display()),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Request::default(),
        Err(error) => fail!("reading {}: {error}", request_file.display()),
    };
    let started = Instant::now();
    let free_before_kib = tool.free_kib()?;
    let tokens = crate::work_tokens::Hold::start(
        tool.places.token_pool.clone(),
        crate::token_pool_job::now_ms(),
        "builds cleanup".to_string(),
        crate::work_tokens::this_process(tool.places.token_pool.clone()),
    );
    let cleaned = crate::prune::clean(
        tool,
        Run::Real,
        (request.idle, request.warm),
        &request.words(),
    );
    for why in tokens.finish() {
        note(why);
    }
    let cleaned = cleaned?;
    record_left_alone(&tool.places, &cleaned.left_alone)?;
    record(
        &tool.places,
        &Last {
            at: crate::app_timing::now(),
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

/// `builds prune [--dry-run] [--idle <minutes> [--include-warm]]`: asks the
/// service for a cleanup with these options, or says that one runs. A dry run
/// deletes nothing, so it runs here and says what the cleanup would delete.
pub fn cmd_prune(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    let warm = args.switch("include-warm");
    let idle: u64 = match args.value("idle")? {
        None => 0,
        Some(minutes) => {
            if minutes.is_empty() || !minutes.bytes().all(|b| b.is_ascii_digit()) {
                fail!("prune: --idle takes minutes");
            }
            minutes
                .parse()
                .context(|| "prune: --idle takes minutes".to_string())?
        }
    };
    if warm && idle == 0 {
        fail!("prune: --include-warm needs --idle");
    }
    tool.places.require_volume()?;
    let request = Request { idle, warm };
    if args.switch("dry-run") {
        let mut words = request.words();
        words.insert(0, "--dry-run".to_string());
        return crate::prune::clean(tool, Run::Dry, (idle, warm), &words).map(drop);
    }
    match ask(tool, request)? {
        Asked::Started => note(format!("asked the cleanup service to run. {}", state(tool))),
        Asked::AlreadyRunning => note(format!("{BUSY}. {}", state(tool))),
    }
    Ok(())
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
