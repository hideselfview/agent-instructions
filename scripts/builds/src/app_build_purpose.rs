//! Why an app build ran: to check a change, or only to make a picture that
//! `builds shots picture` found in no cached run. A landing requires none of
//! the shots prefixes a picture build ran (app_timing.rs `shots_ran`), since
//! nobody ran it to check the branch. No app build runs now, so only tests
//! write the table, as fixtures of the readers that remain.

use rusqlite::{Connection, params};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Check,
    Picture,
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
