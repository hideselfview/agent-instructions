//! The service manager's job that runs the token pool (token_pool.rs) on
//! each host: launchd on macOS, the user's systemd on Linux. The job starts
//! at login and starts the pool again whenever it exits. `builds install`
//! runs `install` on this Mac and `builds host setup-here` on each host. The
//! job runs a copy of builds named for the pool's code (`key`), so an
//! install that keeps the pool's code leaves the pool running.
//!
//! An install that changes the pool's code or protocol never stops a pool
//! that has jobs: a job speaks one protocol for its life, and the pool that
//! speaks another refuses it. The install is pending until no app build of
//! the earlier builds runs (install.rs `replace_program`), then takes the
//! pool's replacing lock and waits until the running pool has no job or
//! placement (`Replacing`), puts its program on PATH, and only then stops the
//! pool and starts the new one. A job that finds the lock held waits for it
//! and runs the installed builds in its place (token_pool_job.rs
//! `Joined::open`).

use std::path::Path;
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_platform::Os;
use crate::service_manager::Manager;
use crate::system::System;

/// The job's name: launchd's label, and the stem of systemd's unit.
pub const LABEL: &str = "local.builds-token-pool";

/// How long a pool that the job starts may take to answer.
const START_LIMIT: Duration = Duration::from_secs(10);

/// The longest a pool is away while `builds install` starts it again: the
/// manager's stop of the old pool, which install waits up to 10 seconds for
/// (`Manager::stop`), and the new pool's start, which it waits `START_LIMIT`
/// for, with room to spare. A job or a request that reaches no pool tries
/// again for this long (token_pool_job.rs, token_request.rs).
pub const AWAY_LIMIT: Duration = Duration::from_secs(30);

/// How often the install asks the pool that it replaces whether a job is
/// left.
const JOBS_EVERY: Duration = Duration::from_millis(250);

/// How often the install says that it still waits for those jobs.
const SAY_EVERY: Duration = Duration::from_secs(60);

/// Whether <hello> says the pool speaks this builds' protocol and runs its
/// code.
fn is_current(hello: &crate::token_pool_serve::Hello) -> bool {
    hello.code == crate::token_pool::CODE && hello.protocol == crate::token_pool::PROTOCOL
}

/// What the pool at <socket> says of itself when it runs another code or
/// protocol than this builds', None when none runs there or it is this
/// builds'.
pub fn running_other_pool(socket: &Path) -> Result<Option<crate::token_pool_serve::Hello>> {
    Ok(crate::token_pool_serve::hello(socket)?.filter(|hello| !is_current(hello)))
}

/// Whether the pool of <places>' host runs another code or protocol than this
/// builds', so that installing this builds replaces it.
pub fn replaces_running_pool(places: &crate::places::Places) -> Result<bool> {
    Ok(running_other_pool(&crate::token_pool::socket(&places.token_pool))?.is_some())
}

/// An install's hold on replacing the token pool: an exclusive lock on the
/// pool folder's `replacing` file (token_pool.rs `replacing_file`), taken once
/// the pool that runs has another code or protocol than this builds', and
/// kept until the value drops, which the install does once the new pool runs.
/// A job of any builds that finds the lock held waits for it, then runs the
/// installed builds in its place (token_pool_job.rs `Joined::open`), so the
/// old pool gets no new job and ends the ones it has.
pub struct Replacing {
    _lock: std::fs::File,
}

impl Replacing {
    /// Takes the lock when the pool that runs is not this builds', then waits
    /// until that pool has no job or placement (`wait_for_jobs_to_end`),
    /// giving <say> each line it has for the person. None when no pool of
    /// other code runs. The caller puts no new program on PATH before this
    /// returns: a job of the old pool compiles through the program on PATH.
    pub fn begin(
        places: &crate::places::Places,
        say: &dyn Fn(String),
    ) -> Result<Option<Replacing>> {
        let socket = crate::token_pool::socket(&places.token_pool);
        if running_other_pool(&socket)?.is_none() {
            return Ok(None);
        }
        let path = crate::token_pool::replacing_file(&places.token_pool);
        let lock = crate::flock::lock_creating(&path, libc::LOCK_EX)?;
        wait_for_jobs_to_end(&socket, say)?;
        Ok(Some(Replacing { _lock: lock }))
    }
}

/// Returns once the pool at <socket> has no job or placement, or no pool
/// listens there, giving <say> a line when it first finds a job and each
/// `SAY_EVERY` after. The pool counts a waiting request among its job's. The
/// pool says to no one when its last job ends, and the pool being replaced is
/// the earlier builds' code, so the wait asks it every `JOBS_EVERY`.
fn wait_for_jobs_to_end(socket: &Path, say: &dyn Fn(String)) -> Result<()> {
    let mut said: Option<Instant> = None;
    loop {
        let jobs = match crate::token_pool_serve::jobs(socket)? {
            Some(now) => now.jobs.len(),
            None => 0,
        };
        if jobs == 0 {
            return Ok(());
        }
        if said.is_none_or(|at| at.elapsed() >= SAY_EVERY) {
            say(format!(
                "the token pool of earlier builds still has {}: builds replaces it once they end, and every new job waits for the new pool",
                crate::text::counted(jobs, "job", "jobs")
            ));
            said = Some(Instant::now());
        }
        std::thread::sleep(JOBS_EVERY);
    }
}

/// The pool's job under the manager of OS <os>.
pub fn manager(os: Os) -> Manager {
    Manager { os, label: LABEL }
}

/// The file that defines the job, relative to the home folder.
pub fn job_file(os: Os) -> String {
    match os {
        Os::Mac => format!("Library/LaunchAgents/{LABEL}.plist"),
        Os::Linux => format!(".config/systemd/user/{LABEL}.service"),
    }
}

/// What the job's file holds for the program <builds> in <home>.
pub fn job_text(os: Os, builds: &Path, home: &Path) -> String {
    let log = home.join(crate::token_pool::log_file(os));
    match os {
        Os::Mac => plist(builds, &log),
        Os::Linux => unit(builds, &log),
    }
}

/// launchd's job: runs `<builds> token-pool serve` from login on, and again
/// whenever it exits, as when the build volume is not mounted yet. Each job
/// holds a socket and a FIFO open in the pool, so the job raises its limit
/// of open files above launchd's 256.
fn plist(builds: &Path, log: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by builds install. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{builds}</string>
    <string>token-pool</string>
    <string>serve</string>
  </array>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
  <key>SoftResourceLimits</key>
  <dict>
    <key>NumberOfFiles</key>
    <integer>4096</integer>
  </dict>
  <key>HardResourceLimits</key>
  <dict>
    <key>NumberOfFiles</key>
    <integer>4096</integer>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
</dict>
</plist>
"#,
        builds = builds.display(),
        log = log.display()
    )
}

/// systemd's unit for the job, the same as launchd's (`plist`).
fn unit(builds: &Path, log: &Path) -> String {
    format!(
        "# Written by builds install.\n[Unit]\nDescription=The token pool that hands out this host's cores to builds' jobs\n\n[Service]\nExecStart={builds} token-pool serve\nStandardOutput=append:{log}\nStandardError=append:{log}\nLimitNOFILE=4096\nRestart=always\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n",
        builds = builds.display(),
        log = log.display()
    )
}

/// The name of the pool's programs' folder (service_program.rs).
const SERVICE: &str = "token-pool";

/// The key of the pool's program: its code, which names the folder of the
/// copy of builds that the job runs.
fn key() -> String {
    format!("{:016x}", crate::token_pool::CODE)
}

/// Puts the copy of this builds for the pool's code in place in <places>'
/// home, writes the job's file, which names it, and starts the job when the
/// file changed, the manager has not loaded the job, or no pool of this code
/// answers: the pool starts again only when its code changed, or when it
/// does not run. A pool whose code differs (token_pool.rs `CODE`) stops,
/// and its jobs join the new one (token_pool_job.rs). Removes the copies of
/// other codes once the job runs this one.
pub fn install(
    places: &crate::places::Places,
    system: &System,
    replacing: Option<Replacing>,
) -> Result<()> {
    places.require_volume()?;
    let socket = crate::token_pool::socket(&places.token_pool);
    // The install that began replacing the pool before it put its program on
    // PATH passes its hold; any other waits for the old pool's jobs here.
    let replacing_held = match replacing {
        Some(held) => Some(held),
        None => Replacing::begin(places, &|line| crate::output::note(line))?,
    };
    let os = Os::here();
    let manager = manager(os);
    let home = places.home.as_path();
    let programs = crate::service_program::hold(home, SERVICE)?;
    let builds = programs.put(&key(), &crate::this_program()?, env!("BUILDS_SOURCE"))?;
    let path = home.join(job_file(os));
    let log = home.join(crate::token_pool::log_file(os));
    for dir in [&path, &log].map(|file| file.parent().expect("the file has a folder")) {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    let changed = crate::install::write_if_changed(&path, &job_text(os, &builds, home))?;
    let loaded = manager.read_job(system, places.uid)?.is_some();
    if !changed
        && loaded
        && crate::token_pool_serve::hello(&socket)?.is_some_and(|hello| is_current(&hello))
    {
        crate::output::note(format!(
            "the token pool already runs under {} with this code",
            manager.word()
        ));
        return programs.remove_others(&[&key()]);
    }
    if loaded {
        // A job of a builds that predates the lock may have joined since the
        // first wait: the pool stops only once it has none.
        if replacing_held.is_some() {
            wait_for_jobs_to_end(&socket, &|line| crate::output::note(line))?;
        }
        manager.stop(system, places.uid)?;
    }
    manager.start(system, places.uid, &path)?;
    let start = Instant::now();
    loop {
        match crate::token_pool_serve::hello(&socket)? {
            Some(hello) if is_current(&hello) => {
                crate::output::note(format!(
                    "started the token pool of {} tokens under {} ({})",
                    hello.tokens,
                    manager.word(),
                    path.display()
                ));
                return programs.remove_others(&[&key()]);
            }
            _ if start.elapsed() >= START_LIMIT => fail!(
                "the token pool does not answer on {} {} seconds after builds started it: {}. Its log is {}",
                socket.display(),
                START_LIMIT.as_secs(),
                crate::install::last_lines(&log),
                log.display()
            ),
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// `builds token-pool size [<count>|cores]`: with no argument, says how many
/// tokens this host's pool hands out and what sets it. With a count from 1 to
/// the host's cores, writes it to the pool's size file; with `cores`, removes
/// the file, so the pool has one token per core. Either way the pool then
/// starts again with that size, and the jobs it had join the new pool with
/// the tokens they held (token_pool_job.rs).
pub fn cmd_size(places: &crate::places::Places, system: &System, args: &[String]) -> Result<()> {
    let dir = &places.token_pool;
    let cores = crate::procs::cores() as u32;
    let path = crate::token_pool::size_file(dir);
    match args {
        [] => {
            let size = crate::token_pool::size(dir, cores)?;
            let set_by = if path.exists() {
                format!("set in {}", path.display())
            } else {
                "one per core".to_string()
            };
            let running = match crate::token_pool_serve::hello(&crate::token_pool::socket(dir))? {
                Some(hello) => format!("the running pool has {}", hello.tokens),
                None => "no pool runs".to_string(),
            };
            crate::output::answer_line(format!(
                "this host's pool hands out {size} of {cores} cores' tokens ({set_by}); {running}"
            ));
            return Ok(());
        }
        [word] if word == "cores" => match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => fail!("removing {}: {error}", path.display()),
        },
        [count] => match count.parse::<u32>() {
            Ok(count) if (1..=cores).contains(&count) => {
                std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
                std::fs::write(&path, format!("{count}\n"))
                    .context(|| format!("writing {}", path.display()))?;
            }
            _ => fail!("give a token count from 1 to {cores}, or `cores`, not {count:?}"),
        },
        _ => fail!("usage: builds token-pool size [<count>|cores]"),
    }
    let manager = manager(Os::here());
    if manager.read_job(system, places.uid)?.is_some() {
        manager.stop(system, places.uid)?;
    }
    install(places, system, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An install that replaces a pool waits while a job holds its place in
    /// it, and goes on once the job ends: the job keeps the tokens it holds
    /// on the pool it started with.
    #[test]
    fn the_install_waits_for_the_jobs_of_the_pool_it_replaces() {
        let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("svc-wait"), 2);
        let socket = crate::token_pool::socket(&pool.dir);
        let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "running").unwrap();
        let (events, heard) = std::sync::mpsc::channel();
        let waiter = {
            let (events, socket) = (events.clone(), socket.clone());
            std::thread::spawn(move || {
                wait_for_jobs_to_end(&socket, &|line| events.send(Some(line)).unwrap()).unwrap();
                events.send(None).unwrap();
            })
        };
        let patience = Duration::from_secs(30);
        let said = heard.recv_timeout(patience).unwrap().expect("a line first");
        assert!(said.contains("still has 1 job"), "{said}");
        assert!(
            heard.try_recv().is_err(),
            "the wait ended while a job held its place"
        );
        drop(job);
        assert_eq!(heard.recv_timeout(patience).unwrap(), None);
        waiter.join().unwrap();
    }

    /// The install holds the replacing lock while the pool it replaces has a
    /// job, so no job joins that pool meanwhile, and releases it when the
    /// install has replaced the pool.
    #[test]
    fn the_install_holds_the_replacing_lock_until_it_drops() {
        let places = crate::testing::Scratch::new("svc-lock").places();
        let lock = crate::token_pool::replacing_file(&places.token_pool);
        std::fs::create_dir_all(&places.token_pool).unwrap();
        assert!(!crate::flock::is_held(&lock).unwrap());
        let held = Replacing {
            _lock: crate::flock::lock_creating(&lock, libc::LOCK_EX).unwrap(),
        };
        assert!(crate::flock::is_held(&lock).unwrap());
        drop(held);
        assert!(!crate::flock::is_held(&lock).unwrap());
        assert!(
            Replacing::begin(&places, &|_| ()).unwrap().is_none(),
            "no pool runs, so no pool is replaced"
        );
    }

    /// A pool of this builds' code and protocol is not replaced, and one
    /// that speaks another protocol is.
    #[test]
    fn a_pool_of_another_protocol_is_the_one_to_replace() {
        let hello = |protocol, code| crate::token_pool_serve::Hello {
            protocol,
            code,
            pid: 1,
            tokens: 2,
        };
        assert!(is_current(&hello(
            crate::token_pool::PROTOCOL,
            crate::token_pool::CODE
        )));
        assert!(!is_current(&hello(
            crate::token_pool::PROTOCOL + 1,
            crate::token_pool::CODE
        )));
        assert!(!is_current(&hello(
            crate::token_pool::PROTOCOL,
            crate::token_pool::CODE ^ 1
        )));
    }

    /// The job runs the pool of the copy of builds for the pool's code, and
    /// starts it again when it exits, on either manager.
    #[test]
    fn the_job_runs_the_pool_and_keeps_it_running() {
        let builds = crate::service_program::path(Path::new("/h"), SERVICE, &key());
        let mac = job_text(Os::Mac, &builds, Path::new("/h"));
        assert!(mac.contains(&format!(
            "<string>/h/.local/lib/builds-services/token-pool/{}/builds</string>\n    <string>token-pool</string>\n    <string>serve</string>",
            key()
        )));
        assert!(mac.contains("<key>KeepAlive</key>\n  <true/>"));
        assert!(mac.contains("<string>/h/Library/Logs/builds-token-pool.log</string>"));
        let linux = job_text(Os::Linux, &builds, Path::new("/h"));
        assert!(linux.contains(&format!(
            "ExecStart=/h/.local/lib/builds-services/token-pool/{}/builds token-pool serve\n",
            key()
        )));
        assert!(linux.contains("Restart=always\n"));
        assert!(linux.contains("append:/h/.cache/builds-token-pool.log"));
    }
}
