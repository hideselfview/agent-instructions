//! A request for one core token over the token pool's socket
//! (token_pool.rs): how the compiler wrapper (rustc_wrapper.rs) takes the
//! token of each crate it compiles, and the C compiler wrapper
//! (cc_wrapper.rs) the token of each compile a build script starts.
//!
//! The wrapper learns the job it runs for from `BUILDS_TOKENS`, the FIFO of
//! the job its `builds cargo` run joined, which is in the jobs folder of the
//! pool beside the pool's socket (`token_pool::socket_of_fifo`). It sends the
//! pool a `take` naming the FIFO (`token_pool_serve::take_line`), and waits
//! until the pool answers `granted`, which the pool does for the oldest job's
//! requests first. The token is the wrapper's until the `Held` drops, which
//! closes the connection: the kernel closes it too when the wrapper is
//! killed, so a compile that crashes never keeps a token.
//!
//! With no `BUILDS_TOKENS`, or no socket beside the job's FIFO, the compile
//! takes no token, as `builds token` does.
//!
//! A pool that stops, as when `builds install` starts a pool of new code,
//! ends every connection. A request that waits then asks the new pool again,
//! once the job has joined it again (token_pool_job.rs). A `Held` token tells
//! the new pool that the compile holds it, with a `keep` the pool grants at
//! once (token_pool_serve.rs `keep_line`), so the new pool counts it as the
//! job's (token_pool_link.rs `Kept`). A request fails only when no pool takes
//! it for `ANSWER_WITHIN` from the moment a pool last had it (`Away`).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::Result;
use crate::token_pool_link::{Again, Answer, Kept, TRY_EVERY};

/// How long a request tries again while no pool takes it: as long as a pool
/// that `builds install` starts again may be away.
const ANSWER_WITHIN: Duration = crate::token_pool_service::AWAY_LIMIT;

/// One token of a job, until the value drops.
pub struct Held {
    _connection: Kept,
}

/// The FIFO of the job whose pool a process takes tokens from, as <env>
/// reads the environment: `BUILDS_TOKENS`, when it is set and not empty.
pub fn job_fifo(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    env(crate::token_pool_job::VARIABLE)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// How one try to take a token ended.
enum Tried {
    Granted(std::os::unix::net::UnixStream),
    /// A pool took the request and ended it, for this reason: it stopped.
    Lost(String),
    /// No pool took the request, for this reason: none listens, or the job
    /// has not joined the pool that listens yet.
    Away(String),
}

/// Takes one token of the job whose FIFO is <fifo>, waiting until the pool
/// grants it. None when no pool listens beside the FIFO. Fails when the pool
/// refuses the job, or when no pool takes the request for `ANSWER_WITHIN`.
pub fn take(fifo: &Path) -> Result<Option<Held>> {
    let Some(socket) = crate::token_pool::socket_of_fifo(fifo) else {
        return Ok(None);
    };
    if !socket.exists() {
        return Ok(None);
    }
    let line = crate::token_pool_serve::take_line(fifo);
    let mut away = Away::default();
    loop {
        let why = match try_take(&socket, &line)? {
            Tried::Granted(connection) => {
                let keep = crate::token_pool_serve::keep_line(fifo);
                let kept = Kept::new(connection, socket, "a compile's token", move |socket| {
                    try_keep(socket, &keep)
                })?;
                return Ok(Some(Held { _connection: kept }));
            }
            Tried::Lost(why) => {
                away.lost(Instant::now());
                why
            }
            Tried::Away(why) => {
                away.unreached(Instant::now());
                why
            }
        };
        if away.too_long(Instant::now()) {
            fail!(
                "the token pool at {} did not grant a token for {}: {why}",
                socket.display(),
                fifo.display()
            );
        }
        std::thread::sleep(TRY_EVERY);
    }
}

/// Since when no pool has taken a request, while none has.
#[derive(Default)]
struct Away {
    since: Option<Instant>,
}

impl Away {
    /// A pool took the request and ended it at <now>, as it does when it
    /// stops: it was there until then, so the time away starts at <now>.
    fn lost(&mut self, now: Instant) {
        self.since = Some(now);
    }

    /// No pool took the request at <now>.
    fn unreached(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    /// Whether no pool has taken the request for `ANSWER_WITHIN` at <now>.
    fn too_long(&self, now: Instant) -> bool {
        self.since
            .is_some_and(|since| now.saturating_duration_since(since) >= ANSWER_WITHIN)
    }
}

/// Whether the pool's refusal <why> says that the request's job has not
/// joined it, as when the pool started again and the job joins it again.
fn not_joined_yet(why: &str) -> bool {
    why.starts_with("no job joined")
}

/// Asks the pool at <socket> with <line> and waits for its answer, with no
/// limit: a younger job's request waits as long as older jobs have work.
fn try_take(socket: &Path, line: &str) -> Result<Tried> {
    let answer = match crate::token_pool_link::ask(socket, line, None)? {
        Answer::Answered(stream, answer) if answer == "granted" => {
            return Ok(Tried::Granted(stream));
        }
        Answer::Answered(_, answer) => answer,
        Answer::Unreached(why) => return Ok(Tried::Away(why)),
        Answer::Ended(why) => return Ok(Tried::Lost(why)),
    };
    match answer.strip_prefix("refused ") {
        Some(why) if not_joined_yet(why) => Ok(Tried::Away(why.to_string())),
        Some(why) => fail!(
            "the token pool at {} refused the request: {why}",
            socket.display()
        ),
        None => fail!(
            "the token pool at {} answered {answer:?} to a request for a token",
            socket.display()
        ),
    }
}

/// Tells the pool at <socket> with <line> that this compile holds a token
/// that an earlier pool granted, once the job has joined it.
fn try_keep(socket: &Path, line: &str) -> Result<Again> {
    let answer = match crate::token_pool_link::ask(socket, line, Some(ANSWER_WITHIN))? {
        Answer::Answered(stream, answer) if answer == "granted" => {
            return Ok(Again::Kept(stream));
        }
        Answer::Answered(_, answer) => answer,
        Answer::Unreached(why) | Answer::Ended(why) => return Ok(Again::NotYet(why)),
    };
    match answer.strip_prefix("refused ") {
        Some(why) if not_joined_yet(why) => Ok(Again::NotYet(why.to_string())),
        _ => fail!(
            "the token pool at {} answered {answer:?} to a compile that keeps its token",
            socket.display()
        ),
    }
}

#[cfg(test)]
#[path = "token_request_tests.rs"]
mod tests;
