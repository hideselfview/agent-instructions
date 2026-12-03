//! The log of what `builds health` did on its own: the claims it released,
//! the main checkouts it brought forward, the reviews it closed and the
//! processes it stopped. The report names none of these, since each is
//! routine. The log is `health.log` in builds' caches folder, and each line
//! starts with the time it was written.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The log file under <home>.
fn file(home: &Path) -> PathBuf {
    home.join("Library/Caches/builds/health.log")
}

/// Appends <line> to the log with the time <now>. A log that cannot be
/// written is a note on stderr, since the line is then lost.
pub fn routine(home: &Path, now: i64, line: impl AsRef<str>) {
    let path = file(home);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        })
        .and_then(|mut log| writeln!(log, "{} {}", crate::text::local_minute(now), line.as_ref()));
    if let Err(error) = written {
        crate::output::note(format!(
            "health could not write its log {}: {error}; the line was: {}",
            path.display(),
            line.as_ref()
        ));
    }
}

#[cfg(test)]
#[path = "health_log_tests.rs"]
mod tests;
