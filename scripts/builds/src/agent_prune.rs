//! Deletion of the agents' folders on the build volume
//! (`<volume>/agents/<session>/`, the log and the scratch folder). A folder
//! goes once every item of the agent's record is closed or taken over
//! (`agent_record::sessions_done_with`) and Claude Code's record of running
//! sessions no longer lists the session, whether or not `builds agent resume`
//! could still take the agent. Every write of a project's store checks the
//! rule once it commits (`delete_done`), so a folder goes at the write that
//! closes its agent's last item or takes it over, and `builds prune` applies
//! the same rule to the sessions that end after their items closed. A folder
//! that no store records an agent for stays, since the command that makes a
//! folder records the agent after it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::agent_record;
use crate::db;
use crate::fail::Result;
use crate::output::note;
use crate::prune::Run;
use crate::tool::Tool;

/// Where a store's agents have their folders and where Claude Code lists the
/// sessions that run.
#[derive(Clone, Debug)]
pub struct Folders {
    pub agents: PathBuf,
    pub sessions: PathBuf,
}

impl Folders {
    pub fn of(places: &crate::places::Places) -> Folders {
        Folders {
            agents: places.agents(),
            sessions: places.claude_sessions(),
        }
    }

    /// Folders that exist nowhere: a store of these deletes nothing.
    #[cfg(test)]
    pub fn none() -> Folders {
        Folders {
            agents: PathBuf::new(),
            sessions: PathBuf::new(),
        }
    }
}

/// Deletes the folder of each agent of <conn>'s store whose items are all
/// closed or taken over and whose session no longer runs. A write calls it
/// after its commit, which already stands, so a failure is noted and the
/// next write or `builds prune` deletes what is left.
pub fn delete_done(folders: &Folders, conn: &rusqlite::Connection) {
    if !folders.agents.is_dir() {
        return;
    }
    let done = match agent_record::sessions_done_with(conn) {
        Ok(done) => done,
        Err(error) => {
            note(format!(
                "reading the agents failed, so no agent folder was deleted: {}",
                error.text()
            ));
            return;
        }
    };
    let none = HashSet::new();
    if deletable(&folders.agents, &done, &none).is_empty() {
        return;
    }
    let running = match crate::prune::live_sessions(&folders.sessions) {
        Ok(running) => running,
        Err(error) => {
            note(format!(
                "reading the running Claude Code sessions failed, so no agent folder was deleted: {error}"
            ));
            return;
        }
    };
    for folder in deletable(&folders.agents, &done, &running) {
        if let Err(error) = crate::units::remove(&folder) {
            note(format!(
                "deleting the agent folder {} failed: {}",
                folder.display(),
                error.text()
            ));
        }
    }
}

/// The session folders of <agents> to delete: those named in <done> and not
/// in <running>, as paths.
pub(crate) fn deletable(
    agents: &Path,
    done: &[String],
    running: &HashSet<std::ffi::OsString>,
) -> Vec<PathBuf> {
    done.iter()
        .filter(|session| !running.contains(std::ffi::OsStr::new(session.as_str())))
        .map(|session| agents.join(session))
        .filter(|folder| folder.is_dir())
        .collect()
}

/// Deletes the folder of each agent that its store says no one resumes or
/// reads again (prune.rs). When builds cannot read a store or the running sessions, it
/// deletes nothing and says so.
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    let agents = tool.places.agents();
    if !agents.is_dir() {
        return Ok(());
    }
    let running = match crate::prune::live_sessions(&tool.places.claude_sessions()) {
        Ok(running) => running,
        Err(error) => {
            note(format!(
                "reading the running Claude Code sessions failed, so no agent folder was deleted: {error}"
            ));
            return Ok(());
        }
    };
    let mut done = Vec::new();
    for path in crate::lists::store::database_paths(&tool.places)? {
        let Some(conn) = db::open_reader(&path)? else {
            continue;
        };
        match agent_record::sessions_done_with(&conn) {
            Ok(sessions) => done.extend(sessions),
            Err(error) => {
                note(format!(
                    "reading the agents of {} failed, so no agent folder was deleted: {}",
                    path.display(),
                    error.text()
                ));
                return Ok(());
            }
        }
    }
    crate::prune::prune_listed(
        run,
        &format!(
            "agent folders of agents whose items are closed under {}",
            agents.display()
        ),
        Ok(deletable(&agents, &done, &running)),
    );
    Ok(())
}

#[cfg(test)]
#[path = "agent_prune_tests.rs"]
mod tests;
