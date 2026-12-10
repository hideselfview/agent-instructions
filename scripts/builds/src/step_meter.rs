//! What one step of an app build uses, measured on the host it runs on by the
//! `builds programs hold` that runs the step (programs.rs): the CPU time and
//! the most physical memory (footprint) of every process the step starts, and
//! the footprint of each warm simulator device and Gradle daemon the step
//! uses, before the step and at most while it runs.
//!
//! The hold reads every process once a second (`EVERY`). The step's processes
//! are the hold's own tree, and the processes of this user that launchd or
//! sccache's server started for the step, with everything below them: those
//! whose environment carries the step's reservation (`reservations::ID_VARIABLE`), such as
//! the compiles the server runs for the step's sccache clients, and those
//! that run a program from the step's checkout, such as a Mac app under test
//! and its test runner. The simulator device the step leases (`BUILDS_SIMULATOR`)
//! is its `launchd_sim` and everything below it, the iOS app under test
//! included; launchd starts it, so it is outside the step's tree. A step that
//! uses Gradle (`GRADLE_VARIABLE`) uses the Gradle and Kotlin daemons of
//! builds, those whose environment carries a reservation of any job, since a
//! daemon serves the steps after the one that started it.
//!
//! The step's figures cover all of these at once. Its CPU time is what each
//! process used while the hold watched: a process that ran before the step
//! counts from the hold's first look at it, and one the step started counts
//! whole. The kernel adds an ended process's CPU time to its parent's once
//! the parent waits for it, so a process that ends under a parent the step
//! counts passes its time to the parent. A parent that ends between the same
//! two looks passes that time on to its own parent, as cargo does with the
//! compiler it waited for last. A process that ends under any other parent,
//! such as launchd, keeps what the last look read. The hold counts
//! its own CPU time and memory in neither figure, only what its children
//! used.
//!
//! The figures also split the CPU time into the intervals of about
//! `SAMPLE_EVERY` that the meter's looks fell in (`CpuSample`), which show
//! the step's peaks that its whole CPU time hides.
//!
//! At each look the meter also gives the step's CPU time so far to the
//! keeper of the tokens the step's work outside the tokens uses
//! (step_tokens.rs), when the step's job has a pool, and the figures end with
//! the token time the job held (`TokenTime`).
//!
//! When the step ends, the hold prints one line (`MARKER`, then the figures
//! as JSON), which the app build reads from the step's output
//! (app_build_step_usage.rs).

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::fail::Result;
use crate::procs::Processes;

/// How often the hold reads the processes.
pub const EVERY: Duration = Duration::from_secs(1);

/// How long each interval of the CPU time lasts at least (`CpuSample`).
pub const SAMPLE_EVERY: Duration = Duration::from_secs(5);

/// The memory of a warm thing during one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmMemory {
    /// Its memory when the step began; None when it did not run then.
    pub idle_bytes: Option<u64>,
    /// The most memory it had at once while the step ran.
    pub peak_bytes: u64,
}

/// The CPU time the measured processes used in one interval of a meter's
/// run, which ends at the first look `SAMPLE_EVERY` or more after the
/// interval before it, or at the meter's last look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuSample {
    /// When the interval ended, in milliseconds since the meter began.
    pub at_ms: u64,
    pub cpu_ms: u64,
}

impl CpuSample {
    /// The interval in the columns of <row> from <at> on: its end and its CPU
    /// time.
    pub fn from_row(row: &rusqlite::Row, at: usize) -> rusqlite::Result<CpuSample> {
        Ok(CpuSample {
            at_ms: row.get::<_, i64>(at)? as u64,
            cpu_ms: row.get::<_, i64>(at + 1)? as u64,
        })
    }
}

/// What the meter reads of the host's processes.
pub trait Reader {
    fn processes(&self) -> Result<Processes>;
    /// The CPU seconds <pid> used itself, those of the children it waited
    /// for, and its footprint in bytes; None when it has ended.
    fn usage(&self, pid: i32) -> Option<Usage>;
}

/// One process's usage, as `Reader::usage` reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Usage {
    pub own_cpu: f64,
    pub children_cpu: f64,
    pub footprint: u64,
}

/// This host's processes.
pub struct Here;

impl Reader for Here {
    fn processes(&self) -> Result<Processes> {
        Processes::read()
    }

    fn usage(&self, pid: i32) -> Option<Usage> {
        let (own_cpu, footprint) = crate::procs::usage(pid)?;
        let tree = crate::procs::tree_cpu(pid)?;
        Some(Usage {
            own_cpu,
            children_cpu: (tree - own_cpu).max(0.0),
            footprint,
        })
    }
}

/// A process a meter counts, by its pid and start.
pub type Key = (i32, i64);

/// The CPU time of a counted process: what it had when the meter first
/// counted it, and at the last look, both its own and its waited children's.
#[derive(Clone, Copy, Debug)]
pub struct Tracked {
    pub ppid: i32,
    pub base: f64,
    pub last: f64,
}

/// The CPU seconds that the processes a meter counted at its last look
/// (<before>) used and that no process it counts now (<now>) holds: each
/// that stopped counting, as one that ended or runs outside the counted
/// ones now, used what the last look read of it since it was first counted,
/// unless it ended and its parent, or the parent of each ended parent in
/// turn, still counts and so took its time when it waited for it.
/// <processes> are the processes now.
pub fn left_uncounted(
    before: &HashMap<Key, Tracked>,
    now: &HashMap<Key, Tracked>,
    processes: &Processes,
) -> f64 {
    let present: HashSet<i32> = now.keys().map(|(pid, _)| *pid).collect();
    let runs = |(pid, started): &Key| {
        processes
            .get(*pid)
            .is_some_and(|process| process.started == *started)
    };
    let ended: HashMap<i32, i32> = before
        .iter()
        .filter(|(key, _)| !now.contains_key(key) && !runs(key))
        .map(|((pid, _), seen)| (*pid, seen.ppid))
        .collect();
    let passed_on = |mut parent: i32| loop {
        if present.contains(&parent) {
            return true;
        }
        match ended.get(&parent) {
            Some(&up) => parent = up,
            None => return false,
        }
    };
    before
        .iter()
        // A process that still runs outside the counted ones, such as one
        // whose parent ended under launchd, passes its time to no one.
        .filter(|(key, gone)| !now.contains_key(key) && (runs(key) || !passed_on(gone.ppid)))
        .map(|(_, gone)| gone.last - gone.base)
        .sum()
}
