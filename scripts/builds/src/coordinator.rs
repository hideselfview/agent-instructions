//! The coordinator of a project: the standing session that plans work,
//! dispatches agents and keeps work moving. builds tells it what needs it, so
//! no stopped agent or ready branch waits for a coordinator to look.
//!
//! ```text
//! builds coordinator listen --project P [--by WHO]
//! ```
//!
//! `listen` keeps the inbox of the session that runs it (inbox.rs) as the
//! project's coordinator, in place of any earlier one (listener.rs). Only a main session
//! coordinates. builds sends the coordinator a message while its Claude Code
//! session runs or its Codex thread can be resumed (`listening`): each health
//! report that needs action, which the dashboard's daemon has `builds health
//! --to-coordinators` make every 5 minutes (health.rs, daemon/coordinators.rs),
//! and each implementing agent that ends with items that did not land
//! (agent_command.rs). The table is `coordinator.sql`; listener.rs is the
//! only code that writes it.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::ack::agent::Caller;
use crate::args::Args;
use crate::claude_sessions::Running;
use crate::db::Sql;
use crate::fail::Result;
use crate::inbox::{Messaging, Sent, Sessions};
use crate::listener::{self, Listener, Role};
use crate::lists::store::Store;
use crate::tool::Tool;

/// The session that coordinates a project.
pub type Coordinator = Listener;

/// The program a coordinator's session runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Claude,
    Codex,
}

impl rusqlite::types::FromSql for Runtime {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        match value.as_str()? {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            other => Err(rusqlite::types::FromSqlError::Other(
                format!("unknown coordinator runtime {other:?}").into(),
            )),
        }
    }
}

/// The coordinator a project's lists show: who registered and when, with no
/// inbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Registration {
    pub session: String,
    pub runtime: Runtime,
    pub by: String,
    pub at: i64,
}

impl Registration {
    /// Whether builds reaches this coordinator while the Claude Code sessions
    /// <running> run: its Claude Code session is among them, or it is a Codex
    /// thread, which a message resumes. The dashboard asks this, and starts no
    /// Codex program to check that the thread still exists.
    pub fn listens(&self, running: &[Running]) -> bool {
        match self.runtime {
            Runtime::Claude => running.iter().any(|run| run.session_id == self.session),
            Runtime::Codex => true,
        }
    }
}

/// Whether the project of <lists> has work for a coordinator, an open item
/// for the coordinator outside the backlog, and no coordinator listens while
/// the Claude Code sessions <running> run (`Registration::listens`).
pub fn missing(lists: &crate::lists::Lists, running: &[Running]) -> bool {
    let has_work = lists.items.iter().any(|item| {
        item.r#for == crate::lists::item::Audience::Coordinator && item.backlog.is_none()
    });
    has_work
        && !lists
            .coordinator
            .as_ref()
            .is_some_and(|registration| registration.listens(running))
}

/// The registration the project's lists show, None when no session listened.
pub fn registration(db: &Connection) -> Result<Option<Registration>> {
    db.query_row(
        "SELECT session, runtime, by, at FROM coordinator",
        [],
        |row| {
            Ok(Registration {
                session: row.get(0)?,
                runtime: row.get(1)?,
                by: row.get(2)?,
                at: row.get(3)?,
            })
        },
    )
    .optional()
    .sql()
}

/// The project's registered coordinator, while builds reaches it
/// (`Sessions::reaches`). <running> are the Claude Code sessions that run.
pub fn listening(
    db: &Connection,
    sessions: &Sessions,
    running: &[Running],
) -> Result<Option<Coordinator>> {
    listener::listening(db, Role::Coordinator, sessions, running)
}

/// What became of a message to the project's coordinator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Told {
    /// builds sent it to the coordinator's inbox: delivered, queued, or gone
    /// when the session closed its inbox meanwhile.
    Sent(Sent),
    /// No coordinator listens for the project, so builds sent it to nobody.
    Nobody,
}

/// Sends <text> to the coordinator of <project>, whose store <db> is open.
pub fn tell(
    db: &Connection,
    project: &str,
    sessions: &Sessions,
    running: &[Running],
    text: &str,
) -> Result<Told> {
    let Some(coordinator) = listening(db, sessions, running)? else {
        return Ok(Told::Nobody);
    };
    let listening = Listening {
        coordinator,
        projects: vec![project.to_string()],
    };
    Ok(Told::Sent(send(sessions, &listening, text)?))
}

/// A coordinator that listens, with the projects it coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listening {
    pub coordinator: Coordinator,
    pub projects: Vec<String>,
}

/// The coordinators of <stores> that listen, one for each session and inbox,
/// with the projects each coordinates, in the order of <stores>. builds
/// checks that it reaches each such session once (`Sessions::reaches`),
/// since a check of a Codex thread starts a Codex program.
pub fn every_listening(
    stores: &[Store],
    sessions: &Sessions,
    running: &[Running],
) -> Result<Vec<Listening>> {
    let mut registered: Vec<Listening> = Vec::new();
    for store in stores {
        let Some(coordinator) = listener::registered(&*store.open_existing()?, Role::Coordinator)?
        else {
            continue;
        };
        match registered.iter_mut().find(|one| {
            one.coordinator.session == coordinator.session
                && one.coordinator.inbox == coordinator.inbox
        }) {
            Some(one) => one.projects.push(store.project.clone()),
            None => registered.push(Listening {
                coordinator,
                projects: vec![store.project.clone()],
            }),
        }
    }
    let mut found = Vec::new();
    for one in registered {
        if sessions.reaches(&one.coordinator.inbox, &one.coordinator.session, running)? {
            found.push(one);
        }
    }
    Ok(found)
}

/// Sends <text> to the coordinator <to>, after an opening that names the
/// projects it coordinates.
pub fn send(sessions: &Sessions, to: &Listening, text: &str) -> Result<Sent> {
    let projects = match to.projects.as_slice() {
        [one] => format!("project {one}"),
        many => format!("projects {}", many.join(", ")),
    };
    let message = format!("You coordinate {projects}: {text}");
    sessions.send(&to.coordinator.inbox, &message)
}

/// `builds coordinator listen`.
pub fn cmd_listen(tool: &Tool, args: &Args) -> Result<()> {
    listener::cmd_listen(tool, args, listen_command)
}

/// `listen --project P`, run in <cwd> by <caller>, whose session's inbox is
/// <inbox>.
pub fn listen_command(
    tool: &Tool,
    args: &Args,
    cwd: &Path,
    caller: Option<&Caller>,
    inbox: Option<&Messaging>,
) -> Result<String> {
    let (store, _) = listener::register(tool, args, cwd, caller, inbox, Role::Coordinator)?;
    Ok(format!(
        "This session coordinates project {}. Every 5 minutes builds sends it the new lines of the health report. builds also sends it each implementing agent that ends without landing.\n",
        store.project
    ))
}

#[cfg(test)]
#[path = "coordinator_tests.rs"]
mod tests;
