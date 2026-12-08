//! The rows of the `builds cargo` runs that an app build's step starts on a
//! host, which come back to this Mac.
//!
//! Only this Mac holds the projects' stores, so a `builds cargo` run on a host
//! cannot record its row there. A step on a host runs with `FILE_VARIABLE`
//! naming a file on the host (`RemoteApp::with_programs_and_files`): each
//! `builds cargo` run in the step appends its row to the file as one line of
//! JSON (`append`), and when the step ends, the build that ran it reads the
//! file and records each row in the project's store under the host's name
//! (`record`).

use std::io::Write;
use std::path::Path;

use crate::cargo_run::{CargoRun, record_run};
use crate::cargo_run_outcome::Outcome;
use crate::fail::{Context, Result};

/// The variable that names the file a step on a host collects its cargo runs'
/// rows in.
pub const FILE_VARIABLE: &str = "BUILDS_STEP_CARGO_RUNS";

/// A row of a cargo run on a host, with what its record keeps beside it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Returned {
    pub run: CargoRun,
    /// The crates the run named (cargo_run_crate.rs).
    pub crates: Vec<String>,
    pub outcome: Outcome,
    /// What cargo's verbose output said of its units, when builds read it
    /// (cargo_run_unit.rs).
    pub units: Option<crate::cargo_run_unit::Units>,
}

/// Adds <row> to <file> as one line, which is written whole: a step's cargo
/// runs may end at the same time.
pub fn append(file: &Path, row: &Returned) -> Result<()> {
    let what = || format!("writing the cargo run's row to {}", file.display());
    let mut line = serde_json::to_string(row).context(what)?;
    line.push('\n');
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(file)
        .and_then(|mut file| file.write_all(line.as_bytes()))
        .context(what)
}

/// The rows <text> holds, which `append` wrote to a file.
pub fn parse(text: &str) -> Result<Vec<Returned>> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .context(|| format!("reading a cargo run's row from {line:?}"))
        })
        .collect()
}

/// Records each of <rows> in the database at <path> as a run on <host>.
pub fn record(path: &Path, host: &str, rows: Vec<Returned>) -> Result<()> {
    for row in rows {
        let run = CargoRun {
            host: host.to_string(),
            ..row.run
        };
        record_run(
            path,
            &run,
            &row.crates,
            &row.outcome,
            (None, row.units.as_ref()),
        )?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "cargo_run_return_tests.rs"]
mod tests;
