//! When `builds fix` last ran to its end, so that a daemon that restarts
//! waits out the rest of its 5 minutes (daemon/fixes.rs). The record is
//! `fix-ran.json` in builds' caches folder.

use std::path::{Path, PathBuf};

use crate::fail::Result;

fn file(home: &Path) -> PathBuf {
    home.join("Library/Caches/builds/fix-ran.json")
}

/// Records <now>, seconds since 1970, as the time `builds fix` last ran to
/// its end.
pub fn write(home: &Path, now: i64) -> Result<()> {
    crate::readings_file::write_value(&file(home), &now)
}

/// When `builds fix` last ran to its end, seconds since 1970; None when it
/// never did. Fails when the record exists and cannot be read.
pub fn read(home: &Path) -> Result<Option<i64>> {
    let at: i64 = crate::readings_file::read_value(&file(home))?;
    Ok((at > 0).then_some(at))
}
