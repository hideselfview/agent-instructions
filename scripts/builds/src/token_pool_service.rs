//! The service manager's job that runs the token pool (token_pool.rs) on
//! each host: launchd on macOS, the user's systemd on Linux. The job starts
//! at login and starts the pool again whenever it exits. `builds install`
//! runs `install` on this Mac and `builds host setup-here` on each host.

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

/// Writes the job's file for the installed builds in <places>' home and
/// starts the job, unless the pool of this build's code already runs under
/// it and the manager keeps no code requirement for the program that the
/// install replaced (`Manager::keeps_program_requirement`: launchd does, so
/// a Mac's install starts the job again every time): a pool whose code differs (token_pool.rs `CODE`) stops, and its jobs
/// join the new one (token_pool_job.rs).
pub fn install(places: &crate::places::Places, system: &System) -> Result<()> {
    places.require_volume()?;
    let os = Os::here();
    let manager = manager(os);
    let home = places.home.as_path();
    let builds = crate::links::path(home, "builds");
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
        && !manager.keeps_program_requirement()
        && loaded
        && crate::token_pool_serve::hello(&socket)?.is_some_and(|hello| current(&hello))
    {
        crate::output::note(format!(
            "the token pool already runs under {} with this code",
            manager.word()
        ));
        return Ok(());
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
                return Ok(());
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The job runs the installed builds' pool and starts it again when it
    /// exits, on either manager.
    #[test]
    fn the_job_runs_the_pool_and_keeps_it_running() {
        let builds = Path::new("/h/.local/bin/builds");
        let mac = job_text(Os::Mac, builds, Path::new("/h"));
        assert!(mac.contains(
            "<string>/h/.local/bin/builds</string>\n    <string>token-pool</string>\n    <string>serve</string>"
        ));
        assert!(mac.contains("<key>KeepAlive</key>\n  <true/>"));
        assert!(mac.contains("<string>/h/Library/Logs/builds-token-pool.log</string>"));
        let linux = job_text(Os::Linux, builds, Path::new("/h"));
        assert!(linux.contains("ExecStart=/h/.local/bin/builds token-pool serve\n"));
        assert!(linux.contains("Restart=always\n"));
        assert!(linux.contains("append:/h/.cache/builds-token-pool.log"));
    }
}
