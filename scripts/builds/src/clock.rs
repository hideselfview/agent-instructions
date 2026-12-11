//! A clock for how long something took that keeps counting while the
//! machine sleeps. Every duration builds records or prints reads it; Rust's
//! `Instant` stays only where builds neither records nor shows the duration,
//! such as a time limit's deadline or a pause between reads.
//!
//! Rust's `Instant` reads a clock that stops while the machine sleeps
//! (CLOCK_UPTIME_RAW on macOS), so a step that a sleep interrupted would
//! record only the time the machine was awake, and the step's recorded end
//! would fall before the moment it really ended. The clock here counts
//! through sleep: macOS's CLOCK_MONOTONIC, the time since the machine
//! booted. It does not move when someone sets the wall clock.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

const COUNTS_SLEEP: libc::clockid_t = libc::CLOCK_MONOTONIC;

/// The wall clock, in seconds since 1970.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs() as i64
}

/// A moment on the clock that counts through sleep.
#[derive(Clone, Copy, Debug)]
pub struct Moment(Duration);

impl Moment {
    pub fn now() -> Moment {
        Moment(since_boot())
    }

    /// The time from this moment to now, sleep included.
    pub fn elapsed(&self) -> Duration {
        since_boot().saturating_sub(self.0)
    }

    /// The time from <earlier> to this moment, sleep included; zero when
    /// <earlier> is later.
    pub fn duration_since(&self, earlier: Moment) -> Duration {
        self.0.saturating_sub(earlier.0)
    }
}

/// The time since the machine booted, sleep included.
fn since_boot() -> Duration {
    let mut time: libc::timespec = unsafe { std::mem::zeroed() };
    // Both clocks exist on every machine builds runs on, so the call does
    // not fail; the assert names the call if it ever does.
    let code = unsafe { libc::clock_gettime(COUNTS_SLEEP, &mut time) };
    assert_eq!(code, 0, "clock_gettime refused the clock that counts sleep");
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(test)]
#[path = "clock_tests.rs"]
mod tests;
