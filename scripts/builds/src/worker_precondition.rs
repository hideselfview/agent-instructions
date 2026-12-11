//! `builds worker-precondition [--windows]`: the precondition of every
//! NativeLink worker (nativelink_service.rs), which NativeLink runs before a
//! worker takes each action it is offered. It exits 0 when the Mac can take
//! the action now: its memory pressure is not above normal and, with
//! `--windows`, which the display worker passes, it can show windows
//! (host_display.rs). Otherwise it prints why on stdout and exits 1; NativeLink logs that line in the
//! worker's log, and the scheduler queues the action again without counting a
//! failed attempt and offers this worker nothing until its next keepalive, so
//! another worker with room takes the action.
//!
//! A memory pressure level that cannot be read refuses nothing here, since a
//! refusal reaches only the worker's log: `builds worker-action` reads the
//! level too and fails the action with the error, which the build shows.
//!
//! NativeLink starts it with no PATH and no HOME, and drops its stderr: it
//! runs before every other start-up step of builds (main.rs).

use std::ffi::OsString;

use crate::fail::Result;
use crate::host_memory::Pressure;
use crate::output::answer_line;
use crate::system::System;

/// The command's word after `builds`.
pub const COMMAND: &str = "worker-precondition";

/// The argument of a worker whose actions show windows.
pub const WINDOWS: &str = "--windows";

/// Why a Mac whose memory pressure reads <pressure> takes no action now, or
/// None when it takes one, as it does when the level cannot be read. <windows>
/// says why the Mac cannot show windows, for a worker whose actions show them;
/// it does not run above normal pressure.
fn refusal(
    pressure: Result<Pressure>,
    windows: Option<&dyn Fn() -> Option<String>>,
) -> Option<String> {
    match pressure {
        Ok(above @ (Pressure::Warning | Pressure::Critical)) => {
            Some(format!("this Mac's memory pressure is {}", above.word()))
        }
        // `worker-action` fails the action with a reading's error.
        Ok(Pressure::Normal) | Err(_) => windows.and_then(|windows| windows()),
    }
}

/// `builds worker-precondition`, with <args> what follows the word: returns
/// the exit status.
pub fn run(args: &[OsString], system: Result<System>) -> u8 {
    let windows = match args {
        [] => false,
        [flag] if flag == WINDOWS => true,
        _ => {
            answer_line(crate::command::Command::WorkerPrecondition.usage_text());
            return 1;
        }
    };
    let read_windows = || match &system {
        Ok(system) => crate::host_display::windows_refusal_here(system),
        Err(error) => Some(error.to_string()),
    };
    let said = refusal(
        crate::host_memory::here(),
        windows.then_some(&read_windows as &dyn Fn() -> Option<String>),
    );
    match said {
        None => 0,
        Some(said) => {
            answer_line(said);
            1
        }
    }
}

#[cfg(test)]
#[path = "worker_precondition_tests.rs"]
mod tests;
