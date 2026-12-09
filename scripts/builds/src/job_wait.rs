//! How a job's process waits for a lock that another builds job holds, such
//! as the prepare lock of a Rust toolchain: the job gives its cores back
//! while the process waits (reservations.rs `lend`), so that other jobs run
//! on them, and takes them back before the process goes on
//! (`Lent::take_back`). A process in no job's reservation waits as it is.
//!
//! An app build's step and a `builds cargo` run that books its own cores wait
//! for these locks before they book (`cargo_run::prepare_before_booking`), so
//! they reach no wait here with cores booked. A process that does is inside a
//! job that started it, such as a `builds cargo` run in a `builds run` job.

use std::fs::File;
use std::path::Path;

use crate::fail::Result;
use crate::host::Ssh;
use crate::places::Places;

/// Takes <how> (`LOCK_SH` or `LOCK_EX`) on the lock at <path>, as
/// `flock::wait_for` does, telling <say> that builds waits while another
/// builds job <what>. While it waits, the job this process runs in holds none
/// of its cores, and it has them again, reaching the job's host with <ssh>,
/// when this returns the lock.
pub fn wait_for(
    places: &Places,
    ssh: &Ssh,
    path: &Path,
    how: libc::c_int,
    what: &str,
    say: &dyn Fn(String),
) -> Result<File> {
    if let Some(lock) = crate::flock::try_lock_creating(path, how)? {
        return Ok(lock);
    }
    let lent = crate::reservations::lend(
        places,
        &crate::procs::Processes::read()?,
        std::process::id() as i32,
    )?;
    if let Some(lent) = &lent {
        say(format!(
            "{} gives its {} back while it waits",
            lent.what(),
            crate::text::counted(lent.cores() as usize, "core", "cores")
        ));
    }
    let lock = crate::flock::wait_for(path, how, what, say)?;
    if let Some(lent) = lent {
        lent.take_back(places, ssh, say)?;
    }
    Ok(lock)
}

#[cfg(test)]
#[path = "job_wait_tests.rs"]
mod tests;
