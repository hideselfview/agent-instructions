//! A job's place in the token pool of the host its commands run on
//! (token_pool.rs): the FIFO its commands take core tokens from, and the
//! connection that keeps it joined while the job's process runs.
//!
//! The job's builds process makes the FIFO in the pool's jobs folder, holds
//! it open, and joins the pool over the pool's socket with the time the job
//! started (`Joined::join`). Its commands get the FIFO in `BUILDS_TOKENS`,
//! and as make's jobserver in `MAKEFLAGS` and `CARGO_MAKEFLAGS`, which cargo
//! and rustc read (`Joined::variables`). A command that runs inside a job
//! that has a FIFO already, such as a `builds cargo` a step runs, uses the
//! job's FIFO and joins nothing (`Tokens::of_env`).
//!
//! When the pool's connection closes while the job runs, as when `builds
//! install` starts a pool of new code, a thread of the job joins the new
//! pool with the same FIFO and start, so the job keeps its place in line.
//! The tokens the job's processes hold then are no token of the new pool's,
//! and run beside its tokens until they come back.
//!
//! A job whose commands run on a host other than this Mac joins that host's
//! pool: it runs them there under `builds token-pool join` with its start
//! (`joined_there`, `cmd_join`).

use std::io::{BufRead, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;

/// The variable that names a job's FIFO.
pub const VARIABLE: &str = "BUILDS_TOKENS";

/// How long a job waits for its host's pool to answer before it fails: as
/// long as a pool that `builds install` starts again takes to listen.
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

/// How long a job waits between two tries to reach its host's pool.
const TRY_EVERY: Duration = Duration::from_millis(250);

/// The variables that give a job's commands the FIFO at <fifo>: itself, and
/// make's jobserver for make-style tools.
pub fn variables_of(fifo: &Path) -> [(&'static str, String); 3] {
    let path = fifo.display();
    [
        (VARIABLE, path.to_string()),
        ("MAKEFLAGS", format!("--jobserver-auth=fifo:{path}")),
        (
            "CARGO_MAKEFLAGS",
            format!("-j --jobserver-auth=fifo:{path}"),
        ),
    ]
}

/// The milliseconds since 1970 now.
pub fn now_ms() -> i64 {
    (crate::job_claim::now_nanos() / 1_000_000) as i64
}

/// The FIFO of the job that started this process, when one did: the path
/// in `VARIABLE`, as <env> reads the environment.
pub fn inherited(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Result<Option<PathBuf>> {
    Ok(crate::cargo_place::text_variable(env, VARIABLE)?
        .filter(|path| !path.is_empty())
        .map(PathBuf::from))
}

/// A job joined to its host's pool, until the value drops.
pub struct Joined {
    fifo: PathBuf,
    /// The job's own descriptor of its FIFO, which keeps the tokens in it
    /// while the pool starts again.
    _own: std::fs::File,
    ending: Arc<AtomicBool>,
    /// The connection the keeper waits on now, which the drop shuts down.
    connection: Arc<Mutex<UnixStream>>,
    keeper: Option<std::thread::JoinHandle<()>>,
}

/// Each FIFO this process makes gets a number of its own.
static MADE: AtomicU64 = AtomicU64::new(0);

impl Joined {
    /// Joins the job <what>, which started at <started_ms>, to the pool of
    /// this host, whose folder is <pool> (`Places::token_pool`). Fails when
    /// no pool answers within `ANSWER_WITHIN`.
    pub fn join(pool: &Path, started_ms: i64, what: &str) -> Result<Joined> {
        let jobs = crate::token_pool::jobs_dir(pool);
        std::fs::create_dir_all(&jobs).context(|| format!("creating {}", jobs.display()))?;
        let fifo = jobs.join(format!(
            "{}.{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::SeqCst)
        ));
        make_fifo(&fifo)?;
        let own = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&fifo)
            .context(|| format!("opening {}", fifo.display()))?;
        let socket = crate::token_pool::socket(pool);
        let line = crate::token_pool_serve::join_line(started_ms, std::process::id(), &fifo, what);
        let stream = match connect(&socket, &line, Instant::now() + ANSWER_WITHIN) {
            Ok(stream) => stream,
            Err(error) => {
                crate::whole_file::remove_if_present(&fifo)?;
                return Err(error);
            }
        };
        let connection = Arc::new(Mutex::new(
            stream
                .try_clone()
                .context(|| format!("keeping {}", socket.display()))?,
        ));
        let ending = Arc::new(AtomicBool::new(false));
        let keeper = {
            let (ending, connection) = (ending.clone(), connection.clone());
            std::thread::spawn(move || keep(stream, &socket, &line, &ending, &connection))
        };
        Ok(Joined {
            fifo,
            _own: own,
            ending,
            connection,
            keeper: Some(keeper),
        })
    }

    /// The job's FIFO.
    pub fn fifo(&self) -> &Path {
        &self.fifo
    }

    /// The variables that give the job's commands its FIFO.
    pub fn variables(&self) -> [(&'static str, String); 3] {
        variables_of(&self.fifo)
    }
}

impl Drop for Joined {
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
                "builds could not close this job's connection to the token pool: {error}"
            ));
        }
        if let Some(keeper) = self.keeper.take()
            && keeper.join().is_err()
        {
            note("the thread that keeps this job in the token pool panicked");
        }
        if let Err(error) = crate::whole_file::remove_if_present(&self.fifo) {
            note(format!(
                "builds could not delete this job's FIFO {}: {}",
                self.fifo.display(),
                error.text()
            ));
        }
    }
}

/// Makes a FIFO at <path>, which only this user reads and writes.
fn make_fifo(path: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())
        .context(|| format!("naming {}", path.display()))?;
    // SAFETY: mkfifo reads the path, a C string that lives through the call.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
        fail!(
            "making the FIFO {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

/// Connects to the pool at <socket> and joins with <line>, trying again
/// while no pool listens, until <deadline>. Fails when the pool refuses.
fn connect(socket: &Path, line: &str, deadline: Instant) -> Result<UnixStream> {
    loop {
        match try_join(socket, line) {
            Ok(Some(stream)) => return Ok(stream),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(TRY_EVERY),
            Ok(None) => fail!(
                "no token pool answers on {}: `builds install` on this Mac, and `builds host setup` for another host, start it",
                socket.display()
            ),
            Err(error) => return Err(error),
        }
    }
}

/// Joins the pool at <socket> with <line>; None when no pool listens there.
fn try_join(socket: &Path, line: &str) -> Result<Option<UnixStream>> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(error) => fail!(
            "connecting to the token pool at {}: {error}",
            socket.display()
        ),
    };
    let what = || format!("joining the token pool at {}", socket.display());
    stream.set_read_timeout(Some(ANSWER_WITHIN)).context(what)?;
    stream.write_all(line.as_bytes()).context(what)?;
    let mut answer = String::new();
    std::io::BufReader::new(&stream)
        .read_line(&mut answer)
        .context(what)?;
    if let Some(why) = answer.strip_prefix("refused ") {
        fail!(
            "the token pool at {} refused this job: {}",
            socket.display(),
            why.trim()
        );
    }
    if !answer.starts_with("joined ") {
        fail!(
            "the token pool at {} answered {:?} to a join",
            socket.display(),
            answer.trim()
        );
    }
    stream.set_read_timeout(None).context(what)?;
    Ok(Some(stream))
}

/// Waits on the job's connection <stream> until it closes, and joins the
/// pool again with <line> each time the pool closes it, until <ending>.
fn keep(
    mut stream: UnixStream,
    socket: &Path,
    line: &str,
    ending: &AtomicBool,
    connection: &Mutex<UnixStream>,
) {
    loop {
        let mut buffer = [0u8; 64];
        // The pool sends nothing after the join: the read returns at the
        // connection's end, or when the job's drop shuts it down.
        while matches!(std::io::Read::read(&mut stream, &mut buffer), Ok(got) if got > 0) {}
        if ending.load(Ordering::SeqCst) {
            return;
        }
        note(format!(
            "the token pool at {} closed this job's connection; builds joins it again",
            socket.display()
        ));
        stream = loop {
            if ending.load(Ordering::SeqCst) {
                return;
            }
            match try_join(socket, line) {
                Ok(Some(stream)) => break stream,
                Ok(None) => std::thread::sleep(TRY_EVERY),
                Err(error) => {
                    note(format!(
                        "builds could not join this job to the token pool again: {}",
                        error.text()
                    ));
                    std::thread::sleep(TRY_EVERY);
                }
            }
        };
        match stream.try_clone() {
            Ok(clone) => {
                *connection.lock().expect("no thread panicked holding it") = clone;
            }
            Err(error) => note(format!(
                "builds cannot close this job's new connection to the token pool when it ends: {error}"
            )),
        }
        // A drop that shut the old connection down while the join ran
        // finds this one open: shut it down for it.
        if ending.load(Ordering::SeqCst) {
            return;
        }
    }
}

/// A token that this process holds from a job's FIFO until the value drops:
/// the one make's protocol leaves to the first process of a job, which the
/// builds process that runs cargo takes for cargo (token_pool.rs).
pub struct Implicit {
    file: std::fs::File,
    byte: u8,
}

impl Implicit {
    /// Takes a token from the FIFO at <fifo>, waiting while it is empty.
    /// Fails once this process gets a stop signal.
    pub fn take(fifo: &Path) -> Result<Implicit> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(fifo)
            .context(|| format!("opening the job's FIFO {}", fifo.display()))?;
        loop {
            crate::lock::refuse_when_stopped("waited for a core token")?;
            let mut byte = 0u8;
            // SAFETY: reads at most one byte into <byte>, without waiting.
            let got = unsafe { libc::read(file.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) };
            if got == 1 {
                return Ok(Implicit { file, byte });
            }
            let error = std::io::Error::last_os_error();
            if got < 0 && error.kind() != std::io::ErrorKind::WouldBlock {
                fail!("reading a token from {}: {error}", fifo.display());
            }
            let mut wait = libc::pollfd {
                fd: file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // A stop signal ends the poll early. The poll also ends after a
            // second, so that a signal that came between the check above
            // and the poll ends the wait then.
            // SAFETY: polls one open descriptor.
            unsafe { libc::poll(&mut wait, 1, 1000) };
        }
    }
}

impl Drop for Implicit {
    fn drop(&mut self) {
        // SAFETY: writes the byte this process read back into the FIFO.
        let wrote =
            unsafe { libc::write(self.file.as_raw_fd(), (&self.byte as *const u8).cast(), 1) };
        if wrote != 1 {
            note(format!(
                "builds could not give a core token back to its job's FIFO: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
}

/// Where a job's commands take their tokens from: a FIFO this process joined
/// to its host's pool, or the FIFO of the job that started this process.
pub enum Tokens {
    Joined(Joined),
    Inherited(PathBuf),
}

impl Tokens {
    /// The FIFO of the job that started this process, as <env> reads the
    /// environment, else a FIFO of the job <what>, which started at
    /// <started_ms>, joined to the pool of this host whose folder is <pool>.
    pub fn of_env(
        pool: &Path,
        env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
        started_ms: i64,
        what: &str,
    ) -> Result<Tokens> {
        match inherited(env)? {
            Some(fifo) => Ok(Tokens::Inherited(fifo)),
            None => Ok(Tokens::Joined(Joined::join(pool, started_ms, what)?)),
        }
    }

    /// The FIFO.
    pub fn fifo(&self) -> &Path {
        match self {
            Tokens::Joined(joined) => joined.fifo(),
            Tokens::Inherited(fifo) => fifo,
        }
    }

    /// The variables that give the job's commands the FIFO.
    pub fn variables(&self) -> [(&'static str, String); 3] {
        variables_of(self.fifo())
    }
}

/// The words that run <command> on a host joined to that host's pool, as
/// the job <what> that started at <started_ms> (`cmd_join`): a job whose
/// commands run on another host joins there, where they take their tokens.
pub fn joined_there(started_ms: i64, what: &str, command: Vec<String>) -> Vec<String> {
    [
        "builds",
        "token-pool",
        "join",
        "--started",
        &started_ms.to_string(),
        "--what",
        &crate::text::one_line(what),
        "--",
    ]
    .map(String::from)
    .into_iter()
    .chain(command)
    .collect()
}

/// `builds token-pool join --started <ms> --what <text> -- <command>...`:
/// joins this host's pool as the job <text> that started at <ms>, runs the
/// command in its process group with the job's FIFO in its environment, and
/// exits with the command's status. The job leaves the pool when this
/// process ends.
pub fn cmd_join(places: &crate::places::Places, args: &crate::args::Args) -> Result<()> {
    let usage = || {
        crate::fail::Fail::Message(
            crate::command::Command::TokenPool(crate::command::pool::Join).usage_text(),
        )
    };
    let words = args.positional();
    let Some(("--", command)) = words
        .split_first()
        .map(|(first, rest)| (first.as_str(), rest))
    else {
        return Err(usage());
    };
    if command.is_empty() {
        return Err(usage());
    }
    let started = args.require("started")?;
    let Ok(started_ms) = started.parse() else {
        fail!("--started is {started:?}, not milliseconds since 1970");
    };
    crate::lock::end_on_stop_signals();
    let joined = Joined::join(&places.token_pool, started_ms, args.require("what")?)?;
    let mut start = std::process::Command::new(&command[0]);
    start.args(&command[1..]).envs(joined.variables());
    let ran = crate::lock::run_in_group(start, &command[0]);
    drop(joined);
    match ran {
        Ok(crate::lock::Ran::Finished) => Ok(()),
        Ok(crate::lock::Ran::Stopped) => fail!("{} was stopped for a takeover", command[0]),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "token_pool_job_tests.rs"]
mod tests;
