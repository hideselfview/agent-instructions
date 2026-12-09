//! The threads of a test program that `builds cargo test` runs
//! (`builds token --test-threads`, cargo_token_runner.rs).
//!
//! A test program that Rust's test harness builds runs its tests on as many
//! threads as `RUST_TEST_THREADS` or its `--test-threads` argument say, and
//! each thread keeps a core busy while a test runs on it. The runner holds a
//! token for each thread: it takes its first token as `builds token` does,
//! then tries for one more token for each further thread the program may run
//! (`token_request::take_if_free`), and the pool grants each try only when the
//! job's turn has a token free at its next look, so the runner never waits
//! for a token another job gives back. It then runs the program with as many
//! threads as it holds tokens: it sets `RUST_TEST_THREADS` to that count, and
//! replaces the value of a `--test-threads` argument with it.
//!
//! The program may run as many threads as its `--test-threads` argument
//! says, else `RUST_TEST_THREADS`, else the host's cores
//! (`std::thread::available_parallelism`, which the harness reads too).

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::token_request::Held;

/// The word after `builds token` that asks for a token for each thread of a
/// test program.
pub const FLAG: &str = "--test-threads";

/// The variable the test harness reads its threads from.
pub const VARIABLE: &str = "RUST_TEST_THREADS";

/// The most threads the test program <args> may run: the value of its
/// `--test-threads` argument, else <set> (`RUST_TEST_THREADS`), else
/// <cores>, and 1 at least. A value that is no whole number counts as unset,
/// and the harness then refuses it itself.
pub fn limit(args: &[OsString], set: Option<&OsStr>, cores: usize) -> usize {
    argument(args)
        .map(|(_, value)| value)
        .or_else(|| set.and_then(number))
        .unwrap_or(cores)
        .max(1)
}

/// The `--test-threads` argument of <args>: where its value is, as the
/// index of the word and whether the word is `--test-threads=N`, and the
/// value. The harness takes the last one.
fn argument(args: &[OsString]) -> Option<((usize, bool), usize)> {
    let mut found = None;
    let mut at = 0;
    while at < args.len() {
        let word = args[at].as_bytes();
        if word == b"--" {
            break;
        }
        if word == FLAG.as_bytes() {
            if let Some(value) = args.get(at + 1).and_then(|value| number(value)) {
                found = Some(((at + 1, false), value));
            }
            at += 2;
            continue;
        }
        if let Some(value) = word.strip_prefix(format!("{FLAG}=").as_bytes())
            && let Some(value) = number(OsStr::from_bytes(value))
        {
            found = Some(((at, true), value));
        }
        at += 1;
    }
    found
}

fn number(word: &OsStr) -> Option<usize> {
    word.to_str()?
        .parse::<usize>()
        .ok()
        .filter(|count| *count >= 1)
}

/// <command> (the test program, then its arguments) with its
/// `--test-threads` argument, when it has one, set to <threads>.
pub fn with_threads(command: &[OsString], threads: usize) -> Vec<OsString> {
    let mut command = command.to_vec();
    if let Some(((at, joined), _)) = argument(&command[1..]) {
        command[at + 1] = if joined {
            OsString::from(format!("{FLAG}={threads}"))
        } else {
            OsString::from(threads.to_string())
        };
    }
    command
}

/// Up to <wanted> more tokens of the job whose FIFO is <fifo>, each one the
/// pool has free for the job at its next look: the tries go at once, so the
/// pool answers them all at the same look. A try that fails holds no token,
/// and says why.
pub fn try_extra(fifo: &Path, wanted: usize) -> Vec<Held> {
    std::thread::scope(|scope| {
        let tries: Vec<_> = (0..wanted)
            .map(|_| scope.spawn(|| crate::token_request::take_if_free(fifo)))
            .collect();
        tries
            .into_iter()
            .filter_map(|tried| {
                match tried
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                {
                    Ok(held) => held,
                    Err(error) => {
                        crate::output::warn(format!(
                            "builds token: the test program runs one thread fewer: {}",
                            error.text()
                        ));
                        None
                    }
                }
            })
            .collect()
    })
}

#[cfg(test)]
#[path = "test_threads_tests.rs"]
mod tests;
