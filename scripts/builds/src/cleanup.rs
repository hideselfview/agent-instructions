//! The cleanup service: the one process on a host that deletes from the build
//! volume. The service manager (launchd or systemd, cleanup_service.rs) runs
//! `builds cleanup` every CLEANUP_HOURS hours and when a command asks it to
//! (`ask`). The cleanup deletes whole folders only: it renames each into the
//! trash and removes the trash (evict.rs, trash.rs), never a file or a cargo
//! unit inside a folder it keeps.
//!
//! `builds setup`, `builds cargo`, provisioning, landing and health delete
//! nothing. `setup`, which runs before every hook and build, asks for a
//! cleanup under the floor (`require_room`) and goes on; under the hard
//! floor, where a build would fail, it fails and says what the service is
//! doing. Provisioning an app checkout asks and waits (`ask_and_wait`). `builds prune` asks for a cleanup too, with the
//! options it was given.
//!
//! At most one cleanup runs on a host at a time: it holds the cleanup lock
//! (places.rs `cleanup_lock`), and the manager starts no second run of a job
//! that runs. A cleanup that finishes records when, how long it took, how
//! many folders it deleted and the free space before and after
//! (`cleanup_record`), which `builds health` reports.

use std::fs::File;
use std::time::{Duration, Instant};

use crate::cleanup_service::{CLEANUP_HOURS, Manager};
use crate::fail;
use crate::fail::{Context, Result};
use crate::health::Advice;
use crate::output::note;
use crate::places::Places;
use crate::prune::Run;
use crate::text::{human, local_minute, minutes_since};
use crate::tool::Tool;

/// What a command says when a cleanup already runs.
pub const BUSY: &str = "a cleanup of the build volume is already running";

/// How long a command that waits for a cleanup gives the service manager to
/// start it.
const START_LIMIT: Duration = Duration::from_secs(30);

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
    let manager = Manager::here();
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
    manager.start(&tool.system, tool.places.uid)?;
    Ok(Asked::Started)
}

/// Asks for a cleanup and waits until it ends: for a command that cannot go
/// on without the space, such as the provisioning of an app checkout.
pub fn ask_and_wait(tool: &Tool) -> Result<()> {
    let before = last(&tool.places)?;
    ask(tool, Request::default())?;
    let started = Instant::now();
    // The manager starts the job on its own, so nothing tells this process
    // when it begins: it begins once the lock is held or a cleanup has
    // recorded its end. A job that does neither in START_LIMIT failed to
    // start, which this says.
    while !is_running(&tool.places)? {
        if last(&tool.places)? != before {
            return Ok(());
        }
        if started.elapsed() > START_LIMIT {
            fail!(
                "the cleanup service did not start a cleanup within {}s. {}",
                START_LIMIT.as_secs(),
                state(tool)
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let lock = crate::flock::lock_creating(&tool.places.cleanup_lock(), libc::LOCK_EX)?;
    drop(lock);
    Ok(())
}

/// What the service is doing and did last, for a message.
pub fn state(tool: &Tool) -> String {
    let manager = Manager::here();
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
    let running = match is_running(&tool.places) {
        Ok(true) => "; a cleanup runs now".to_string(),
        Ok(false) => String::new(),
        Err(error) => format!("; whether a cleanup runs is unknown: {}", error.text()),
    };
    format!("{job}; {last}{running}")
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
/// takes the cleanup lock without waiting (another run on this host does
/// what this would, so this exits), cleans (prune.rs `clean`) and records
/// what it did.
pub fn cmd_cleanup(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    if !args.positional().is_empty() || !args.words().is_empty() {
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
    let folders_before = crate::evict::deleted_folders();
    let free_before_kib = tool.free_kib()?;
    crate::prune::clean(
        tool,
        Run::Real,
        request.idle,
        request.warm,
        &request.words(),
    )?;
    record(
        &tool.places,
        &Last {
            at: crate::app_timing::now(),
            seconds: started.elapsed().as_secs(),
            folders: crate::evict::deleted_folders() - folders_before,
            free_before_kib,
            free_after_kib: tool.free_kib()?,
        },
    )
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
        return crate::prune::clean(tool, Run::Dry, idle, warm, &words);
    }
    match ask(tool, request)? {
        Asked::Started => note(format!("asked the cleanup service to run. {}", state(tool))),
        Asked::AlreadyRunning => note(format!("{BUSY}. {}", state(tool))),
    }
    Ok(())
}

/// What `builds health` says about the cleanup: its line, and the advice of
/// a finding when no cleanup has finished in twice CLEANUP_HOURS.
pub fn health(places: &Places, now: i64) -> (String, Option<Advice>) {
    let every = format!("the service manager runs it every {CLEANUP_HOURS}h");
    match last(places) {
        Ok(Some(last)) => {
            let line = format!("cleanup: {}; {every}", last.text(now));
            let late = (now - last.at > 2 * CLEANUP_HOURS as i64 * 3600).then(|| {
                Advice::run(
                    format!("{line}; no cleanup has finished in {}h", 2 * CLEANUP_HOURS),
                    "builds prune".to_string(),
                )
            });
            (line, late)
        }
        Ok(None) => {
            let line = format!("cleanup: no cleanup has finished; {every}");
            (
                line.clone(),
                Some(Advice::run(line, "builds prune".to_string())),
            )
        }
        Err(error) => {
            let line = format!("cleanup: {}", error.text());
            (line.clone(), Some(Advice::said(line)))
        }
    }
}

#[cfg(test)]
#[path = "cleanup_tests.rs"]
mod tests;
