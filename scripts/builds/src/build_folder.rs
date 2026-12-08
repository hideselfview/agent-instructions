//! The lock on a checkout's build folder that a `builds cargo` run takes
//! before it books cores, so that a run that waits for another run's compile
//! in the same folder (cargo's own lock on the folder) books nothing while it
//! waits. The run keeps the lock until cargo reports it has compiled
//! (cargo_run_outcome.rs `Watch::when_compiled`), as cargo keeps its own.

use std::fs::File;
use std::path::Path;

use crate::cargo_run_outcome::Watch;
use crate::checkout::Checkout;
use crate::fail::{Context, Result};
use crate::places::Places;

/// The file in a checkout's build root that a run locks.
const LOCK: &str = "cargo-run.lock";

/// Takes the lock on <checkout>'s build folder, waiting while another run
/// has it and saying so with <say> (flock.rs `wait_for`), then books with <book> and returns what
/// it booked. The lock passes to <watch>, which drops it once cargo has
/// compiled, or when the run ends.
pub fn before<T>(
    places: &Places,
    checkout: &Checkout,
    say: &dyn Fn(String),
    watch: &Watch,
    book: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let folder = take(&checkout.build_root(places), say)?;
    watch.when_compiled(move || drop(folder));
    book()
}

fn take(root: &Path, say: &dyn Fn(String)) -> Result<File> {
    std::fs::create_dir_all(root).context(|| format!("making {}", root.display()))?;
    // Only a run that books its own cores waits here, before it books them,
    // so it has none to give back while it waits (job_wait.rs).
    crate::flock::wait_for(
        &root.join(LOCK),
        libc::LOCK_EX,
        "compiles in the same build folder, so this run books no cores meanwhile",
        say,
    )
}
