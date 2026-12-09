//! The record of each app's build that runs now, in `Places::app_jobs_dir`:
//! one file for each process that builds one app (app_build.rs `build_lane`),
//! named for its pid, which the process writes whole once it has its tree,
//! again as each step starts or a host holds it, and deletes when it ends
//! (`Recorded`). The dashboard's daemon reads the records to know which
//! builds a host's dialog holds (host_dialog.rs `held_in`) and which Macs
//! will use their Gradle daemons (app_demand.rs). A record whose process no
//! longer builds an app was left by a process that was killed: no build
//! refers to it, and `running` deletes it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::places::Places;

/// One app's build that runs now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    pub pid: i32,
    pub repo: String,
    pub lane: Lane,
    /// The Mac the build runs on.
    pub host: String,
    /// The tree it runs in, as the build names it (app_job.rs `AppJob::tree`).
    pub tree: String,
    /// The worktree the build is for; None when it runs in none.
    pub worktree: Option<String>,
    /// Whether one of the build's steps runs Gradle (app_config.rs `Tool`),
    /// so that the build will use its Mac's Gradle daemons.
    pub gradle: bool,
    /// The step it runs now, or that a host holds; None before its first
    /// step.
    pub step: Option<RunningStep>,
}

/// The step an app's build runs now, or that a host holds before it starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningStep {
    pub name: String,
    /// Seconds since 1970: when the step started, or, while a host holds it,
    /// when the hold began.
    pub started_at: i64,
    /// What holds the step before it starts; None once it runs.
    pub waits: Option<crate::host_display::Wait>,
}

/// The record of this process's build in one tree, which it deletes when it
/// drops.
pub struct Recorded {
    file: PathBuf,
    running: std::sync::Mutex<Running>,
}

impl Recorded {
    /// Writes <running>, this process's build, to its record.
    pub fn start(places: &Places, running: Running) -> Result<Recorded> {
        let dir = places.app_jobs_dir();
        std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
        let recorded = Recorded {
            // A build that runs the merge base's shots in a tree of its
            // own records that tree beside its own.
            file: dir.join(format!(
                "{}-{}",
                running.pid,
                running.tree.replace(['/', ':'], "-")
            )),
            running: std::sync::Mutex::new(running),
        };
        recorded.write()?;
        Ok(recorded)
    }

    /// Records <step> as what the build does now: a step that runs, or one
    /// a host holds; None for none.
    pub fn step(&self, step: Option<RunningStep>) -> Result<()> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .step = step;
        self.write()
    }

    fn write(&self) -> Result<()> {
        let running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        crate::whole_file::write(
            &self.file,
            serde_json::to_vec(&running).expect("a running build's record serializes"),
        )
    }
}

impl Drop for Recorded {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.file)
            && !crate::fail::gone(&error)
        {
            crate::output::note(format!("deleting {}: {error}", self.file.display()));
        }
    }
}

/// The record at <file>; None when there is none.
fn read(file: &Path) -> Result<Option<Running>> {
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if crate::fail::gone(&error) => return Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .context(|| format!("reading {}", file.display()))
}

/// The apps' builds that run now. A record whose process is gone, or is no
/// app's build, is deleted.
pub fn running(places: &Places) -> Result<Vec<Running>> {
    let dir = places.app_jobs_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if crate::fail::gone(&error) => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", dir.display()),
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", dir.display()))?
            .path();
        // A file being written starts with a dot.
        if crate::checkout::file_name(&path).starts_with('.') {
            continue;
        }
        let Some(record) = read(&path)? else {
            continue;
        };
        let builds = match crate::procs::live_args(record.pid) {
            Ok(Some(argv)) => crate::app_build::lane_requested(&argv).is_some(),
            Ok(None) => false,
            Err(error) => fail!("{error}"),
        };
        if builds {
            found.push(record);
        } else if let Err(error) = std::fs::remove_file(&path)
            && !crate::fail::gone(&error)
        {
            fail!("deleting {}: {error}", path.display());
        }
    }
    found.sort_by_key(|record| record.pid);
    Ok(found)
}
