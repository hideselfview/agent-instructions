//! Why an app build runs: to check a change, or only to make a picture that
//! `builds shots picture` found in no cached run. A landing requires none of
//! the shots prefixes a picture build ran (app_timing.rs `shots_ran`), since
//! nobody ran it to check the branch. The request that starts a build's lanes
//! tells each lane's process in its environment, so no command line can ask
//! for a build that a landing leaves out, and app_timing.rs records it in the
//! transaction that writes the lane's run.

use std::ffi::OsStr;
use std::process::Command;

use rusqlite::{Connection, params};

/// Set in the process of each lane of a picture build.
const PICTURE_BUILD: &str = "BUILDS_APP_BUILD_PICTURE";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Check,
    Picture,
}

impl Purpose {
    /// Tells the lane's process that <command> starts why its build runs.
    pub fn pass_to(self, command: &mut Command) {
        match self {
            Purpose::Check => command.env_remove(PICTURE_BUILD),
            Purpose::Picture => command.env(PICTURE_BUILD, "1"),
        };
    }

    /// Why the build of this lane's process runs, as the request that started
    /// it told it (`pass_to`).
    pub fn of_this_lane() -> Purpose {
        Purpose::of_setting(std::env::var_os(PICTURE_BUILD).as_deref())
    }

    fn of_setting(setting: Option<&OsStr>) -> Purpose {
        match setting {
            Some(_) => Purpose::Picture,
            None => Purpose::Check,
        }
    }
}

/// Records why app build run <run> ran.
pub fn record(db: &Connection, run: i64, purpose: Purpose) -> rusqlite::Result<()> {
    if purpose == Purpose::Picture {
        db.execute(
            "INSERT INTO app_build_picture_runs (run_id) VALUES (?1)",
            params![run],
        )?;
    }
    Ok(())
}

/// Why app build run <run> ran.
#[cfg(test)]
pub fn read(db: &Connection, run: i64) -> rusqlite::Result<Purpose> {
    let picture: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM app_build_picture_runs WHERE run_id = ?1)",
        params![run],
        |row| row.get(0),
    )?;
    Ok(if picture {
        Purpose::Picture
    } else {
        Purpose::Check
    })
}

#[cfg(test)]
#[path = "app_build_purpose_tests.rs"]
mod tests;
