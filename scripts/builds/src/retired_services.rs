//! The launchd jobs of the build machinery that Bazel and NativeLink
//! replaced: the token pool, the two sccache servers and the shared compile
//! cache's WebDAV server. `builds install` on this Mac and `builds host
//! setup-here` on each other Mac unload each of these jobs whose file is
//! still in the LaunchAgents folder and delete the file, so that no login
//! and no install starts the job again.

use std::path::Path;

use crate::fail::{Context, Result};
use crate::service_manager::Manager;
use crate::system::System;

/// The labels of the retired jobs.
pub const LABELS: [&str; 4] = [
    "local.builds-token-pool",
    "local.sccache-server",
    "local.sccache-server-local",
    "local.sccache-shared",
];

/// Unloads and deletes each retired job of <home>'s LaunchAgents folder whose
/// file exists, for user <uid>, through <system>'s launchctl, and gives <say>
/// a line for each. A job that launchd has not loaded is only deleted. Fails,
/// keeping the job's file, when launchctl cannot say whether launchd runs the
/// job (`Manager::read_job`) or launchd still lists the job after its bootout
/// (`Manager::stop`).
pub fn remove(home: &Path, system: &System, uid: u32, say: &mut dyn FnMut(String)) -> Result<()> {
    for label in LABELS {
        let file = home.join(format!("Library/LaunchAgents/{label}.plist"));
        if std::fs::symlink_metadata(&file).is_err_and(|error| crate::fail::gone(&error)) {
            continue;
        }
        let manager = Manager { label };
        let loaded = manager.read_job(system, uid)?.is_some();
        if loaded {
            manager.stop(system, uid)?;
        }
        std::fs::remove_file(&file).context(|| format!("deleting {}", file.display()))?;
        let done = if loaded {
            "unloaded and deleted"
        } else {
            "deleted"
        };
        say(format!(
            "{done} the launchd job {label}, which the build machinery that Bazel replaced ran"
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "retired_services_tests.rs"]
mod tests;
