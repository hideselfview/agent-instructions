//! Access to a host's windows and displays. A capture that leases the harness's
//! shared display takes a shared lock. UI tests, runs that take keyboard focus,
//! and runs that can add a display of their own take the lock exclusively.
//! A `builds remote run` job on a Mac is exclusive because builds cannot tell
//! whether its command opens windows.
//!
//! The lock is the host lock (host_lock.rs) in the file
//! `<root>/.app-windows/<host>`. A run asks the host's record for it with the
//! rest of what it needs (reservations.rs), which takes it, and runs that
//! wait for it take it in the order they began to wait.

pub use crate::host_lock::Access;

#[cfg(test)]
#[path = "window_lock_tests.rs"]
mod tests;
