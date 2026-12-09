//! `builds token [--count N] -- <command> [<args>...]`: runs a command while
//! it holds N core tokens of its job (the token pool's contract).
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

const USAGE: &str = "usage: builds token [--count N] -- <command> [<args>...]";

/// Runs `builds token` with the words after it; returns the exit code.
pub fn run(words: &[OsString]) -> i32 {
    let (count, command) = match parse(words) {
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
    let held = match take(&fifo, count, stop) {
        Err(error) => {
            crate::output::warn(format!("builds token: taking a token: {}", error.text()));
            return 1;
        }
        Ok(Took::Stopped) => return 128 + STOPPED_BY.load(Ordering::SeqCst),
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
    let code = run_command(command);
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

/// The number of tokens and the command that <words> name.
fn parse(words: &[OsString]) -> Result<(usize, &[OsString]), String> {
    let mut count = 1;
    let mut at = 0;
    while at < words.len() {
        let word = words[at].as_bytes();
        match word {
            b"--" => {
                let command = &words[at + 1..];
                if command.is_empty() {
                    return Err(format!("no command after --\n{USAGE}"));
                }
                return Ok((count, command));
            }
            b"--count" => {
                let value = words
                    .get(at + 1)
                    .ok_or(format!("--count needs a number\n{USAGE}"))?;
                count = number(value)?;
                at += 2;
            }
            _ if word.starts_with(b"--count=") => {
                count = number(std::ffi::OsStr::from_bytes(&word[8..]))?;
                at += 1;
            }
            _ => {
                return Err(format!(
                    "expected --count or -- before {}\n{USAGE}",
                    words[at].to_string_lossy()
                ));
            }
        }
    }
    Err(format!("no -- and command\n{USAGE}"))
}

fn number(word: &std::ffi::OsStr) -> Result<usize, String> {
    match word.to_string_lossy().parse::<usize>() {
        Ok(count) if count >= 1 => Ok(count),
        _ => Err(format!(
            "--count needs a whole number of at least 1, not {}",
            word.to_string_lossy()
        )),
    }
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

/// Runs the command to its end; returns the code this process exits with.
fn run_command(command: &[OsString]) -> i32 {
    let mut child = match Command::new(&command[0]).args(&command[1..]).spawn() {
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
