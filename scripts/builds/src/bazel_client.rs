//! Waits for a Bazel client so that its server's command never outlives it.
//!
//! A Bazel server runs one command at a time. When its client dies while the
//! command runs, the server keeps running it, and the next command of that
//! checkout waits for the server ("another command is running") until the old
//! one ends, which may be never. Bazel cancels a server's command when its
//! client gets SIGINT, so the wait here does two things with that:
//!
//!  - SIGTERM, SIGINT and SIGHUP sent to this process end the Bazel client
//!    with a SIGINT, which cancels the server's command, and the wait ends
//!    when the client has gone. SIGINT from a terminal's Ctrl-C reaches the
//!    client in the terminal's foreground group without this, so a process in
//!    the foreground does not send it twice. A client that is still there
//!    after `SECOND_AFTER` gets the SIGINT again, which makes Bazel's client
//!    leave after it sent the cancel, and after `KILL_AFTER` the SIGKILL.
//!  - A watch the caller gives runs every `every`, and when it names a reason
//!    to cancel, the wait sends the client the same SIGINT and says the
//!    reason once the client has gone (`bazel.rs`, steps that no worker
//!    offers).
//!
//! The handlers are the process's own while the wait runs, and the wait puts
//! back the handlers it found when it ends.

use std::process::{Child, Output};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::group_run::{STOP_SIGNALS, is_terminal_foreground};

/// The pid of the client that this process waits for; 0 while none.
static CLIENT: AtomicI32 = AtomicI32::new(0);
/// The stop signal this process got while it waited; 0 before one.
static SIGNAL: AtomicI32 = AtomicI32::new(0);
/// Whether a SIGINT of this process's terminal reaches the client by itself.
static TERMINAL: AtomicI32 = AtomicI32::new(0);

/// How long after the first SIGINT a client that remains gets the second.
const SECOND_AFTER: Duration = Duration::from_secs(15);
/// How long after the first SIGINT a client that remains is killed.
const KILL_AFTER: Duration = Duration::from_secs(60);

extern "C" fn stop(signal: libc::c_int) {
    SIGNAL.store(signal, Ordering::SeqCst);
    let client = CLIENT.load(Ordering::SeqCst);
    let by_terminal = signal == libc::SIGINT && TERMINAL.load(Ordering::SeqCst) == 1;
    if client > 0 && !by_terminal {
        // SAFETY: kill is async-signal-safe and touches no memory.
        unsafe { libc::kill(client, libc::SIGINT) };
    }
}

/// How the wait ended, besides the client's own exit.
#[derive(Debug, PartialEq, Eq)]
pub struct Ended {
    /// The stop signal this process got while it waited.
    pub signal: Option<libc::c_int>,
    /// The reason the watch gave for the cancel.
    pub cancelled: Option<String>,
}

/// The handlers that were in place before the wait, put back when it ends.
struct Handlers([libc::sighandler_t; 3]);

impl Handlers {
    fn install() -> Handlers {
        SIGNAL.store(0, Ordering::SeqCst);
        TERMINAL.store(i32::from(is_terminal_foreground()), Ordering::SeqCst);
        let mut before = [0; 3];
        for (slot, signal) in before.iter_mut().zip(STOP_SIGNALS) {
            // SAFETY: `stop` only calls async-signal-safe functions.
            *slot = unsafe { libc::signal(signal, stop as *const () as libc::sighandler_t) };
        }
        Handlers(before)
    }
}

impl Drop for Handlers {
    fn drop(&mut self) {
        CLIENT.store(0, Ordering::SeqCst);
        for (signal, handler) in STOP_SIGNALS.into_iter().zip(self.0) {
            // SAFETY: puts back what `install` replaced.
            unsafe { libc::signal(signal, handler) };
        }
    }
}

fn interrupt(client: i32) {
    // SAFETY: kill touches no memory.
    unsafe { libc::kill(client, libc::SIGINT) };
}

/// Waits for <child>, a Bazel client, and gives its output. <watch> runs every
/// <every> on a thread of its own and gives a reason to cancel the client's
/// command, or None.
pub fn wait(
    child: Child,
    every: Duration,
    watch: impl Fn() -> Option<String> + Send,
) -> std::io::Result<(Output, Ended)> {
    let client = child.id() as i32;
    let handlers = Handlers::install();
    CLIENT.store(client, Ordering::SeqCst);
    // A signal that came before the client was known.
    if SIGNAL.load(Ordering::SeqCst) != 0 {
        interrupt(client);
    }
    let (done, finished) = channel::<()>();
    let (output, cancelled) = std::thread::scope(|scope| {
        let watcher = scope.spawn(move || {
            let mut cancelled = None;
            let mut interrupted: Option<Instant> = None;
            let (mut second, mut killed) = (false, false);
            let mut next_watch = Instant::now() + every;
            loop {
                match finished.recv_timeout(Duration::from_secs(1).min(every)) {
                    Err(RecvTimeoutError::Timeout) => {}
                    _ => return cancelled,
                }
                if interrupted.is_none() && SIGNAL.load(Ordering::SeqCst) != 0 {
                    interrupted = Some(Instant::now());
                }
                if cancelled.is_none() && interrupted.is_none() && Instant::now() >= next_watch {
                    next_watch = Instant::now() + every;
                    if let Some(why) = watch() {
                        interrupt(client);
                        cancelled = Some(why);
                        interrupted = Some(Instant::now());
                    }
                }
                if let Some(at) = interrupted {
                    if !second && at.elapsed() >= SECOND_AFTER {
                        second = true;
                        interrupt(client);
                    }
                    if !killed && at.elapsed() >= KILL_AFTER {
                        killed = true;
                        // SAFETY: kill touches no memory.
                        unsafe { libc::kill(client, libc::SIGKILL) };
                    }
                }
            }
        });
        let output = child.wait_with_output();
        drop(done);
        let cancelled = watcher.join().expect("the watch does not panic");
        (output, cancelled)
    });
    let signal = match SIGNAL.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    };
    drop(handlers);
    Ok((output?, Ended { signal, cancelled }))
}

#[cfg(test)]
#[path = "bazel_client_tests.rs"]
mod tests;
