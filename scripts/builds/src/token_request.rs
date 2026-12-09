//! A request for one core token over the token pool's socket
//! (token_pool.rs): how the compiler wrapper (rustc_wrapper.rs) takes the
//! token of each crate it compiles.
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
//! takes no token, as `builds token` does. A pool that stops while a request
//! waits, as when `builds install` starts a pool of new code, ends the
//! connection; the wrapper then asks again, as the job joins the new pool
//! again, for as long as `ANSWER_WITHIN`.

use std::io::{BufRead, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};

/// How long a request tries again while no pool or job answers: as long as a
/// job takes to join a pool that `builds install` started again.
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

/// How long a request waits between two tries.
const TRY_EVERY: Duration = Duration::from_millis(250);

/// One token of a job, until the value drops.
pub struct Held {
    _connection: UnixStream,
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
    /// The pool is away or lost the request, for this reason.
    Again(String),
}

/// Takes one token of the job whose FIFO is <fifo>, waiting until the pool
/// grants it. None when no pool listens beside the FIFO. Fails when the pool
/// refuses the job, or does not answer within `ANSWER_WITHIN`.
pub fn take(fifo: &Path) -> Result<Option<Held>> {
    let Some(socket) = crate::token_pool::socket_of_fifo(fifo) else {
        return Ok(None);
    };
    if !socket.exists() {
        return Ok(None);
    }
    let line = crate::token_pool_serve::take_line(fifo);
    let mut failing: Option<Instant> = None;
    loop {
        match try_take(&socket, &line)? {
            Tried::Granted(connection) => {
                return Ok(Some(Held {
                    _connection: connection,
                }));
            }
            Tried::Again(why) => {
                let since = *failing.get_or_insert_with(Instant::now);
                if since.elapsed() >= ANSWER_WITHIN {
                    fail!(
                        "the token pool at {} did not grant a token for {}: {why}",
                        socket.display(),
                        fifo.display()
                    );
                }
                std::thread::sleep(TRY_EVERY);
            }
        }
    }
}

/// Asks the pool at <socket> with <line> and waits for its answer.
fn try_take(socket: &Path, line: &str) -> Result<Tried> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(Tried::Again(format!("no pool listens: {error}")));
        }
        Err(error) => fail!(
            "connecting to the token pool at {}: {error}",
            socket.display()
        ),
    };
    let what = || format!("asking the token pool at {} for a token", socket.display());
    stream.write_all(line.as_bytes()).context(what)?;
    let mut answer = String::new();
    // The wait has no limit: a younger job's request waits as long as older
    // jobs have work.
    let read = std::io::BufReader::new(&stream).read_line(&mut answer);
    match read {
        Ok(0) => return Ok(Tried::Again("the pool ended the request".to_string())),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {
            return Ok(Tried::Again(format!("the pool ended the request: {error}")));
        }
        Err(error) => fail!("{}: {error}", what()),
    }
    let answer = answer.trim();
    if answer == "granted" {
        return Ok(Tried::Granted(stream));
    }
    match answer.strip_prefix("refused ") {
        // The job joins a pool again after the pool started again.
        Some(why) if why.starts_with("no job joined") => Ok(Tried::Again(why.to_string())),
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

#[cfg(test)]
#[path = "token_request_tests.rs"]
mod tests;
