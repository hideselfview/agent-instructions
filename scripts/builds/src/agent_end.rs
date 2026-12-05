//! Ending the agents that work in a worktree, before builds lets the worktree
//! go. `builds item drop` and `item stop` end the item's run and release its
//! worktree, and an agent that kept running there would share the folder with
//! whatever builds hands it to next.

use crate::agent_record;
use crate::db;
use crate::fail;
use crate::fail::Result;
use crate::lists::store::Store;
use crate::procs::{self, Processes};
use crate::tool::Tool;

/// Ends each agent that runs now and works in one of <worktrees>, the agent
/// that runs this command excepted (its process is an ancestor of this one,
/// and it ends itself by finishing). Returns when each has ended, and says
/// each one it ended. Fails, naming the agent, when one does not end.
pub fn end_agents_in(tool: &Tool, store: &Store, worktrees: &[&str]) -> Result<Vec<String>> {
    if worktrees.is_empty() {
        return Ok(Vec::new());
    }
    let running = crate::claude_sessions::running_sessions(&tool.places)?;
    if running.is_empty() {
        return Ok(Vec::new());
    }
    let agents = {
        let conn = db::open(&store.database(), db::Make::Never)?;
        agent_record::read_all(&conn)?
    };
    let processes = Processes::read()?;
    let own: Vec<i32> = processes
        .ancestry(std::process::id() as i32)
        .iter()
        .map(|process| process.pid)
        .collect();
    let mut ended = Vec::new();
    for agent in agents {
        // By place, not by folder: an agent resumed on another item has
        // moved its places, and its start folder alone does not mean its
        // items run in <worktrees>.
        if !worktrees.iter().any(|worktree| agent.has_place(worktree)) {
            continue;
        }
        let Some(session) = running.iter().find(|run| run.session_id == agent.session) else {
            continue;
        };
        if own.contains(&session.pid) {
            continue;
        }
        end(&agent.session, session.pid)?;
        ended.push(agent.session);
    }
    Ok(ended)
}

/// Sends SIGTERM to <pid>, the process of agent <session>, and waits for the
/// kernel to report its exit; when the agent still runs after that wait, sends
/// SIGKILL and waits again.
fn end(session: &str, pid: i32) -> Result<()> {
    if procs::terminate_and_wait(pid).is_ok() {
        return Ok(());
    }
    let killed = procs::exit_after(pid, || {
        // SAFETY: kill touches no caller memory.
        if unsafe { libc::kill(pid, libc::SIGKILL) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    });
    if let Err(error) = killed {
        fail!(
            "agent {session} (process {pid}) did not end after SIGTERM and SIGKILL: {error}; end it, then run the command again"
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "agent_end_tests.rs"]
mod tests;
