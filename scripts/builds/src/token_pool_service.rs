//! The service manager's job that runs the token pool (token_pool.rs) on
//! each host: launchd on macOS, the user's systemd on Linux. The job starts
//! at login and starts the pool again whenever it exits. `builds install`
//! runs `install` on this Mac and `builds host setup-here` on each host. The
//! job runs a copy of builds named for the pool's code (`key`), so an
//! install that keeps the pool's code leaves the pool running.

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
pub fn install(places: &crate::places::Places, system: &System) -> Result<()> {
    places.require_volume()?;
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
    let socket = crate::token_pool::socket(&places.token_pool);
    let current = |hello: &crate::token_pool_serve::Hello| {
        hello.code == crate::token_pool::CODE && hello.protocol == crate::token_pool::PROTOCOL
    };
    let loaded = manager.read_job(system, places.uid)?.is_some();
    if !changed
        && loaded
        && crate::token_pool_serve::hello(&socket)?.is_some_and(|hello| current(&hello))
    {
        crate::output::note(format!(
            "the token pool already runs under {} with this code",
            manager.word()
        ));
        return programs.remove_others(&key());
    }
    if loaded {
        manager.stop(system, places.uid)?;
    }
    manager.start(system, places.uid, &path)?;
    let start = Instant::now();
    loop {
        match crate::token_pool_serve::hello(&socket)? {
            Some(hello) if current(&hello) => {
                crate::output::note(format!(
                    "started the token pool of {} tokens under {} ({})",
                    hello.tokens,
                    manager.word(),
                    path.display()
                ));
                return programs.remove_others(&key());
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
    install(places, system)
}

#[cfg(test)]
mod tests {
    use super::*;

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
