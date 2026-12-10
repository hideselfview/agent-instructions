//! `builds token [--count N] -- <command> [<args>...]`: runs a command while
//! it holds N core tokens of its job (the token pool's contract).
//!
//! The job is the one whose FIFO is in `BUILDS_TOKENS`. This process asks
//! the job's pool for its N tokens over the pool's socket, as one request of
//! the job (token_request.rs), which the pool grants all at once, then runs
//! the command with the same standard streams and environment. The tokens
//! stay this process's until it ends: it holds the request's connection open,
//! and the kernel closes the connection when the process ends, by an exit, a
//! signal or SIGKILL, so the pool counts the tokens as free again however
//! the process ends. A token read from the FIFO instead stays lost when its
//! reader is killed before it writes it back, and the pool then counts it as
//! held by the job until the job ends.
//!
//! While the command runs, this process only waits for it, so it lends its
//! tokens to the requests the command's processes make: the command gets
//! the request's name in `BUILDS_TOKEN_LENDER` (token_request.rs `LENDER`),
//! and the pool lends its tokens to one such request at a time, which waits
//! only for the tokens it needs beyond them. A `builds token` started inside
//! another one, as a `builds run` inside a job runs its command, thus runs on
//! the outer one's token, and borrows from it in turn.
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
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, Ordering};

use crate::token_pool::Want;
use crate::token_request::{Stop, Taken};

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
    let want = want(count, &|name| std::env::var_os(name));
    match crate::token_request::take_unless_stopped(&fifo, &want, stop) {
        Err(error) => {
            crate::output::warn(format!("builds token: taking tokens: {}", error.text()));
            1
        }
        Ok(Taken::Stopped) => 128 + STOPPED_BY.load(Ordering::SeqCst),
        Ok(Taken::Held(held)) => {
            let code = run_command(command, want.lends_as.as_deref());
            drop(held);
            code
        }
        Ok(Taken::NoPool) => {
            crate::output::warn(format!(
                "builds token: no token pool listens beside {}; runs {} with no token",
                fifo.display(),
                command[0].to_string_lossy()
            ));
            run_command(command, None)
        }
    }
}

/// What this process asks the pool for: <count> tokens, lent to its
/// command's requests under a name of its own, and borrowed first from the
/// `builds token` whose command started it, as <env> reads the environment.
fn want(count: u32, env: &dyn Fn(&str) -> Option<OsString>) -> Want {
    Want {
        count,
        lends_as: Some(format!(
            "{}.{}",
            std::process::id(),
            crate::job_claim::now_nanos()
        )),
        borrows_from: crate::token_request::borrowed_from(env),
    }
}

/// The count of tokens and the command that <words> name.
fn parse(words: &[OsString]) -> Result<(u32, &[OsString]), String> {
    let mut tokens = 1;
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
                tokens = number(value)?;
                at += 2;
            }
            _ if word.starts_with(b"--count=") => {
                tokens = number(std::ffi::OsStr::from_bytes(&word[8..]))?;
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

fn number(word: &std::ffi::OsStr) -> Result<u32, String> {
    word.to_str()
        .and_then(|word| word.parse::<u32>().ok())
        .filter(|count| *count >= 1)
        .ok_or_else(|| {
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

/// Runs the command to its end, lending it this process's tokens as
/// <lends_as> when it holds any; returns the code this process exits with.
fn run_command(command: &[OsString], lends_as: Option<&str>) -> i32 {
    let mut start = Command::new(&command[0]);
    start.args(&command[1..]);
    if let Some(name) = lends_as {
        start.env(crate::token_request::LENDER, name);
    }
    let mut child = match start.spawn() {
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
