//! `builds token [--count N | --test-threads] -- <command> [<args>...]`:
//! runs a command while it holds N core tokens of its job (the token pool's
//! contract), or a test program while it holds a token for each of its
//! threads (test_threads.rs).
//!
//! The job is the one whose FIFO is in `BUILDS_TOKENS`. This process asks
//! the job's pool for each token over the pool's socket, as a request of the
//! job (token_request.rs), one after the other, waiting until the pool grants
//! each, then runs the command with the same standard streams and
//! environment. Each token stays this process's until it ends: it holds the
//! request's connection open, and the kernel closes the connection when the
//! process ends, by an exit, a signal or SIGKILL, so the pool counts the
//! token as free again however the process ends. A token read from the FIFO
//! instead stays lost when its reader is killed before it writes it back, and
//! the pool then counts it as held by the job until the job ends.
//!
//! A SIGINT, SIGTERM or SIGHUP goes to the command first. One that comes
//! while this process waits for a token ends the wait: it gives back the
//! tokens it got, runs nothing, and exits with 128 plus the signal. It exits
//! with the command's code, or 128 plus the signal that ended the command.
//! With `BUILDS_TOKENS` unset or empty it takes no token and becomes the
//! command (exec); with no pool socket beside the job's FIFO it says so and
//! runs the command with no token, as a compile does.
//!
//! It runs before every other start-up step of builds (main.rs), because
//! the target runner starts it for each test process: it opens no store and reads no
//! configuration. The command stays in this process's process group, so a
//! signal sent to the group reaches it twice, once directly and once passed
//! on.

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::token_request::{Held, Stop, Taken};

/// The command's word after `builds`.
pub const COMMAND: &str = "token";

/// The command's process while it runs; signals go to it.
static CHILD: AtomicI32 = AtomicI32::new(0);
/// The first stop signal this process got, 0 for none.
static STOPPED_BY: AtomicI32 = AtomicI32::new(0);
/// What ends a wait for a token when a stop signal comes.
static STOP: OnceLock<Stop> = OnceLock::new();

const STOP_SIGNALS: [i32; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

const USAGE: &str = "usage: builds token [--count N | --test-threads] -- <command> [<args>...]";

/// How many tokens a run takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tokens {
    /// This many, waiting for each.
    Count(usize),
    /// One, waiting for it, and one more for each further thread of the
    /// test program that the pool has free at once (test_threads.rs).
    TestThreads,
}

/// Runs `builds token` with the words after it; returns the exit code.
pub fn run(words: &[OsString]) -> i32 {
    let (tokens, command) = match parse(words) {
        Ok(parsed) => parsed,
        Err(message) => {
            crate::output::warn(format!("builds token: {message}"));
            return 2;
        }
    };
    let Some(fifo) = crate::token_request::job_fifo(&|name| std::env::var_os(name)) else {
        let error = Command::new(&command[0]).args(&command[1..]).exec();
        return spawn_failed(&command[0], &error);
    };
    let stop = match Stop::new() {
        Ok(stop) => STOP.get_or_init(|| stop),
        Err(error) => {
            crate::output::warn(format!("builds token: {}", error.text()));
            return 1;
        }
    };
    install_handlers();
    let count = match tokens {
        Tokens::Count(count) => count,
        Tokens::TestThreads => 1,
    };
    let held = match take(&fifo, count, stop) {
        Err(error) => {
            crate::output::warn(format!("builds token: taking a token: {}", error.text()));
            return 1;
        }
        Ok(Took::Stopped) => return 128 + STOPPED_BY.load(Ordering::SeqCst),
        Ok(Took::Held(held)) if tokens == Tokens::TestThreads => {
            let code = run_test_program(
                &fifo,
                command,
                std::env::var_os(crate::test_threads::VARIABLE).as_deref(),
                crate::procs::cores(),
            );
            drop(held);
            return code;
        }
        Ok(Took::Held(held)) => held,
        Ok(Took::NoPool) => {
            crate::output::warn(format!(
                "builds token: no token pool listens beside {}; runs {} with no token",
                fifo.display(),
                command[0].to_string_lossy()
            ));
            Vec::new()
        }
    };
    let code = run_command(command, None);
    drop(held);
    code
}

/// What a wait for a process's tokens got.
enum Took {
    /// The tokens the pool granted.
    Held(Vec<Held>),
    /// No pool listens beside the FIFO: the command runs with no token.
    NoPool,
    /// A stop signal came before the pool granted them all: the tokens
    /// granted so far went back.
    Stopped,
}

/// Takes <count> tokens of the job whose FIFO is <fifo>, one request after
/// the other, until <stop> stops the wait.
fn take(fifo: &Path, count: usize, stop: &Stop) -> crate::fail::Result<Took> {
    let mut held = Vec::with_capacity(count);
    while held.len() < count {
        match crate::token_request::take_unless_stopped(fifo, stop)? {
            Taken::Held(token) => held.push(token),
            Taken::NoPool => return Ok(Took::NoPool),
            Taken::Stopped => return Ok(Took::Stopped),
        }
    }
    Ok(Took::Held(held))
}

/// The tokens and the command that <words> name.
fn parse(words: &[OsString]) -> Result<(Tokens, &[OsString]), String> {
    let mut tokens = Tokens::Count(1);
    let mut at = 0;
    while at < words.len() {
        let word = words[at].as_bytes();
        match word {
            b"--" => {
                let command = &words[at + 1..];
                if command.is_empty() {
                    return Err(format!("no command after --\n{USAGE}"));
                }
                return Ok((tokens, command));
            }
            b"--count" => {
                let value = words
                    .get(at + 1)
                    .ok_or(format!("--count needs a number\n{USAGE}"))?;
                tokens = Tokens::Count(number(value)?);
                at += 2;
            }
            _ if word.starts_with(b"--count=") => {
                tokens = Tokens::Count(number(std::ffi::OsStr::from_bytes(&word[8..]))?);
                at += 1;
            }
            _ if word == crate::test_threads::FLAG.as_bytes() => {
                tokens = Tokens::TestThreads;
                at += 1;
            }
            _ => {
                return Err(format!(
                    "expected --count, {} or -- before {}\n{USAGE}",
                    crate::test_threads::FLAG,
                    words[at].to_string_lossy()
                ));
            }
        }
    }
    Err(format!("no -- and command\n{USAGE}"))
}

fn number(word: &std::ffi::OsStr) -> Result<usize, String> {
    crate::test_threads::count(word).ok_or_else(|| {
        format!(
            "--count needs a whole number of at least 1, not {}",
            word.to_string_lossy()
        )
    })
}

extern "C" fn pass_on(signal: libc::c_int) {
    // Only async-signal-safe calls: atomics, write and kill.
    let _ = STOPPED_BY.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
    if let Some(stop) = STOP.get() {
        stop.stop();
    }
    let child = CHILD.load(Ordering::SeqCst);
    if child > 0 {
        unsafe { libc::kill(child, signal) };
    }
}

/// Handlers for the stop signals, which end a wait for a token.
fn install_handlers() {
    for signal in STOP_SIGNALS {
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = pass_on as extern "C" fn(libc::c_int) as usize;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

/// Runs the test program <command> of the job whose FIFO is <fifo>, which
/// holds the run's first token, with a thread for that token and for each
/// more token the pool has free for the job now (test_threads.rs), up to the
/// threads it asks for: its argument, else <set> (`RUST_TEST_THREADS`), else
/// the host's <cores>. With <set> a value the harness refuses, the program
/// runs as it was given.
pub fn run_test_program(
    fifo: &Path,
    command: &[OsString],
    set: Option<&std::ffi::OsStr>,
    cores: usize,
) -> i32 {
    let Some(limit) = crate::test_threads::limit(&command[1..], set, cores) else {
        return run_command(command, None);
    };
    let limit = match crate::test_threads::runs_the_harness(Path::new(&command[0])) {
        Ok(true) => limit,
        // A doctest's program or a `harness = false` target runs threads
        // of its own, which no count of test threads sets.
        Ok(false) => return run_command(command, None),
        Err(error) => {
            crate::output::warn(format!(
                "builds token: the test program runs on one thread: {}",
                error.text()
            ));
            1
        }
    };
    let extra = crate::test_threads::try_extra(fifo, limit - 1);
    let threads = 1 + extra.len();
    let code = run_command(
        &crate::test_threads::with_threads(command, threads),
        Some(threads),
    );
    drop(extra);
    code
}

/// Runs the command to its end, with `RUST_TEST_THREADS` set to <threads>
/// when given; returns the code this process exits with.
fn run_command(command: &[OsString], threads: Option<usize>) -> i32 {
    let mut program = Command::new(&command[0]);
    program.args(&command[1..]);
    if let Some(threads) = threads {
        program.env(crate::test_threads::VARIABLE, threads.to_string());
    }
    let mut child = match program.spawn() {
        Ok(child) => child,
        Err(error) => return spawn_failed(&command[0], &error),
    };
    CHILD.store(child.id() as i32, Ordering::SeqCst);
    // A signal that came before the command's process was known.
    let early = STOPPED_BY.load(Ordering::SeqCst);
    if early != 0 {
        unsafe { libc::kill(child.id() as i32, early) };
    }
    match child.wait() {
        Ok(status) => status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        Err(error) => {
            crate::output::warn(format!("builds token: waiting for the command: {error}"));
            1
        }
    }
}

fn spawn_failed(program: &OsString, error: &std::io::Error) -> i32 {
    crate::output::warn(format!(
        "builds token: running {}: {error}",
        program.to_string_lossy()
    ));
    if error.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        126
    }
}

#[cfg(test)]
#[path = "token_tests.rs"]
mod tests;
