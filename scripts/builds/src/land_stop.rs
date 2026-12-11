//! A landing that a stop signal ends puts its worktree back where it began.
//!
//! Land checks out other commits in the worktree while it checks the result,
//! so a landing that dies there leaves HEAD detached, and the next land of the
//! worktree refuses to run. `builds land` installs this once (`install`), and
//! the landing arms it with the way back (`arm`) once it has read where HEAD
//! was. When SIGTERM, SIGINT or SIGHUP comes, a thread runs the way back,
//! tries it again while another git command of the landing holds the index,
//! and then ends the process with the signal. A landing that pushed disarms
//! it (`disarm`): after the push the worktree's place is the landing's to
//! settle (land.rs), and a signal then ends the process as it would.
//!
//! A landing never armed does nothing here, so the landing's tests run with
//! no handler.

use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

/// The way back, which says whether it worked.
type WayBack = Box<dyn Fn() -> bool + Send>;

static WAY_BACK: Mutex<Option<WayBack>> = Mutex::new(None);
/// The write end of the pipe that carries the signal to its thread.
static WRITE: AtomicI32 = AtomicI32::new(-1);

/// How often the way back is tried while git holds the index, and how long
/// each try waits for the one before.
const TRIES: usize = 20;
const BETWEEN_TRIES: Duration = Duration::from_millis(250);

extern "C" fn carry(signal: libc::c_int) {
    let byte = signal as u8;
    // SAFETY: write is async-signal-safe and reads one byte of the stack.
    unsafe { libc::write(WRITE.load(Ordering::SeqCst), (&raw const byte).cast(), 1) };
}

/// Makes SIGTERM, SIGINT and SIGHUP run the armed way back and then end the
/// process. Called once, before the landing arms anything.
pub fn install() -> std::io::Result<()> {
    let mut ends = [0 as libc::c_int; 2];
    // SAFETY: pipe fills the two descriptors of the array.
    if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    WRITE.store(ends[1], Ordering::SeqCst);
    let read = ends[0];
    std::thread::Builder::new()
        .name("land-stop".into())
        .spawn(move || {
            let mut byte = 0u8;
            // SAFETY: reads one byte into the stack.
            while unsafe { libc::read(read, (&raw mut byte).cast(), 1) } != 1 {}
            end_with(libc::c_int::from(byte));
        })?;
    for signal in crate::group_run::STOP_SIGNALS {
        // SAFETY: `carry` calls only async-signal-safe functions.
        unsafe { libc::signal(signal, carry as *const () as libc::sighandler_t) };
    }
    Ok(())
}

/// Runs the way back, if one is armed, and ends the process with <signal>.
fn end_with(signal: libc::c_int) {
    let way_back = WAY_BACK.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(way_back) = way_back {
        let restored = (0..TRIES).any(|_| {
            way_back() || {
                std::thread::sleep(BETWEEN_TRIES);
                false
            }
        });
        if !restored {
            crate::output::note(
                "builds land: a signal ended the landing, and git would not put the worktree back where the landing began; check its HEAD",
            );
        }
    }
    // SAFETY: the default action of the signal ends the process.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// Arms <way_back>, which puts the worktree back where the landing began. It
/// does nothing before `install`.
pub fn arm(way_back: impl Fn() -> bool + Send + 'static) {
    if WRITE.load(Ordering::SeqCst) >= 0 {
        *WAY_BACK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(way_back));
    }
}

/// Whether a stop signal ends this process through the thread that `install`
/// started, which a caller that re-raises the signal then waits for.
pub fn ends_process_on_signal() -> bool {
    WRITE.load(Ordering::SeqCst) >= 0
}

/// Takes the way back away.
pub fn disarm() {
    WAY_BACK.lock().unwrap_or_else(|e| e.into_inner()).take();
}
