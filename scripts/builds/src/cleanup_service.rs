//! The launchd job that runs `builds cleanup` on each Mac. The job starts on a timer
//! every CLEANUP_HOURS hours, which no load of the job starts again, and when a builds command asks the manager to
//! start it (`start`), which does nothing while the job runs, so one cleanup
//! runs at a time. The job is the only process that deletes build output
//! from the build volume (cleanup.rs). It runs a copy of builds named for builds' version
//! (service_program.rs), which no install writes over.

use std::path::Path;

use crate::fail;
use crate::fail::{Context, Result};
use crate::service_manager::{Manager, run};
use crate::system::{Program, System};

/// The job's launchd label.
const LABEL: &str = "local.builds-cleanup";

/// How often the timer starts the job.
const CLEANUP_HOURS: u64 = 6;

/// The job.
pub const MANAGER: Manager = Manager { label: LABEL };

/// The file the job's output goes to, relative to the home folder.
const LOG_FILE: &str = "Library/Logs/builds-cleanup.log";

/// The job's file, relative to the home folder.
fn job_file() -> String {
    format!("Library/LaunchAgents/{LABEL}.plist")
}

/// Loads the job from its file <file>, replacing the loaded one, which
/// launchd stops first.
fn load(system: &System, uid: u32, file: &Path) -> Result<()> {
    if MANAGER.read_job(system, uid)?.is_some() {
        MANAGER.stop(system, uid)?;
    }
    MANAGER.start(system, uid, file)
}

/// The program that a job file's text names: the first string after its
/// `ProgramArguments` key.
fn program_of(text: &str) -> Option<&str> {
    let after = text.split("<key>ProgramArguments</key>").nth(1)?;
    let after = after.split("<string>").nth(1)?;
    after.split("</string>").next()
}

/// Repairs the job when launchd cannot start it: loads it again from its
/// file when its state is `spawn failed` or its last exit code is 78, or when
/// it runs another program than the file names. Returns what it found and
/// did, or None when the job runs as its file says, launchd has not loaded it
/// (`builds install` loads it). While a cleanup runs or an install loads the job
/// (both hold the cleanup lock) it loads nothing, and says so.
/// Fails when it cannot read the job or its file, or cannot load it again.
pub fn repair(places: &crate::places::Places, system: &System) -> Result<Option<String>> {
    let Some(job) = MANAGER.read_job(system, places.uid)? else {
        return Ok(None);
    };
    let path = places.home.join(job_file());
    let text = std::fs::read_to_string(&path).context(|| format!("reading {}", path.display()))?;
    let Some(program) = program_of(&text) else {
        fail!("{} names no program", path.display());
    };
    let loaded = job.loaded_program()?;
    if loaded == program && !job.cannot_spawn() {
        return Ok(None);
    }
    // The lock an install holds from its wait for a running cleanup to its
    // load of the job.
    let Some(_idle) = crate::cleanup::hold(places)? else {
        return Ok(Some(format!(
            "launchd could not start the cleanup service ({}, program {loaded}); a cleanup runs or an install loads the job, so builds did not load it again",
            job.text()
        )));
    };
    MANAGER.stop(system, places.uid)?;
    MANAGER.start(system, places.uid, &path)?;
    Ok(Some(format!(
        "launchd could not start the cleanup service ({}, program {loaded}); builds loaded it again from {}",
        job.text(),
        path.display()
    )))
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
/// when a file changed, as it does when the version changed, when the manager
/// has not loaded it, or when launchd's loaded job runs another program than
/// the file names. A cleanup that runs is not stopped: the install waits
/// for it to end. Removes the copies of other versions once the job runs
/// this one. `builds install` runs this on this Mac and `builds host
/// setup-here` on each host.
pub fn install(places: &crate::places::Places, system: &System) -> Result<()> {
    let home = places.home.as_path();
    let version = env!("BUILDS_SOURCE");
    let programs = crate::service_program::hold(home, SERVICE)?;
    let builds = programs.put(version, &crate::this_program()?, version)?;
    let log = home.join(LOG_FILE);
    let path = home.join(job_file());
    let dir = path.parent().expect("the job file has a folder");
    std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    let changed = crate::install::write_if_changed(&path, &plist(&builds, &log))?;
    if changed {
        crate::output::note(format!("wrote {}", path.display()));
    }
    let log_dir = log.parent().expect("the log has a folder");
    std::fs::create_dir_all(log_dir).context(|| format!("creating {}", log_dir.display()))?;
    // The job's file may be current while launchd's loaded job is not, as
    // after an install that wrote the file and then failed before it loaded
    // the job: launchd then runs the old program, which this install removes.
    if !changed && MANAGER.runs_program(system, places.uid, &builds)? {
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

#[cfg(test)]
#[path = "cleanup_service_tests.rs"]
mod tests;
