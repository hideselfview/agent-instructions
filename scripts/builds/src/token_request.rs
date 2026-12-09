//! A request for core tokens over the token pool's socket (token_pool.rs):
//! how the compiler wrapper (rustc_wrapper.rs) takes the token of each crate
//! it compiles, the C compiler wrapper (cc_wrapper.rs) the token of each
//! compile a build script starts, and `builds token` (token.rs) the tokens
//! of the command it runs.
//!
//! The wrapper learns the job it runs for from `BUILDS_TOKENS`, the FIFO of
//! the job its `builds cargo` run joined, which is in the jobs folder of the
//! pool beside the pool's socket (`token_pool::socket_of_fifo`). It sends the
//! pool a `take` naming the FIFO and what it wants (`token_pool::Want`,
//! `token_pool_serve::take_line`), and waits until the pool answers
//! `granted`, which the pool does for the oldest job's requests first, with
//! all of a request's tokens at once. The tokens are the wrapper's until the
//! `Held` drops, which closes the connection: the kernel closes it too when
//! the wrapper is killed, so a compile that crashes never keeps a token.
//!
//! A process that a `builds token` started borrows that `builds token`'s
//! tokens first: `LENDER` names its request, and the pool lends them to one
//! request at a time while the `builds token` waits for its command
//! (`borrowed_from`).
//!
//! With no `BUILDS_TOKENS`, or no socket beside the job's FIFO, the compile
//! takes no token.
//!
//! A pool that stops, as when `builds install` starts a pool of new code,
//! ends every connection. A request that waits then asks the new pool again,
//! once the job has joined it again (token_pool_job.rs). A `Held` token tells
//! the new pool that the compile holds it, with a `keep` the pool grants at
//! once (token_pool_serve.rs `keep_line`), so the new pool counts it as the
//! job's (token_pool_link.rs `Kept`), with the tokens it borrowed. A request fails only when no pool takes
//! it for `ANSWER_WITHIN` from the moment a pool last had it (`Away`).

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::Result;
use crate::token_pool::Want;
use crate::token_pool_link::{Again, Answer, Away, Kept, TRY_EVERY};

/// How long a request tries again while no pool takes it: as long as a pool
/// that `builds install` starts again may be away.
const ANSWER_WITHIN: Duration = crate::token_pool_service::AWAY_LIMIT;

/// The variable that names the request of the `builds token` whose command
/// a process runs in, whose tokens the process's own requests borrow first
/// (token.rs).
pub const LENDER: &str = "BUILDS_TOKEN_LENDER";

/// The lender of the requests of a process, as <env> reads its environment:
/// `LENDER`, when it is set and not empty.
pub fn borrowed_from(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<String> {
    env(LENDER)
        .and_then(|name| name.into_string().ok())
        .filter(|name| !name.is_empty())
}

/// One token, borrowed first from the lender <env> names (`borrowed_from`):
/// what a compile asks for.
pub fn one_token(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Want {
    Want {
        count: 1,
        lends_as: None,
        borrows_from: borrowed_from(env),
    }
}

/// The tokens of a request, until the value drops.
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
    /// Granted, with the tokens it borrowed.
    Granted(UnixStream, u32),
    /// A pool took the request and ended it, for this reason: it stopped.
    Lost(String),
    /// No pool took the request, for this reason: none listens, or the job
    /// has not joined the pool that listens yet.
    Away(String),
}

/// Takes <want>'s tokens of the job whose FIFO is <fifo>, waiting until
/// the pool grants them. None when no pool listens beside the FIFO. Fails
/// when the pool refuses the request, or when no pool takes it for
/// `ANSWER_WITHIN`.
pub fn take(fifo: &Path, want: &Want) -> Result<Option<Held>> {
    Ok(match take_unless_stopped(fifo, want, &Stop::new()?)? {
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

/// What lets another thread stop a request that waits (`take_unless_stopped`):
/// a flag, and a pipe whose byte wakes the request's wait for the pool's
/// answer, so the request ends its own wait on its own connection.
pub struct Stop {
    stopped: AtomicBool,
    wake_read: OwnedFd,
    wake_write: OwnedFd,
}

impl Stop {
    /// A stop that has not come.
    pub fn new() -> Result<Stop> {
        let mut fds = [0; 2];
        // SAFETY: pipe writes two descriptors into the array it is given.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            fail!(
                "making the pipe that stops a request: {}",
                std::io::Error::last_os_error()
            );
        }
        // SAFETY: pipe made both descriptors, which nothing else owns.
        let (wake_read, wake_write) =
            unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        // A process that holds a `Stop` while it runs a command, as `builds
        // token` does, gives the command neither end.
        for end in [&wake_read, &wake_write] {
            if let Err(error) = crate::flock::close_on_exec(end.as_raw_fd()) {
                fail!("marking the pipe that stops a request close-on-exec: {error}");
            }
        }
        Ok(Stop {
            stopped: AtomicBool::new(false),
            wake_read,
            wake_write,
        })
    }

    /// Ends the request: it takes no token from now on, and a wait for the
    /// pool's answer ends.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        // SAFETY: writes one byte from a buffer that lives through the call.
        // A pipe that holds bytes already wakes the request all the same.
        unsafe { libc::write(self.wake_write.as_raw_fd(), [0u8].as_ptr().cast(), 1) };
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// `take`, which ends without a token once another thread calls
/// <stop>'s `Stop::stop`.
pub fn take_unless_stopped(fifo: &Path, want: &Want, stop: &Stop) -> Result<Taken> {
    let Some(socket) = crate::token_pool::socket_of_fifo(fifo) else {
        return Ok(Taken::NoPool);
    };
    if !socket.exists() {
        return Ok(Taken::NoPool);
    }
    let line = crate::token_pool_serve::take_line(fifo, want);
    let mut away = Away::default();
    loop {
        if stop.stopped() {
            return Ok(Taken::Stopped);
        }
        let why = match try_take(&socket, &line, Some(stop.wake_read.as_raw_fd()))? {
            // A token granted after the stop goes back as its connection
            // drops here.
            Tried::Granted(..) if stop.stopped() => return Ok(Taken::Stopped),
            Tried::Granted(connection, borrowed) => {
                let keep = crate::token_pool_serve::keep_line(fifo, want, borrowed);
                let kept = Kept::new(connection, socket, "a request's tokens", move |socket| {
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

/// Takes one more token of the job whose FIFO is <fifo> only if the pool
/// has one free for the job at its next look (`try_line`): None when the
/// pool answers `busy`. Fails, saying why, when no pool answers the try or
/// the pool refuses it.
pub fn take_if_free(fifo: &Path) -> Result<Option<Held>> {
    let Some(socket) = crate::token_pool::socket_of_fifo(fifo) else {
        fail!("{} is in no token pool's folder", fifo.display());
    };
    let line = crate::token_pool_serve::try_line(fifo);
    let answer = match crate::token_pool_link::ask(&socket, &line, Some(ANSWER_WITHIN))? {
        Answer::Answered(stream, answer)
            if crate::token_pool_serve::parse_granted(&answer).is_some() =>
        {
            let keep = crate::token_pool_serve::keep_line(fifo, &Want::one(), 0);
            let kept = Kept::new(stream, socket, "a tried token", move |socket| {
                try_keep(socket, &keep)
            })?;
            return Ok(Some(Held { _connection: kept }));
        }
        Answer::Answered(_, answer) if answer == "busy" => return Ok(None),
        Answer::Answered(_, answer) => answer,
        Answer::Unreached(why) | Answer::Ended(why) => fail!(
            "the token pool at {} did not answer the try: {why}",
            socket.display()
        ),
    };
    fail!(
        "the token pool at {} answered {answer:?} to a try for a token",
        socket.display()
    )
}

/// Whether the pool's refusal <why> says that the request's job has not
/// joined it, as when the pool started again and the job joins it again.
fn not_joined_yet(why: &str) -> bool {
    why.starts_with("no job joined")
}

/// Asks the pool at <socket> with <line> and waits for its answer, with no
/// limit: a younger job's request waits as long as older jobs have work.
/// A byte on <wake> ends the wait (`Stop`).
fn try_take(socket: &Path, line: &str, wake: Option<RawFd>) -> Result<Tried> {
    let answer = match crate::token_pool_link::ask_unless_woken(socket, line, None, wake)? {
        Answer::Answered(stream, answer) => match crate::token_pool_serve::parse_granted(&answer) {
            Some(borrowed) => return Ok(Tried::Granted(stream, borrowed)),
            None => answer,
        },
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
            "the token pool at {} answered {answer:?} to a request for tokens",
            socket.display()
        ),
    }
}

/// Tells the pool at <socket> with <line> that this process holds tokens
/// that an earlier pool granted, once the job has joined it.
fn try_keep(socket: &Path, line: &str) -> Result<Again> {
    let answer = match crate::token_pool_link::ask(socket, line, Some(ANSWER_WITHIN))? {
        Answer::Answered(stream, answer)
            if crate::token_pool_serve::parse_granted(&answer).is_some() =>
        {
            return Ok(Again::Kept(stream));
        }
        Answer::Answered(_, answer) => answer,
        Answer::Unreached(why) | Answer::Ended(why) => return Ok(Again::NotYet(why)),
    };
    match answer.strip_prefix("refused ") {
        Some(why) if not_joined_yet(why) => Ok(Again::NotYet(why.to_string())),
        _ => fail!(
            "the token pool at {} answered {answer:?} to a process that keeps its tokens",
            socket.display()
        ),
    }
}

#[cfg(test)]
#[path = "token_request_tests.rs"]
mod tests;
