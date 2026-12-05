//! A session that listens for a project in one role: the judge (review/judge.rs)
//! or the coordinator (coordinator.rs). `builds judge listen` and `builds
//! coordinator listen` keep the inbox of the session that runs them (inbox.rs)
//! in the role's table, in place of any earlier one, and builds sends that
//! session the role's messages while it reaches the session (`listening`).
//! Only a session's main agent listens: a dispatched agent shares its
//! session's inbox, so no message reaches it. Each role's table has the same
//! columns, in judge.sql and coordinator.sql.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::ack::agent::Caller;
use crate::args::{Args, current_dir};
use crate::claude_sessions::Running;
use crate::db::Sql;
use crate::fail;
use crate::fail::Result;
use crate::inbox::{Messaging, Sessions, StoredEndpoint};
use crate::lists::Stamp;
use crate::lists::store::Store;
use crate::tool::Tool;

/// A role that one session of a project takes by listening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Judge,
    Coordinator,
}

impl Role {
    /// The table that keeps the role's session.
    fn table(self) -> &'static str {
        match self {
            Role::Judge => "review_judge",
            Role::Coordinator => "coordinator",
        }
    }

    /// The role's name, which is also the command group of its `listen`.
    fn name(self) -> &'static str {
        match self {
            Role::Judge => "judge",
            Role::Coordinator => "coordinator",
        }
    }

    /// What the role's session does to the project.
    fn does(self) -> &'static str {
        match self {
            Role::Judge => "judge",
            Role::Coordinator => "coordinate",
        }
    }
}

/// The session that listens in a role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    /// Its session id, which is its main agent's id too.
    pub session: String,
    /// The name it listened under.
    pub by: String,
    pub inbox: Messaging,
}

impl Listener {
    /// Whether <caller> is this listener: the main agent of its session.
    pub fn is(&self, caller: &Caller) -> bool {
        caller.session == self.session && !caller.is_dispatched()
    }
}

/// The session that last listened in <role>, whether or not it still runs.
pub fn registered(db: &Connection, role: Role) -> Result<Option<Listener>> {
    let row = db
        .query_row(
            &format!(
                "SELECT runtime, address, token, session, by FROM {}",
                role.table()
            ),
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
        Ok(Listener {
            session,
            by,
            inbox: inbox.restore()?,
        })
    })
    .transpose()
}

/// When the session registered in <role> last listened.
pub fn registered_at(db: &Connection, role: Role) -> Result<Option<i64>> {
    db.query_row(&format!("SELECT at FROM {}", role.table()), [], |row| {
        row.get(0)
    })
    .optional()
    .sql()
}

/// The session registered in <role>, while builds reaches it
/// (`Sessions::reaches`). <running> are the Claude Code sessions that run.
pub fn listening(
    db: &Connection,
    role: Role,
    sessions: &Sessions,
    running: &[Running],
) -> Result<Option<Listener>> {
    let Some(listener) = registered(db, role)? else {
        return Ok(None);
    };
    let reached = sessions.reaches(&listener.inbox, &listener.session, running)?;
    Ok(reached.then_some(listener))
}

/// Keeps <inbox>, the inbox of <caller>'s session, as the session in
/// <role>, in place of any earlier one. Refuses an agent that a session
/// dispatched.
pub fn listen(
    db: &Connection,
    role: Role,
    inbox: &Messaging,
    caller: &Caller,
    stamp: &Stamp,
) -> Result<()> {
    if caller.is_dispatched() {
        fail!(
            "session {} dispatched agent {}, which shares that session's inbox, so builds could not reach the agent: run builds {name} listen as the main agent of the {name}'s own session",
            caller.session,
            caller.id,
            name = role.name()
        );
    }
    let (runtime, address, token) = inbox.stored();
    db.execute(
        &format!(
            "INSERT OR REPLACE INTO {} (singleton, runtime, address, token, session, at, by) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)",
            role.table()
        ),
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

/// A `listen` command: what it says, from the arguments, folder, caller and
/// inbox it ran with.
pub type Command = fn(&Tool, &Args, &Path, Option<&Caller>, Option<&Messaging>) -> Result<String>;

/// Runs <command> as the session that runs this program, and prints what it
/// says.
pub fn cmd_listen(tool: &Tool, args: &Args, command: Command) -> Result<()> {
    let said = command(
        tool,
        args,
        &current_dir()?,
        tool.session.caller()?.as_ref(),
        Messaging::for_session(&tool.session)?.as_ref(),
    )?;
    crate::output::answer(said);
    Ok(())
}

/// `builds <role> listen --project P`, run in <cwd> by <caller>, whose
/// session's inbox is <inbox>: keeps the session in <role> and gives the
/// project's store and the write's stamp.
pub fn register(
    tool: &Tool,
    args: &Args,
    cwd: &Path,
    caller: Option<&Caller>,
    inbox: Option<&Messaging>,
    role: Role,
) -> Result<(Store, Stamp)> {
    args.exactly(0)?;
    let project = args.require("project")?;
    let Some(caller) = caller else {
        fail!(
            "Run this command from the Codex or Claude Code session that will {} the project.",
            role.does()
        );
    };
    let Some(inbox) = inbox else {
        fail!(
            "This session cannot receive notifications. Run the command from a Codex thread or a Claude Code session with cross-session messaging."
        );
    };
    let store = Store::named(&tool.places, project)?;
    let stamp = Stamp::resolve(tool.now, args, cwd)?;
    store.write(&stamp, &format!("{} listen", role.name()), |db| {
        listen(db, role, inbox, caller, &stamp)
    })?;
    Ok((store, stamp))
}
