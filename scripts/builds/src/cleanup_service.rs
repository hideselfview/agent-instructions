//! The service manager's job that runs `builds cleanup` on each host:
//! launchd on macOS, the user's systemd on Linux. The job starts on a timer
//! every CLEANUP_HOURS hours, which no load of the job starts again, and when a builds command asks the manager to
//! start it (`start`), which does nothing while the job runs, so one cleanup
//! runs at a time. The job is the only process that deletes build folders
//! from the build volume (cleanup.rs). It runs a copy of builds named for builds' version
//! (service_program.rs), which no install writes over.

use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};
use crate::host_platform::Os;
use crate::service_manager::{Manager, run};
use crate::system::{Program, System};

/// The job's name: launchd's label, and the stem of systemd's service and
/// timer units.
pub const LABEL: &str = "local.builds-cleanup";

/// How often the timer starts the job.
pub const CLEANUP_HOURS: u64 = 6;

fn service_name() -> String {
    format!("{LABEL}.service")
}

fn timer_name() -> String {
    format!("{LABEL}.timer")
}

/// The files that define the job, each with what it holds.
#[derive(Debug, PartialEq, Eq)]
pub struct JobFile {
    /// Relative to the home folder.
    pub path: String,
    pub text: String,
}

/// The cleanup job under the manager of OS <os>.
pub fn manager(os: Os) -> Manager {
    Manager { os, label: LABEL }
}

/// The cleanup job under this machine's manager.
pub fn manager_here() -> Manager {
    manager(Os::here())
}

/// The file the job's output goes to, relative to the home folder.
pub fn log_file(manager: Manager) -> &'static str {
    match manager.os {
        Os::Mac => "Library/Logs/builds-cleanup.log",
        Os::Linux => ".cache/builds-cleanup.log",
    }
}

/// The files that define the job of the program <builds>, in <home>.
pub fn job_files(manager: Manager, builds: &Path, home: &Path) -> Vec<JobFile> {
    let log = home.join(log_file(manager));
    match manager.os {
        Os::Mac => vec![JobFile {
            path: format!("Library/LaunchAgents/{LABEL}.plist"),
            text: plist(builds, &log),
        }],
        Os::Linux => vec![
            JobFile {
                path: format!(".config/systemd/user/{}", service_name()),
                text: service(builds, &log),
            },
            JobFile {
                path: format!(".config/systemd/user/{}", timer_name()),
                text: timer(),
            },
        ],
    }
}

/// Loads the job from its files, replacing the loaded one, which launchd
/// stops first.
pub fn load(manager: Manager, system: &System, uid: u32, files: &[PathBuf]) -> Result<()> {
    match manager.os {
        Os::Mac => {
            if manager.read_job(system, uid)?.is_some() {
                run(
                    system,
                    Program::Launchctl,
                    &["bootout", &format!("gui/{uid}/{LABEL}")],
                )?;
            }
            run(
                system,
                Program::Launchctl,
                &[
                    "bootstrap",
                    &format!("gui/{uid}"),
                    &files[0].to_string_lossy(),
                ],
            )
        }
        Os::Linux => {
            run(system, Program::Systemctl, &["--user", "daemon-reload"])?;
            run(
                system,
                Program::Systemctl,
                &["--user", "enable", "--now", &timer_name()],
            )
        }
    }
}

/// Asks the manager to start the job now, and returns at once. A job that
/// already runs keeps running and starts nothing more.
pub fn kickstart(manager: Manager, system: &System, uid: u32) -> Result<()> {
    match manager.os {
        Os::Mac => run(
            system,
            Program::Launchctl,
            &["kickstart", &format!("gui/{uid}/{LABEL}")],
        ),
        Os::Linux => run(
            system,
            Program::Systemctl,
            &["--user", "start", "--no-block", &service_name()],
        ),
    }
}

/// How long an install waits for a running cleanup before it loads the job
/// again.
const IDLE_LIMIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The name of the cleanup's programs' folder (service_program.rs).
const SERVICE: &str = "cleanup";

/// Puts the copy of this builds for its version in place in <places>' home,
/// writes the job's files, which name it, and has the manager load the job
/// when a file changed, as it does when the version changed, or the manager
/// has not loaded it. A cleanup that runs is not stopped: the install waits
/// for it to end. Removes the copies of other versions once the job runs
/// this one. `builds install` runs this on this Mac and `builds host
/// setup-here` on each host.
pub fn install(places: &crate::places::Places, system: &System) -> Result<()> {
    let manager = manager_here();
    let home = places.home.as_path();
    let version = env!("BUILDS_SOURCE");
    let programs = crate::service_program::hold(home, SERVICE)?;
    let builds = programs.put(version, &crate::this_program()?, version)?;
    let log = home.join(log_file(manager));
    let mut changed = false;
    let mut files = Vec::new();
    for file in job_files(manager, &builds, home) {
        let path = home.join(&file.path);
        let dir = path.parent().expect("the job file has a folder");
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
        if crate::install::write_if_changed(&path, &file.text)? {
            crate::output::note(format!("wrote {}", path.display()));
            changed = true;
        }
        files.push(path);
    }
    let log_dir = log.parent().expect("the log has a folder");
    std::fs::create_dir_all(log_dir).context(|| format!("creating {}", log_dir.display()))?;
    if !changed && manager.read_job(system, places.uid)?.is_some() {
        crate::output::note(format!(
            "the cleanup service already runs this builds under {}",
            manager.word()
        ));
        return programs.remove_others(&[version]);
    }
    // The lock keeps a cleanup from starting between the wait and the load.
    let _idle = crate::cleanup::hold_when_idle(places, IDLE_LIMIT)?;
    load(manager, system, places.uid, &files)?;
    crate::output::note(format!(
        "loaded the cleanup service under {}; it runs every {CLEANUP_HOURS}h and when a builds command asks",
        manager.word()
    ));
    programs.remove_others(&[version])
}

/// launchd's job: runs `<builds> cleanup` every CLEANUP_HOURS hours, at
/// fixed times of day (`calendar_times`), and when `kickstart` asks. It has no KeepAlive, so it runs only then.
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
    <string>cleanup</string>
  </array>
  <key>StartCalendarInterval</key>
  <array>
{times}  </array>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
  <key>ProcessType</key>
  <string>Background</string>
  <key>LowPriorityIO</key>
  <true/>
</dict>
</plist>
"#,
        builds = builds.display(),
        log = log.display(),
        times = calendar_times()
    )
}

/// The plist's StartCalendarInterval entries: each hour of the day that
/// CLEANUP_HOURS divides, on the hour. launchd starts a StartInterval timer
/// again whenever it loads the job, and each install that changes builds'
/// version loads it, so an interval never ends while installs come more
/// often than it. A time of day stays where it is across loads, and launchd
/// runs a time the Mac slept through once it wakes.
fn calendar_times() -> String {
    (0..24)
        .step_by(CLEANUP_HOURS as usize)
        .map(|hour| {
            format!(
                "    <dict>\n      <key>Hour</key>\n      <integer>{hour}</integer>\n      <key>Minute</key>\n      <integer>0</integer>\n    </dict>\n"
            )
        })
        .collect()
}

/// systemd's service for the job (`plist`): one run, which the timer or
/// `systemctl start` starts.
fn service(builds: &Path, log: &Path) -> String {
    format!(
        "# Written by builds install.\n[Unit]\nDescription=Deletes whole folders from the build volume\n\n[Service]\nType=oneshot\nExecStart={builds} cleanup\nStandardOutput=append:{log}\nStandardError=append:{log}\nNice=10\nIOSchedulingClass=idle\n",
        builds = builds.display(),
        log = log.display()
    )
}

/// systemd's timer for the service: the same times of day as launchd's
/// (`calendar_times`), and a time the host was down for runs once it is up.
fn timer() -> String {
    format!(
        "# Written by builds install.\n[Unit]\nDescription=Runs the builds cleanup every {CLEANUP_HOURS} hours\n\n[Timer]\nOnCalendar=*-*-* 00/{CLEANUP_HOURS}:00:00\nPersistent=true\nUnit={}\n\n[Install]\nWantedBy=timers.target\n",
        service_name()
    )
}

#[cfg(test)]
#[path = "cleanup_service_tests.rs"]
mod tests;
