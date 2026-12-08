//! Why each unit of a `builds cargo` run compiled (cargo_run_unit.sql).
//!
//! cargo prints a line for each unit it checks when it runs verbose (`-v`):
//! `Dirty <unit>: <reason>` for a unit it compiles again, `Fresh <unit>` for
//! one it reuses, and `Compiling <unit>` when the compile starts. A run that
//! relays cargo's stderr through builds adds `-v` unless the caller named a
//! verbosity (`Verbosity`), a `Reader` reads those lines, and the run's
//! record keeps what it read (`record`). The `Running` lines that `-v` adds
//! for the compiler's command lines, and the unit lines it adds, never reach
//! the caller when builds added `-v` (`added_by_verbose`).
//!
//! A run on a host reads the lines there and prints what it read as one line
//! (`Units::line`) that the run on this Mac reads (`Units::in_line`).

use std::collections::HashSet;

use rusqlite::{Connection, params};

use crate::db::Sql;
use crate::fail::Result;

/// The variable that has a `builds cargo` run tell the run that started it,
/// on another host, the units it read (`Units::line`): the run that places a
/// job on a host sets it for the host's run.
pub const ASK_VARIABLE: &str = "BUILDS_CARGO_UNITS";

/// The start of the line a host's `builds cargo` prints for the units it
/// read.
pub const MARKER: &str = "builds cargo units: ";

/// A unit that cargo called dirty or compiled.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Compiled {
    /// The unit in cargo's words: `serde v1.0.0`, or `name v0.1.0 (/path)`
    /// for a crate of the workspace.
    pub unit: String,
    /// What cargo said made it dirty; None for a unit cargo compiled with no
    /// `Dirty` line, which no earlier build left a fingerprint of.
    pub reason: Option<String>,
}

/// What a run's verbose output said of its units.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Units {
    /// The units cargo called dirty or compiled, in the order it printed
    /// them.
    pub compiled: Vec<Compiled>,
    /// How many units cargo printed `Fresh` for.
    pub fresh: u32,
}

impl Units {
    /// The line a host prints.
    pub fn line(&self) -> String {
        crate::text::marked_line(MARKER, self)
    }

    /// The units <line> carries, None for a line without `MARKER`, and an
    /// error for one whose units do not read.
    pub fn in_line(line: &str) -> Option<std::result::Result<Units, String>> {
        let json = line.strip_prefix(MARKER)?;
        Some(crate::text::read_marked(json, line, "the run's units"))
    }
}

/// Reads cargo's verbose lines, one at a time.
#[derive(Default)]
pub struct Reader {
    units: Units,
    /// The units a `Dirty` line named, so a `Compiling` line of the same unit
    /// adds none.
    dirty: HashSet<String>,
    /// The `Dirty` lines that name no unit and reason.
    unread: Vec<String>,
}

impl Reader {
    /// Reads one line of cargo's stderr, without its newline.
    pub fn line(&mut self, text: &str) {
        let plain = crate::cargo_run_outcome::without_colors(text);
        let line = plain.trim();
        if let Some(rest) = line.strip_prefix("Dirty ") {
            match rest.split_once(": ") {
                Some((unit, reason)) if !reason.trim().is_empty() => {
                    self.dirty.insert(unit.to_string());
                    self.units.compiled.push(Compiled {
                        unit: unit.to_string(),
                        reason: Some(reason.trim().to_string()),
                    });
                }
                _ => self.unread.push(line.to_string()),
            }
        } else if line.starts_with("Fresh ") {
            self.units.fresh += 1;
        } else if let Some(unit) = line.strip_prefix("Compiling ") {
            let unit = unit.trim();
            if !unit.is_empty() && !self.dirty.contains(unit) {
                self.units.compiled.push(Compiled {
                    unit: unit.to_string(),
                    reason: None,
                });
            }
        }
    }

    /// What the reader has read; an error that says each `Dirty` line it
    /// could not read, since the record would give a unit that cargo called
    /// dirty no reason.
    pub fn units(&self) -> std::result::Result<Units, String> {
        if self.unread.is_empty() {
            Ok(self.units.clone())
        } else {
            Err(format!(
                "cargo's Dirty lines name no unit and reason: {}",
                self.unread.join("; ")
            ))
        }
    }
}

/// Whether <line>, one line of cargo's stderr, is one that `-v` adds and the
/// caller who named no `-v` did not ask for: a `Dirty` or `Fresh` line, and a
/// `Running` line that shows a compiler's command line or a build script's
/// program. The `Running` line of a test program or of `cargo run` is not
/// one, since cargo prints it with `-v` in place of its own line, and the
/// caller needs it.
pub fn added_by_verbose(line: &[u8]) -> bool {
    let text = String::from_utf8_lossy(line);
    let text = crate::cargo_run_outcome::without_colors(&text);
    let text = text.trim();
    if text.starts_with("Dirty ") || text.starts_with("Fresh ") {
        return true;
    }
    text.strip_prefix("Running `").is_some_and(|command| {
        command.contains(" --crate-name ") || command.contains("/build-script-build")
    })
}

/// How a run gets cargo's verbose lines, from the arguments the caller gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verbosity {
    /// builds adds `-v`, reads the lines and keeps them from the caller.
    Added,
    /// The caller named `-v` or `--verbose`: builds reads the lines, which
    /// the caller sees.
    Callers,
    /// builds reads none: the subcommand prints its own `Running` lines, the
    /// caller named `--quiet`, or cargo prints to a terminal.
    Unread,
}

impl Verbosity {
    /// The verbosity of a run of cargo's <subcommand> with the arguments
    /// <args> (those after the subcommand, the program's after `--` among
    /// them), when <relayed> says that cargo's stderr passes through builds.
    pub fn of(subcommand: &[String], args: &[String], relayed: bool) -> Verbosity {
        let compiles = matches!(
            subcommand,
            [word] if matches!(
                word.as_str(),
                "build" | "check" | "clippy" | "doc" | "rustc" | "rustdoc" | "test" | "bench"
            )
        );
        if !relayed || !compiles {
            return Verbosity::Unread;
        }
        let own = args.iter().take_while(|arg| *arg != "--");
        let mut verbose = false;
        for arg in own {
            match arg.as_str() {
                "-q" | "--quiet" => return Verbosity::Unread,
                "-v" | "-vv" | "-vvv" | "--verbose" => verbose = true,
                _ => {}
            }
        }
        if verbose {
            Verbosity::Callers
        } else {
            Verbosity::Added
        }
    }

    /// The argument builds adds to cargo's.
    pub fn added(self) -> Option<&'static str> {
        (self == Verbosity::Added).then_some("-v")
    }
}

/// The units a run had: those that a host's `builds cargo` printed when the
/// run ran on <host>, and those <watch> read of the run's own output when it
/// ran here; None when builds read none. Units that do not read are said, and
/// the run has none.
pub fn read_from(watch: &crate::cargo_run_outcome::Watch, host: Option<&str>) -> Option<Units> {
    let read = match host {
        Some(_) => watch.hosted_units(),
        None => watch.local_units(),
    };
    match read? {
        Ok(units) => Some(units),
        Err(why) => {
            let on = host
                .map(|host| format!(" on host {host}"))
                .unwrap_or_default();
            crate::output::note(format!(
                "builds could not read the units cargo compiled{on}: {why}"
            ));
            None
        }
    }
}

/// Records that run <run> had <units>.
pub fn record(db: &Connection, run: i64, units: &Units) -> Result<()> {
    for (position, compiled) in units.compiled.iter().enumerate() {
        db.execute(
            "INSERT INTO builds_cargo_run_unit (run_id, position, unit, reason) VALUES (?1, ?2, ?3, ?4)",
            params![run, position as i64, compiled.unit, compiled.reason],
        )
        .sql()?;
    }
    db.execute(
        "INSERT INTO builds_cargo_run_fresh (run_id, units) VALUES (?1, ?2)",
        params![run, units.fresh],
    )
    .sql()?;
    Ok(())
}

/// The units run <run> recorded; None for a run that has none.
#[cfg(test)]
pub fn read(db: &Connection, run: i64) -> Result<Option<Units>> {
    use rusqlite::OptionalExtension;
    let Some(fresh) = db
        .query_row(
            "SELECT units FROM builds_cargo_run_fresh WHERE run_id = ?1",
            [run],
            |row| row.get::<_, u32>(0),
        )
        .optional()
        .sql()?
    else {
        return Ok(None);
    };
    let compiled = db
        .prepare(
            "SELECT unit, reason FROM builds_cargo_run_unit WHERE run_id = ?1 ORDER BY position",
        )
        .sql()?
        .query_map([run], |row| {
            Ok(Compiled {
                unit: row.get(0)?,
                reason: row.get(1)?,
            })
        })
        .sql()?
        .collect::<std::result::Result<_, _>>()
        .sql()?;
    Ok(Some(Units { compiled, fresh }))
}

#[cfg(test)]
#[path = "cargo_run_unit_tests.rs"]
mod tests;
