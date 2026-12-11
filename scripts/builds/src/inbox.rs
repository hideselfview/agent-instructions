//! Notifications to a saved Codex thread or to a Claude Code inbox.
//!
//! A Claude Code session with
//! cross-session messaging binds an inbox socket and gives its commands the
//! socket's path and a per-session token in its environment
//! (CLAUDE_CODE_MESSAGING_SOCKET and CLAUDE_CODE_MESSAGING_TOKEN). builds keeps
//! the inbox of a session it tells something later: the design session that listens
//! for publish requests (lists/publish.rs) and the judge (review/judge.rs).
//!
//! The token is a per-session secret. It lives in the store's tables and in
//! the `Messaging` that carries it to a send. No type here serializes it,
//! `Messaging`'s `Debug` leaves it out, and no message, log line or page names
//! it.
//!
//! The socket protocol is Claude Code's cross-session messaging
//! (https://code.claude.com/docs/en/cross-session-messaging.md, "The session's
//! inbox socket"): a connection to the socket, an optional first line
//! `{"type":"auth","token":"<token>"}`, then one newline-ended JSON line per
//! message. The docs give the auth line; the message line,
//! `{"type":"user","message":{"role":"user","content":"<text>"}}`, comes from
//! Claude Code's own help text and was tried against a live session.

use std::io::{ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::ack::agent::ThreadId;
use crate::fail;
use crate::fail::Result;

mod codex;

/// How long a write to the socket may wait. A session that is busy still
/// reads its inbox between its tool calls, so a send that stalls is a fault.
const SEND_WAIT: Duration = Duration::from_secs(10);

/// The destination a session registered for messages.
#[derive(Clone, PartialEq, Eq)]
pub enum Messaging {
    Claude(ClaudeInbox),
    Codex(ThreadId),
}

#[derive(Clone, PartialEq, Eq)]
pub struct ClaudeInbox {
    socket: String,
    token: Option<String>,
}

impl std::fmt::Debug for Messaging {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (runtime, address, _) = self.stored();
        f.debug_struct("Messaging")
            .field("runtime", &runtime)
            .field("address", &address)
            .finish()
    }
}

impl Messaging {
    pub fn new(socket: &str, token: Option<&str>) -> Result<Messaging> {
        if !socket.starts_with('/') {
            fail!("CLAUDE_CODE_MESSAGING_SOCKET is not an absolute path");
        }
        Ok(Messaging::Claude(ClaudeInbox {
            socket: socket.to_string(),
            token: token.filter(|t| !t.trim().is_empty()).map(str::to_string),
        }))
    }

    /// The runtime and address stored by the caller's table, with a token
    /// only for a Claude inbox that uses one.
    pub fn stored(&self) -> (&str, &str, Option<&str>) {
        match self {
            Self::Claude(inbox) => ("claude", &inbox.socket, inbox.token.as_deref()),
            Self::Codex(thread) => ("codex", thread.id(), None),
        }
    }

    pub fn restore(runtime: &str, address: &str, token: Option<&str>) -> Result<Self> {
        match (runtime, token) {
            ("claude", token) => Self::new(address, token),
            ("codex", None) => Ok(Self::Codex(ThreadId::parse(address)?)),
            _ => {
                fail!("builds could not read a stored session destination for runtime {runtime:?}")
            }
        }
    }

    /// The address of the caller's own thread.
    pub fn for_session(session: &crate::ack::agent::Session) -> Result<Option<Self>> {
        Ok(Destinations::for_session(session)?.map(|destinations| destinations.this_thread()))
    }
}

/// The destination of a recording agent: a Claude session's one inbox, or a
/// Codex worker's own thread.
pub enum Destinations {
    Shared(Messaging),
    Codex { thread: ThreadId },
}

impl Destinations {
    /// The destinations of the session that runs this command: its Codex
    /// threads, or the inbox its Claude Code shell names, if any.
    pub fn for_session(session: &crate::ack::agent::Session) -> Result<Option<Self>> {
        use crate::ack::agent::{Identity, Session};
        match session {
            Session::Codex { .. } => match session.identity()? {
                Some(Identity::Codex { thread, .. }) => Ok(Some(Self::Codex { thread })),
                _ => Ok(None),
            },
            Session::Claude { inbox, .. } => match inbox {
                Some(Ok(inbox)) => Ok(Some(Self::Shared(inbox.clone()))),
                Some(Err(why)) => fail!("{why}"),
                None => Ok(None),
            },
            Session::InvalidClaude => {
                session.claude()?;
                Ok(None)
            }
            Session::Terminal => Ok(None),
        }
    }

    pub fn this_thread(&self) -> Messaging {
        match self {
            Self::Shared(inbox) => inbox.clone(),
            Self::Codex { thread } => Messaging::Codex(thread.clone()),
        }
    }
}

/// The three endpoint columns held by a domain's registration table.
pub struct StoredEndpoint(String, String, Option<String>);

impl StoredEndpoint {
    pub fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self(row.get(0)?, row.get(1)?, row.get(2)?))
    }

    pub fn restore(self) -> Result<Messaging> {
        Messaging::restore(&self.0, &self.1, self.2.as_deref())
    }
}

/// Whether a message reached the inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Delivered,
    /// Codex accepted the message but could not wake the thread.
    Queued,
    /// Nothing listens on the socket: the session ended.
    Gone,
}

impl Sent {
    pub fn resume_notice(self) -> &'static str {
        match self {
            Self::Queued => "Codex queued the message but could not resume the receiving thread. ",
            Self::Delivered | Self::Gone => "",
        }
    }
}

/// Programs and state that reach registered sessions.
#[derive(Clone, Debug)]
pub struct Sessions {
    /// Claude Code's record of its running sessions
    /// (`Places::claude_sessions`).
    pub claude: std::path::PathBuf,
    /// The system whose Codex CLI delivers and checks registered thread
    /// notifications.
    pub system: crate::system::System,
}

impl Sessions {
    /// The sessions that run in <places>' home, reached with <system>'s
    /// programs.
    pub fn of(places: &crate::places::Places, system: &crate::system::System) -> Sessions {
        Sessions {
            claude: places.claude_sessions(),
            system: system.clone(),
        }
    }

    pub fn send(&self, to: &Messaging, text: &str) -> Result<Sent> {
        match to {
            Messaging::Claude(inbox) => send_claude(inbox, text),
            Messaging::Codex(thread) => codex::queue(thread, &self.codex()?, text),
        }
    }

    pub fn codex_can_resume(&self, thread: &ThreadId) -> Result<bool> {
        codex::exists(thread, &self.codex()?)
    }

    /// Whether a message to <to>, the inbox that Claude Code session or Codex
    /// thread <session> registered, reaches it now: the Claude Code session is
    /// among <running> (`claude_sessions::running_now`), or the Codex thread
    /// can be resumed.
    pub fn reaches(
        &self,
        to: &Messaging,
        session: &str,
        running: &[crate::claude_sessions::Running],
    ) -> Result<bool> {
        match to {
            Messaging::Claude(_) => Ok(running.iter().any(|run| run.session_id == session)),
            Messaging::Codex(thread) => self.codex_can_resume(thread),
        }
    }

    fn codex(&self) -> Result<std::path::PathBuf> {
        self.system.path(crate::system::Program::Codex)
    }
}

/// A connection to <to>'s socket; None when nothing listens on it, since the
/// session ended.
fn connect_claude(to: &ClaudeInbox) -> Result<Option<UnixStream>> {
    // A test never reaches a live session: it sends only to a socket in a
    // test's scratch folder.
    #[cfg(test)]
    if !crate::testing::in_scratch(std::path::Path::new(&to.socket)) {
        fail!(
            "a test sent to {}, which is in no test's scratch folder: a test never reaches a live session",
            to.socket
        );
    }
    match UnixStream::connect(&to.socket) {
        Ok(stream) => Ok(Some(stream)),
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(error) => fail!("connecting to the session's inbox: {error}"),
    }
}

impl Messaging {
    /// Whether <self> is a Claude Code socket that takes no connection, which
    /// its session's running does not tell (`Sessions::reaches`). A Codex
    /// thread has none: `reaches` asks Codex whether it resumes. Sends
    /// nothing.
    pub fn socket_gone(&self) -> Result<bool> {
        match self {
            Messaging::Claude(inbox) => Ok(connect_claude(inbox)?.is_none()),
            Messaging::Codex(_) => Ok(false),
        }
    }
}

fn send_claude(to: &ClaudeInbox, text: &str) -> Result<Sent> {
    let Some(mut stream) = connect_claude(to)? else {
        return Ok(Sent::Gone);
    };
    let wrote = (|| -> std::io::Result<()> {
        stream.set_write_timeout(Some(SEND_WAIT))?;
        if let Some(token) = &to.token {
            writeln!(
                stream,
                "{}",
                serde_json::json!({ "type": "auth", "token": token })
            )?;
        }
        writeln!(
            stream,
            "{}",
            serde_json::json!({ "type": "user", "message": { "role": "user", "content": text } })
        )?;
        stream.flush()?;
        stream.shutdown(std::net::Shutdown::Write)
    })();
    match wrote {
        Ok(()) => Ok(Sent::Delivered),
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(Sent::Gone),
        Err(error) => fail!("sending to the session's inbox: {error}"),
    }
}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
