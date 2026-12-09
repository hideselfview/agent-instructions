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
//!
//! `cargo test` also runs programs that the harness did not build through the
//! runner: each doctest's program, and a test target with `harness = false`.
//! Such a program runs its own threads, whatever `RUST_TEST_THREADS` says, so
//! the runner tries for no more tokens for it. A program is the harness's when
//! its symbol table names one of the harness's `test::test_main` functions
//! (`runs_the_harness`): only a program linked with the harness's crate has
//! them, and each toolchain names its own, such as `test_main_static` or
//! `test_main_env_args`.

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
/// <cores>, and 1 at least. None when no argument gives the count and <set>
/// is no whole number of at least 1: the harness refuses that value itself,
/// so the program runs with it as it was given.
pub fn limit(args: &[OsString], set: Option<&OsStr>, cores: usize) -> Option<usize> {
    if let Some((_, value)) = argument(args) {
        return Some(value);
    }
    match set {
        Some(set) => count(set),
        None => Some(cores.max(1)),
    }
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
            if let Some(value) = args.get(at + 1).and_then(|value| count(value)) {
                found = Some(((at + 1, false), value));
            }
            at += 2;
            continue;
        }
        if let Some(value) = word.strip_prefix(format!("{FLAG}=").as_bytes())
            && let Some(value) = count(OsStr::from_bytes(value))
        {
            found = Some(((at, true), value));
        }
        at += 1;
    }
    found
}

/// The whole number of at least 1 that <word> is, as a count of threads or
/// tokens; None for any other word.
pub fn count(word: &OsStr) -> Option<usize> {
    word.to_str()?
        .parse::<usize>()
        .ok()
        .filter(|count| *count >= 1)
}

/// The mangled name of the harness's crate, `test`, at the root of a path:
/// after `_ZN` in the legacy mangling, after `C` or a crate's disambiguator
/// (`Cs<hash>_`) in the v0 mangling.
const HARNESS_CRATE: &[u8] = b"4test";

/// The start of the name of each `test::test_main` function.
const HARNESS_MAIN: &[u8] = b"test_main";

/// Whether the symbol names <names> include one of the harness's
/// `test::test_main` functions: `HARNESS_CRATE` at a path's root, then a
/// name's length and a name that starts with `HARNESS_MAIN`.
fn names_the_harness(names: &[u8]) -> bool {
    names
        .windows(HARNESS_CRATE.len())
        .enumerate()
        .filter(|(at, window)| {
            *window == HARNESS_CRATE && *at > 0 && matches!(names[at - 1], b'N' | b'C' | b'_')
        })
        .any(|(at, _)| {
            let rest = &names[at + HARNESS_CRATE.len()..];
            let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
            digits > 0 && rest[digits..].starts_with(HARNESS_MAIN)
        })
}

/// The magic number of a 64-bit Mach-O file, in the byte order of an arm64
/// or x86_64 Mac.
const MACH_O_64: u32 = 0xfeed_facf;

/// The load command that gives a Mach-O file's symbol table.
const LC_SYMTAB: u32 = 0x2;

/// Whether the program at <path> runs the test harness: whether its symbol
/// table's names include the harness entry. A file that is no 64-bit Mach-O
/// file, such as a script, runs no harness. Fails when the file does not
/// read, or when its load commands or its symbol table lie outside it.
pub fn runs_the_harness(path: &Path) -> crate::fail::Result<bool> {
    use crate::fail::Context;
    use std::os::unix::fs::FileExt;
    let file = std::fs::File::open(path).context(|| format!("opening {}", path.display()))?;
    let read = |at: u64, length: usize| -> crate::fail::Result<Vec<u8>> {
        let mut bytes = vec![0u8; length];
        file.read_exact_at(&mut bytes, at)
            .context(|| format!("reading {} bytes at {at} of {}", length, path.display()))?;
        Ok(bytes)
    };
    let word = |bytes: &[u8], at: usize| {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    };
    let length = file
        .metadata()
        .context(|| format!("reading {}", path.display()))?
        .len();
    if length < 32 {
        return Ok(false);
    }
    // mach_header_64: magic, cputype, cpusubtype, filetype, ncmds,
    // sizeofcmds, flags, reserved.
    let header = read(0, 32)?;
    if word(&header, 0) != MACH_O_64 {
        return Ok(false);
    }
    let commands = read(32, word(&header, 20) as usize)?;
    let mut at = 0;
    for _ in 0..word(&header, 16) {
        if at + 8 > commands.len() {
            crate::fail!("{}'s load commands end before their count", path.display());
        }
        let (command, size) = (word(&commands, at), word(&commands, at + 4) as usize);
        if command == LC_SYMTAB {
            if at + 24 > commands.len() {
                crate::fail!("{}'s symbol table command is cut short", path.display());
            }
            // symtab_command: cmd, cmdsize, symoff, nsyms, stroff, strsize.
            let (start, size) = (word(&commands, at + 16), word(&commands, at + 20));
            let names = read(u64::from(start), size as usize)?;
            return Ok(names_the_harness(&names));
        }
        if size < 8 {
            crate::fail!("{} has a load command of {size} bytes", path.display());
        }
        at += size;
    }
    Ok(false)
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
