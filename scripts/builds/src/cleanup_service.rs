//! The launchd job that runs `builds cleanup` on each Mac. The job starts on a timer
//! every CLEANUP_HOURS hours, which no load of the job starts again, and when a builds command asks the manager to
//! start it (`start`), which does nothing while the job runs, so one cleanup
//! runs at a time. The job is the only process that deletes build folders
//! from the build volume (cleanup.rs). It runs a copy of builds named for builds' version
//! (service_program.rs), which no install writes over.

use std::path::Path;

use crate::fail::{Context, Result};
use crate::service_manager::{Manager, run};
use crate::system::{Program, System};

/// The job's launchd label.
pub const LABEL: &str = "local.builds-cleanup";

/// How often the timer starts the job.
pub const CLEANUP_HOURS: u64 = 6;

/// The job.
pub const MANAGER: Manager = Manager { label: LABEL };

/// The file the job's output goes to, relative to the home folder.
pub const LOG_FILE: &str = "Library/Logs/builds-cleanup.log";

/// The job's file, relative to the home folder.
pub const JOB_FILE: &str = "Library/LaunchAgents/local.builds-cleanup.plist";

/// Loads the job from its file <file>, replacing the loaded one, which
/// launchd stops first.
pub fn load(system: &System, uid: u32, file: &Path) -> Result<()> {
    if MANAGER.read_job(system, uid)?.is_some() {
        MANAGER.stop(system, uid)?;
    }
    MANAGER.start(system, uid, file)
}

/// Asks the manager to start the job now, and returns at once. A job that
/// already runs keeps running and starts nothing more.
pub fn kickstart(system: &System, uid: u32) -> Result<()> {
    run(
        system,
        Program::Launchctl,
        &["kickstart", &format!("gui/{uid}/{LABEL}")],
    )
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
    let home = places.home.as_path();
    let version = env!("BUILDS_SOURCE");
    let programs = crate::service_program::hold(home, SERVICE)?;
    let builds = programs.put(version, &crate::this_program()?, version)?;
    let log = home.join(LOG_FILE);
    let path = home.join(JOB_FILE);
    let dir = path.parent().expect("the job file has a folder");
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    let changed = crate::install::write_if_changed(&path, &plist(&builds, &log))?;
    if changed {
        crate::output::note(format!("wrote {}", path.display()));
    }
    let log_dir = log.parent().expect("the log has a folder");
    std::fs::create_dir_all(log_dir).context(|| format!("creating {}", log_dir.display()))?;
    if !changed && MANAGER.read_job(system, places.uid)?.is_some() {
        crate::output::note("the cleanup service already runs this builds under launchd");
        return programs.remove_others(&[version]);
    }
    // The lock keeps a cleanup from starting between the wait and the load.
    let _idle = crate::cleanup::hold_when_idle(places, IDLE_LIMIT)?;
    load(system, places.uid, &path)?;
    crate::output::note(format!(
        "loaded the cleanup service under launchd; it runs every {CLEANUP_HOURS}h and when a builds command asks"
    ));
    programs.remove_others(&[version])
}

/// launchd's job: runs `<builds> cleanup` every CLEANUP_HOURS hours, at
/// fixed times of day (`calendar_times`), and when `kickstart` asks. It has no KeepAlive, so it runs only then.
pub fn plist(builds: &Path, log: &Path) -> String {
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

#[cfg(test)]
#[path = "cleanup_service_tests.rs"]
mod tests;
