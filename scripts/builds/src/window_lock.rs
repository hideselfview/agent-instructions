//! Access to a host's windows and displays. A capture that leases the harness's
//! shared display takes a shared lock. UI tests, runs that take keyboard focus,
//! and runs that can add a display of their own take the lock exclusively.
//! A `builds remote run` job on a Mac is exclusive because builds cannot tell
//! whether its command opens windows.
//!
//! The lock is the host lock (host_lock.rs) in the file
//! `<root>/.app-windows/<host>`. Runs that wait for it take it in the order
//! they began to wait (lock_line.rs), so no run waits behind runs that came
//! after it.

use crate::fail::Result;
pub use crate::host_lock::Access;
use crate::host_lock::{Descriptor, HostLock};
use crate::places::Places;

/// A host's window lock, held until this value drops.
pub type Window = crate::host_lock::Held;

fn lock_of<'a>(places: &Places, host: &'a str) -> HostLock<'a> {
    HostLock {
        file: places.app_window_lock_file(host),
        host,
        resource: "display",
        descriptor: Descriptor::Inherited,
        in_order: true,
    }
}

/// Takes <host>'s window lock exclusively for the step <what> describes, as
/// `take_access` does.
pub fn take(
    places: &Places,
    host: &str,
    what: &str,
    announce: &dyn Fn(&str),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Window>> {
    take_access(places, host, what, Access::Exclusive, announce, stopped)
}

/// Takes <host>'s window lock with <access> for the step <what> describes.
/// While another run holds it, `take_access` gives <announce> the words that
/// name that run, then waits for the lock to free. Returns None when
/// <stopped> says a takeover stopped this build while it waited.
pub fn take_access(
    places: &Places,
    host: &str,
    what: &str,
    access: Access,
    announce: &dyn Fn(&str),
    stopped: &dyn Fn() -> bool,
) -> Result<Option<Window>> {
    lock_of(places, host).take(what, access, announce, stopped)
}

#[cfg(test)]
#[path = "window_lock_tests.rs"]
mod tests;
