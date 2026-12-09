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

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::Result;
use crate::token_pool_link::{Again, Answer, Away, Kept, TRY_EVERY};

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
    Granted(UnixStream),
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
    Ok(match take_unless_stopped(fifo, &Stop::default())? {
        Taken::Held(held) => Some(held),
        Taken::NoPool => None,
        Taken::Stopped => unreachable!("nothing stops the request"),
    })
}

/// What a request that another thread may stop got.
pub enum Taken {
    Held(Held),
    /// No pool listens beside the FIFO: the compile runs with no token.
    NoPool,
    /// The other thread stopped the request before the pool granted it.
    Stopped,
}

/// What lets another thread stop a request that waits (`take_unless_stopped`).
#[derive(Default)]
pub struct Stop {
    /// Whether `stop` came, and the connection the request waits on, which
    /// `stop` shuts down: one lock, so that a connection shown after the
    /// stop is shut down too.
    state: Mutex<(bool, Option<UnixStream>)>,
}

impl Stop {
    /// Ends the request's wait: the pool's answer can no longer reach it.
    pub fn stop(&self) {
        let mut state = self.state.lock().expect("no thread panicked holding it");
        state.0 = true;
        if let Some(stream) = state.1.take() {
            shut(&stream);
        }
    }

    fn stopped(&self) -> bool {
        self.state.lock().expect("no thread panicked holding it").0
    }

    /// Whether the request keeps the token the pool granted: no stop came,
    /// and none can end the connection from now on.
    fn keep(&self) -> bool {
        let mut state = self.state.lock().expect("no thread panicked holding it");
        state.1 = None;
        !state.0
    }

    /// Keeps <stream>, the connection the request now waits on, for `stop`,
    /// or shuts it down when the stop came first.
    fn show(&self, stream: UnixStream) {
        let mut state = self.state.lock().expect("no thread panicked holding it");
        if state.0 {
            shut(&stream);
        } else {
            state.1 = Some(stream);
        }
    }
}

/// Shuts down a request's connection. One that the pool already ended has
/// nothing left to shut down, which is no failure.
fn shut(stream: &UnixStream) {
    if let Err(error) = stream.shutdown(std::net::Shutdown::Both)
        && error.kind() != std::io::ErrorKind::NotConnected
    {
        crate::output::note(format!(
            "builds could not end a request for a token: {error}"
        ));
    }
}

/// `take`, which ends without a token once another thread calls
/// <stop>'s `Stop::stop`.
pub fn take_unless_stopped(fifo: &Path, stop: &Stop) -> Result<Taken> {
    let Some(socket) = crate::token_pool::socket_of_fifo(fifo) else {
        return Ok(Taken::NoPool);
    };
    if !socket.exists() {
        return Ok(Taken::NoPool);
    }
    let line = crate::token_pool_serve::take_line(fifo);
    let mut away = Away::default();
    loop {
        if stop.stopped() {
            return Ok(Taken::Stopped);
        }
        let why = match try_take(&socket, &line, &|stream| stop.show(stream))? {
            // A token granted after the stop goes back as its connection
            // drops here.
            Tried::Granted(_) if !stop.keep() => return Ok(Taken::Stopped),
            Tried::Granted(connection) => {
                let keep = crate::token_pool_serve::keep_line(fifo);
                let kept = Kept::new(connection, socket, "a compile's token", move |socket| {
                    try_keep(socket, &keep)
                })?;
                return Ok(Taken::Held(Held { _connection: kept }));
            }
            Tried::Lost(_) if stop.stopped() => return Ok(Taken::Stopped),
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

/// Whether the pool's refusal <why> says that the request's job has not
/// joined it, as when the pool started again and the job joins it again.
fn not_joined_yet(why: &str) -> bool {
    why.starts_with("no job joined")
}

/// Asks the pool at <socket> with <line> and waits for its answer, with no
/// limit: a younger job's request waits as long as older jobs have work.
/// <waiting> gets the connection while the pool has not answered.
fn try_take(socket: &Path, line: &str, waiting: &dyn Fn(UnixStream)) -> Result<Tried> {
    let answer = match crate::token_pool_link::ask_shown(socket, line, None, Some(waiting))? {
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
