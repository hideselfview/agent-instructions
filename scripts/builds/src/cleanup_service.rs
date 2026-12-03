//! The service manager's job that runs `builds cleanup` on each host:
//! launchd on macOS, the user's systemd on Linux. The job starts on a timer
//! every CLEANUP_HOURS hours and when a builds command asks the manager to
//! start it (`start`), which does nothing while the job runs, so one cleanup
//! runs at a time. The job is the only process that deletes from the build
//! volume (cleanup.rs).

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_platform::Os;
use crate::sccache::Job;
use crate::sccache_service::run;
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

/// The cleanup job of OS <os>'s service manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manager(pub Os);

impl Manager {
    pub fn here() -> Manager {
        Manager(Os::here())
    }

    /// `launchd` or `systemd`.
    pub fn word(self) -> &'static str {
        match self.0 {
            Os::Mac => "launchd",
            Os::Linux => "systemd",
        }
    }

    /// The file the job's output goes to, relative to the home folder.
    pub fn log_file(self) -> &'static str {
        match self.0 {
            Os::Mac => "Library/Logs/builds-cleanup.log",
            Os::Linux => ".cache/builds-cleanup.log",
        }
    }

    /// The files that define the job of the program <builds>, in <home>.
    pub fn job_files(self, builds: &Path, home: &Path) -> Vec<JobFile> {
        let log = home.join(self.log_file());
        match self.0 {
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

    /// What the manager says about the job, or None when it has not loaded
    /// it. <uid> is the user's.
    pub fn read_job(self, system: &System, uid: u32) -> Result<Option<Job>> {
        match self.0 {
            Os::Mac => crate::sccache::read_job(system, &format!("gui/{uid}/{LABEL}")),
            Os::Linux => {
                let output = system
                    .command(Program::Systemctl)?
                    .args(["--user", "show", &service_name()])
                    .args(["-p", "LoadState", "-p", "SubState", "-p", "MainPID"])
                    .args(["-p", "ExecMainStatus"])
                    .stderr(Stdio::null())
                    .output()
                    .context(|| "running systemctl".to_string())?;
                if !output.status.success() {
                    fail!(
                        "systemctl --user show {} failed ({})",
                        service_name(),
                        output.status
                    );
                }
                crate::sccache_service::parse_systemd_job(&String::from_utf8_lossy(&output.stdout))
            }
        }
    }

    /// Loads the job from its files, replacing the loaded one, which
    /// launchd stops first.
    pub fn load(self, system: &System, uid: u32, files: &[PathBuf]) -> Result<()> {
        match self.0 {
            Os::Mac => {
                if self.read_job(system, uid)?.is_some() {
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

    /// Asks the manager to start the job now, and returns at once. A job
    /// that already runs keeps running and starts nothing more.
    pub fn start(self, system: &System, uid: u32) -> Result<()> {
        match self.0 {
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
}

/// Writes the job's files for the installed builds in <places>' home, and
/// has the manager load the job when a file changed or the manager has not
/// loaded it. `builds install` runs this on this Mac and `builds host
/// setup-here` on each host.
pub fn install(places: &crate::places::Places, system: &System) -> Result<()> {
    let manager = Manager::here();
    let home = places.home.as_path();
    let builds = crate::links::path(home, "builds");
    let log = home.join(manager.log_file());
    let mut changed = false;
    let mut files = Vec::new();
    for file in manager.job_files(&builds, home) {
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
            "the cleanup service already runs under {} with these settings",
            manager.word()
        ));
        return Ok(());
    }
    manager.load(system, places.uid, &files)?;
    crate::output::note(format!(
        "loaded the cleanup service under {}; it runs every {CLEANUP_HOURS}h and when a builds command asks",
        manager.word()
    ));
    Ok(())
}

/// launchd's job: runs `<builds> cleanup` every CLEANUP_HOURS hours, and
/// when `kickstart` asks. It has no KeepAlive, so it runs only then.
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
  <key>StartInterval</key>
  <integer>{seconds}</integer>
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
        seconds = CLEANUP_HOURS * 3600
    )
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

/// systemd's timer for the service.
fn timer() -> String {
    format!(
        "# Written by builds install.\n[Unit]\nDescription=Runs the builds cleanup every {CLEANUP_HOURS} hours\n\n[Timer]\nOnBootSec=10min\nOnUnitActiveSec={CLEANUP_HOURS}h\nUnit={}\n\n[Install]\nWantedBy=timers.target\n",
        service_name()
    )
}

#[cfg(test)]
#[path = "cleanup_service_tests.rs"]
mod tests;
