//! A client's connection to its host's token pool (token_pool.rs): one line
//! asked and its answer (`ask`), and a connection the client keeps open
//! while it holds what the pool gave it, which it opens again each time the
//! pool closes it (`Kept`).
//!
//! The pool closes every connection when it stops, as when `builds install`
//! starts a pool of new code, and the new pool knows nothing of them. A job
//! keeps its place by joining the new pool again (token_pool_job.rs), and a
//! compile that holds a granted token tells the new pool that it holds it
//! (token_request.rs), each through a `Kept`.

use std::io::{BufRead, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;

/// How long a client waits between two tries to reach its host's pool.
pub const TRY_EVERY: Duration = Duration::from_millis(250);

/// How one line asked of the pool ended.
pub enum Answer {
    /// The pool answered this line, and the connection stays open.
    Answered(UnixStream, String),
    /// No pool listens.
    Unreached(String),
    /// A pool took the connection and ended it before it answered: it
    /// stopped, or it ended the job whose request this was.
    Ended(String),
}

/// Whether <error> on a connection the pool took says that the pool ended
/// it. macOS refuses a socket option on a connection whose peer has closed
/// it with EINVAL.
fn ended(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
    ) || error.raw_os_error() == Some(libc::EINVAL)
}

/// Connects to the pool at <socket>, sends <line> and reads the answer,
/// waiting for it at most <within>, or with no limit when None.
pub fn ask(socket: &Path, line: &str, within: Option<Duration>) -> Result<Answer> {
    ask_unless_woken(socket, line, within, None)
}

/// `ask`, which, with <wake>, also ends its wait for the answer as soon as
/// the descriptor <wake> has something to read, as `Answer::Ended`: another
/// thread wakes it so (token_request.rs `Stop`).
pub fn ask_unless_woken(
    socket: &Path,
    line: &str,
    within: Option<Duration>,
    wake: Option<std::os::fd::RawFd>,
) -> Result<Answer> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(Answer::Unreached(format!("no pool listens: {error}")));
        }
        Err(error) => fail!(
            "connecting to the token pool at {}: {error}",
            socket.display()
        ),
    };
    let what = || format!("asking the token pool at {}", socket.display());
    match stream.set_read_timeout(within) {
        Ok(()) => {}
        Err(error) if ended(&error) => {
            return Ok(Answer::Ended(format!(
                "the pool ended the connection: {error}"
            )));
        }
        Err(error) => fail!("{}: {error}", what()),
    }
    match stream.write_all(line.as_bytes()) {
        Ok(()) => {}
        Err(error) if ended(&error) => {
            return Ok(Answer::Ended(format!(
                "the pool ended the connection: {error}"
            )));
        }
        Err(error) => fail!("{}: {error}", what()),
    }
    if let Some(wake) = wake {
        use std::os::fd::AsRawFd;
        let mut fds = [
            libc::pollfd {
                fd: stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: <fds> holds two pollfds that live through the call.
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } >= 0 {
                break;
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                fail!("{}: {error}", what());
            }
        }
        if fds[1].revents != 0 && fds[0].revents == 0 {
            return Ok(Answer::Ended("the request was stopped".to_string()));
        }
    }
    let mut answer = String::new();
    match std::io::BufReader::new(&stream).read_line(&mut answer) {
        Ok(0) => return Ok(Answer::Ended("the pool ended the connection".to_string())),
        Ok(_) => {}
        Err(error) if ended(&error) => {
            return Ok(Answer::Ended(format!(
                "the pool ended the connection: {error}"
            )));
        }
        Err(error) => fail!("{}: {error}", what()),
    }
    // A pool that closed the connection after its answer, as it does after
    // a release, leaves the answer standing: the caller sees the end.
    match stream.set_read_timeout(None) {
        Ok(()) => {}
        Err(error) if ended(&error) => {}
        Err(error) => fail!("{}: {error}", what()),
    }
    Ok(Answer::Answered(stream, answer.trim_end().to_string()))
}

/// What one try to open a kept connection again gives.
pub enum Again {
    /// The pool holds the client's place again on this connection.
    Kept(UnixStream),
    /// The pool is away, or not ready for the client yet, for this reason:
    /// try again.
    NotYet(String),
    /// An install holds the pool folder's replacing lock: it waits for the
    /// jobs of the pool of earlier builds, then replaces that pool
    /// (token_pool_service.rs `Replacing`). Wait for the lock, then run the
    /// installed builds in this process's place.
    Replacing(String),
}

/// Since when no pool has taken a request or a placement, while none has.
#[derive(Default)]
pub struct Away {
    since: Option<Instant>,
}

impl Away {
    /// A pool took it and ended it at <now>, as it does when it stops: it was
    /// there until then, so the time away starts at <now>.
    pub fn lost(&mut self, now: Instant) {
        self.since = Some(now);
    }

    /// No pool took it at <now>.
    pub fn unreached(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    /// A pool has it again.
    pub fn back(&mut self) {
        self.since = None;
    }

    /// Whether no pool has had it for `AWAY_LIMIT` at <now>: a pool that
    /// `builds install` starts again is back well within it.
    pub fn too_long(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| {
            now.saturating_duration_since(since) >= crate::token_pool_service::AWAY_LIMIT
        })
    }
}

/// A connection to the pool that a thread keeps open until the value drops:
/// each time the pool closes it, the thread opens it again with its
/// `again`.
pub struct Kept {
    ending: Arc<AtomicBool>,
    /// The connection the thread waits on now, which the drop shuts down.
    connection: Arc<Mutex<UnixStream>>,
    keeper: Option<std::thread::JoinHandle<()>>,
}

impl Kept {
    /// Keeps <stream>, a connection to the pool at <socket> that the pool
    /// holds open for <what> (such as "this job"). Each time the pool
    /// closes it, opens it again with <again> every `TRY_EVERY` until
    /// <again> keeps it, saying the first failure of each time.
    pub fn new(
        stream: UnixStream,
        socket: PathBuf,
        what: &'static str,
        again: impl Fn(&Path) -> Result<Again> + Send + 'static,
    ) -> Result<Kept> {
        let connection = Arc::new(Mutex::new(
            stream
                .try_clone()
                .context(|| format!("keeping {}", socket.display()))?,
        ));
        let ending = Arc::new(AtomicBool::new(false));
        let keeper = {
            let (ending, connection) = (ending.clone(), connection.clone());
            std::thread::spawn(move || keep(stream, &socket, what, &again, &ending, &connection))
        };
        Ok(Kept {
            ending,
            connection,
            keeper: Some(keeper),
        })
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.ending.store(true, Ordering::SeqCst);
        if let Err(error) = self
            .connection
            .lock()
            .expect("no thread panicked holding it")
            .shutdown(std::net::Shutdown::Both)
            && error.kind() != std::io::ErrorKind::NotConnected
        {
            note(format!(
                "builds could not close a connection to the token pool: {error}"
            ));
        }
        if let Some(keeper) = self.keeper.take()
            && keeper.join().is_err()
        {
            note("the thread that keeps a connection to the token pool panicked");
        }
    }
}

/// Waits on <stream> until it closes, and opens it again with <again> each
/// time the pool closes it, until <ending>.
fn keep(
    mut stream: UnixStream,
    socket: &Path,
    what: &str,
    again: &dyn Fn(&Path) -> Result<Again>,
    ending: &AtomicBool,
    connection: &Mutex<UnixStream>,
) {
    loop {
        let mut buffer = [0u8; 64];
        // The pool sends nothing more on a kept connection: the read returns
        // at the connection's end, or when the drop shuts it down.
        while matches!(std::io::Read::read(&mut stream, &mut buffer), Ok(got) if got > 0) {}
        if ending.load(Ordering::SeqCst) {
            return;
        }
        let mut said = false;
        stream = loop {
            if ending.load(Ordering::SeqCst) {
                return;
            }
            let why = match again(socket) {
                Ok(Again::Kept(stream)) => break stream,
                Ok(Again::NotYet(why) | Again::Replacing(why)) => why,
                Err(error) => error.text(),
            };
            if !said {
                note(format!(
                    "the token pool at {} closed the connection of {what}; builds opens it again ({why})",
                    socket.display()
                ));
                said = true;
            }
            std::thread::sleep(TRY_EVERY);
        };
        match stream.try_clone() {
            Ok(clone) => {
                *connection.lock().expect("no thread panicked holding it") = clone;
            }
            Err(error) => note(format!(
                "builds cannot close the new connection of {what} to the token pool when it ends: {error}"
            )),
        }
        // A drop that shut the old connection down while the try ran finds
        // this one open: shut it down for it.
        if ending.load(Ordering::SeqCst) {
            return;
        }
    }
}
