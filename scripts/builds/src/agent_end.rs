//! Ending the agents that work in a worktree, before builds lets the worktree
//! go. `builds item drop` and `item stop` end the item's run and release its
//! worktree, and an agent that kept running there would share the folder with
//! whatever builds hands it to next.

use std::time::{Duration, Instant};

use crate::agent_record::{self, Work};
use crate::db;
use crate::fail;
use crate::fail::Result;
use crate::lists::store::Store;
use crate::procs::{self, Processes};
use crate::tool::Tool;

/// How long an agent has to end after SIGTERM before it gets SIGKILL, and
/// how long after SIGKILL before builds fails.
const GRACE: Duration = Duration::from_secs(30);
const AFTER_KILL: Duration = Duration::from_secs(10);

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
        let Work::Implementing { places, .. } = &agent.work else {
            continue;
        };
        if !places
            .iter()
            .any(|place| worktrees.contains(&place.worktree.as_str()))
        {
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

/// Sends SIGTERM to <pid>, the process of agent <session>, then SIGKILL when
/// it still runs after `GRACE`, and waits until it is gone.
fn end(session: &str, pid: i32) -> Result<()> {
    if let Err(error) = procs::terminate(pid) {
        fail!("ending agent {session} (process {pid}): {error}");
    }
    if wait_gone(pid, GRACE) {
        return Ok(());
    }
    // SAFETY: kill touches no caller memory; a process that ended since the
    // wait is no error worth a word.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    if wait_gone(pid, AFTER_KILL) {
        return Ok(());
    }
    fail!(
        "agent {session} (process {pid}) still runs after SIGTERM and SIGKILL; end it, then run the command again"
    );
}

fn wait_gone(pid: i32, limit: Duration) -> bool {
    let start = Instant::now();
    while procs::runs(pid) {
        if start.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[cfg(test)]
#[path = "agent_end_tests.rs"]
mod tests;
