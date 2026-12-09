//! `builds token [--count N] -- <command> [<args>...]`: runs a command while
//! it holds N core tokens (the token pool's contract).
//!
//! A job's tokens are the bytes of the named pipe whose path is in
//! `BUILDS_TOKENS`. This process takes N bytes from the pipe, one read each
//! (a read waits while the pipe is empty), runs the command with the same
//! standard streams and environment, and writes the same bytes back when the
//! command ends, by an exit or a signal, or when this process gets SIGINT,
//! SIGTERM or SIGHUP, which it passes to the command first. It exits with the
//! command's code, or 128 plus the signal that ended the command or this
//! process. With `BUILDS_TOKENS` unset or empty it takes no token and becomes
//! the command (exec).
//!
//! It runs before every other start-up step of builds (main.rs), because
//! the target runner starts it for each test process: it opens no store and reads no
//! configuration. The command stays in this process's process group, so a
//! signal sent to the group reaches it twice, once directly and once passed
//! on.

use std::ffi::OsString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};

/// The environment variable that holds the path of the job's pipe.
pub const VARIABLE: &str = "BUILDS_TOKENS";

/// The command's word after `builds`.
pub const COMMAND: &str = "token";

/// The command's process while it runs; signals go to it.
static CHILD: AtomicI32 = AtomicI32::new(0);
/// The first stop signal this process got, 0 for none.
static STOPPED_BY: AtomicI32 = AtomicI32::new(0);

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
    let path = std::env::var_os(VARIABLE).filter(|path| !path.is_empty());
    let Some(path) = path else {
        let error = Command::new(&command[0]).args(&command[1..]).exec();
        return spawn_failed(&command[0], &error);
    };
    let pipe = match open(&path) {
        Ok(pipe) => pipe,
        Err(error) => {
            crate::output::warn(format!(
                "builds token: opening {}: {error}",
                std::path::Path::new(&path).display()
            ));
            return 1;
        }
    };
    install_handlers();
    let mut held = Vec::with_capacity(count);
    let code = match take(&pipe, count, &mut held) {
        Err(error) => {
            crate::output::warn(format!("builds token: reading a token: {error}"));
            1
        }
        Ok(Some(signal)) => 128 + signal,
        Ok(None) => run_command(command),
    };
    give_back(&pipe, &held);
    code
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

/// The pipe, open for reading and writing: the open does not wait for a
/// writer, and this process can write back what it took.
fn open(path: &OsString) -> std::io::Result<OwnedFd> {
    let path = std::ffi::CString::new(path.as_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    loop {
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd >= 0 {
            return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Reads <count> bytes into <held>, one at a time, waiting while the pipe is
/// empty. Some(signal) when a stop signal ended the wait; <held> then holds
/// what was taken.
fn take(pipe: &OwnedFd, count: usize, held: &mut Vec<u8>) -> std::io::Result<Option<i32>> {
    while held.len() < count {
        let mut byte = 0u8;
        let read = unsafe { libc::read(pipe.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) };
        if read == 1 {
            held.push(byte);
            continue;
        }
        let error = std::io::Error::last_os_error();
        if read < 0 && error.kind() == std::io::ErrorKind::Interrupted {
            let signal = STOPPED_BY.load(Ordering::SeqCst);
            if signal != 0 {
                return Ok(Some(signal));
            }
            continue;
        }
        return Err(if read == 0 {
            std::io::Error::from(std::io::ErrorKind::UnexpectedEof)
        } else {
            error
        });
    }
    // A signal that came while the last token arrived still stops this run.
    Ok(match STOPPED_BY.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    })
}

/// Writes <held> back to the pipe.
fn give_back(pipe: &OwnedFd, held: &[u8]) {
    let mut left = held;
    while !left.is_empty() {
        let wrote = unsafe { libc::write(pipe.as_raw_fd(), left.as_ptr().cast(), left.len()) };
        if wrote < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            crate::output::warn(format!(
                "builds token: returning {} tokens: {}",
                left.len(),
                std::io::Error::last_os_error()
            ));
            return;
        }
        left = &left[wrote as usize..];
    }
}

extern "C" fn pass_on(signal: libc::c_int) {
    // Only async-signal-safe calls: atomics and kill.
    let _ = STOPPED_BY.compare_exchange(0, signal, Ordering::SeqCst, Ordering::SeqCst);
    let child = CHILD.load(Ordering::SeqCst);
    if child > 0 {
        unsafe { libc::kill(child, signal) };
    }
}

/// Handlers without SA_RESTART, so a signal ends a wait for a token.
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
