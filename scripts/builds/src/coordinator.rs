//! The coordinator of a project: the standing session that plans work,
//! dispatches agents and keeps work moving. builds tells it what needs it, so
//! no stopped agent or ready branch waits for a coordinator to look.
//!
//! ```text
//! builds coordinator listen --project P [--by WHO]
//! ```
//!
//! `listen` keeps the inbox of the session that runs it (inbox.rs) as the
//! project's coordinator, in place of any earlier one. Only a main session
//! coordinates. builds sends the coordinator a message while its Claude Code
//! session runs or its Codex thread can be resumed (`listening`): each health
//! report that needs action, which the dashboard's daemon has `builds health
//! --to-coordinators` make every 5 minutes (health.rs, daemon/coordinators.rs),
//! and each implementing agent that ends with items that did not land
//! (agent_command.rs). The table is `coordinator.sql`; this is the only code
//! that writes it.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::ack::agent::Caller;
use crate::args::{Args, current_dir};
use crate::claude_sessions::Running;
use crate::db::Sql;
use crate::fail;
use crate::fail::Result;
use crate::inbox::{Messaging, Sent, Sessions, StoredEndpoint};
use crate::lists::Stamp;
use crate::lists::store::Store;
use crate::tool::Tool;

/// The session that coordinates a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coordinator {
    /// Its session id, which is its main agent's id too.
    pub session: String,
    /// The name it listened under.
    pub by: String,
    pub inbox: Messaging,
}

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

/// The session that last listened as the project's coordinator, whether or not
/// it still runs.
pub fn registered(db: &Connection) -> Result<Option<Coordinator>> {
    let row = db
        .query_row(
            "SELECT runtime, address, token, session, by FROM coordinator",
            [],
            |row| {
                Ok((
                    StoredEndpoint::read(row)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()
        .sql()?;
    row.map(|(inbox, session, by)| {
        Ok(Coordinator {
            session,
            by,
            inbox: inbox.restore()?,
        })
    })
    .transpose()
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
    let Some(coordinator) = registered(db)? else {
        return Ok(None);
    };
    let reached = sessions.reaches(&coordinator.inbox, &coordinator.session, running)?;
    Ok(reached.then_some(coordinator))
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

/// The coordinators of <stores> that listen, one for each session, with
/// the projects each coordinates, in the order of <stores>.
pub fn every_listening(
    stores: &[Store],
    sessions: &Sessions,
    running: &[Running],
) -> Result<Vec<Listening>> {
    let mut found: Vec<Listening> = Vec::new();
    for store in stores {
        let Some(coordinator) = listening(&*store.open_existing()?, sessions, running)? else {
            continue;
        };
        match found
            .iter_mut()
            .find(|one| one.coordinator.session == coordinator.session)
        {
            Some(one) => one.projects.push(store.project.clone()),
            None => found.push(Listening {
                coordinator,
                projects: vec![store.project.clone()],
            }),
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

/// Keeps <inbox>, the inbox of <caller>'s session, as the project's
/// coordinator, in place of any earlier one. Refuses an agent that a session
/// dispatched.
pub fn listen(db: &Connection, inbox: &Messaging, caller: &Caller, stamp: &Stamp) -> Result<()> {
    if caller.is_dispatched() {
        fail!(
            "session {} dispatched agent {}, which shares that session's inbox, so builds could not reach the agent: run builds coordinator listen as the main agent of the coordinator's own session",
            caller.session,
            caller.id
        );
    }
    let (runtime, address, token) = inbox.stored();
    db.execute(
        "INSERT OR REPLACE INTO coordinator (singleton, runtime, address, token, session, at, by) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            runtime,
            address,
            token,
            caller.session,
            stamp.at,
            stamp.by
        ],
    )
    .sql()?;
    Ok(())
}

/// `builds coordinator listen`.
pub fn cmd_listen(tool: &Tool, args: &Args) -> Result<()> {
    let said = listen_command(
        tool,
        args,
        &current_dir()?,
        tool.session.caller()?.as_ref(),
        Messaging::for_session(&tool.session)?.as_ref(),
    )?;
    crate::output::answer(said);
    Ok(())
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
    args.exactly(0)?;
    let project = args.require("project")?;
    let Some(caller) = caller else {
        fail!(
            "Run this command from the Codex or Claude Code session that will coordinate the project."
        );
    };
    let Some(inbox) = inbox else {
        fail!(
            "This session cannot receive notifications. Run the command from a Codex thread or a Claude Code session with cross-session messaging."
        );
    };
    let store = Store::named(&tool.places, project)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    store.write(&stamp, "coordinator listen", |db| {
        listen(db, inbox, caller, &stamp)
    })?;
    Ok(format!(
        "This session coordinates project {project}. builds sends it the health report every 5 minutes when something needs action, and each implementing agent that ends without landing.\n"
    ))
}

#[cfg(test)]
#[path = "coordinator_tests.rs"]
mod tests;
