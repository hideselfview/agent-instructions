//! The figures of what one step of an app build used, as the app build
//! steps' table records them (app_build_step_usage.rs): the memory of each
//! warm simulator device and Gradle daemon the step used (`WarmMemory`), and
//! its CPU time split into intervals (`CpuSample`).

use serde::{Deserialize, Serialize};

/// The memory of a warm thing during one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmMemory {
    /// Its memory when the step began; None when it did not run then.
    pub idle_bytes: Option<u64>,
    /// The most memory it had at once while the step ran.
    pub peak_bytes: u64,
}

/// The CPU time the measured processes used in one interval of a meter's
/// run.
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
