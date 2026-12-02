//! The `builds cargo` runs of app builds that a host compiles at once. A run
//! compiles one job per core, so a few runs fill the host and the rest only
//! lengthen sccache's queue: on 2026-12-02 twelve cold bridge builds ran at
//! once on one Mac, each too slow to finish. A run that an app build's step
//! starts (`BUILDS_APP_BUILD_PROJECT`) and that runs on this machine takes a
//! slot first, and waits in line while the machine has no room for it.
//!
//! The record is the folder `compile-slots` beside the file `hosts`, on the
//! machine that runs the compiles: one file per run, named
//! `<state>.<time>.<pid>`, where the state is `waiting` or `running`, the time
//! is when the run joined the line, and the pid is its `builds cargo`
//! process. A run counts while its process runs, and a pick that reads the
//! file of a run that ended deletes it. The runs go in the order they joined:
//! a waiting run takes its slot only when no run joined before it still
//! waits.
//!
//! A machine runs one more compile when it runs none, so that a loaded
//! machine still makes progress, or when its 5-minute load, with each run
//! that started in the last minute counted as its cores (the load average
//! shows a run only some time after it starts, `Probe::room_after`), leaves
//! the cores of one more run under the top of its load band
//! (host_band.rs).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::fail::{Context, Result};
use crate::host_band::Band;
use crate::places::Places;

/// How long a run that started counts as recent: the window of the one-minute
/// load average (`cargo_starts::WINDOW_SECONDS`).
const RECENT_SECONDS: i64 = crate::cargo_starts::WINDOW_SECONDS;

/// How often a waiting run reads the load again. The load is a measure that
/// changes without any event, so a run waits for it by reading it.
const READ_EVERY: Duration = Duration::from_secs(2);

/// How often a waiting run says that it still waits. A step's time limit
/// counts from its last output, so a run in line is not a stuck one.
const SAY_EVERY: Duration = Duration::from_secs(60);

/// The slot a run holds while it compiles: its file in the record, deleted
/// when the run ends.
pub struct Slot {
    path: PathBuf,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What the machine shows when a run asks for a slot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub cores: u32,
    /// The 5-minute load average.
    pub load: f64,
    pub band: Band,
}

/// Whether a machine with <room>, which runs <running> compiles of which
/// <recent> started in the last minute, takes one more.
pub fn admits(room: Room, running: u32, recent: u32) -> bool {
    let cores = f64::from(room.cores);
    running == 0 || room.load + f64::from(recent) * cores + cores <= room.band.high
}

#[derive(Debug, PartialEq)]
struct Entry {
    running: bool,
    joined: i64,
    pid: i32,
    path: PathBuf,
}

fn dir_of(places: &Places) -> PathBuf {
    crate::host::hosts_file(places).with_file_name("compile-slots")
}

fn file_name(running: bool, joined: i64, pid: u32) -> String {
    let state = if running { "running" } else { "waiting" };
    format!("{state}.{joined:020}.{pid}")
}

fn parse(path: &Path) -> Option<Entry> {
    let name = crate::checkout::file_name(path);
    let mut parts = name.splitn(3, '.');
    let running = match parts.next()? {
        "running" => true,
        "waiting" => false,
        _ => return None,
    };
    Some(Entry {
        running,
        joined: parts.next()?.parse().ok()?,
        pid: parts.next()?.parse().ok()?,
        path: path.to_path_buf(),
    })
}

/// The runs that count, read under the record's lock: those whose process
/// runs. The file of one that ended is deleted.
fn read(dir: &Path) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).context(|| format!("listing {}", dir.display()))? {
        let path = entry
            .context(|| format!("listing {}", dir.display()))?
            .path();
        let Some(entry) = parse(&path) else { continue };
        if !crate::procs::runs(entry.pid) {
            std::fs::remove_file(&path).context(|| format!("removing {}", path.display()))?;
            continue;
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// Joins the line, waits for this run's turn and for room, and returns its
/// slot. <room> reads the machine's room each time it is asked; <now> is
/// seconds since 1970; <say> says the run waits, once at first and again
/// each minute.
pub fn take(
    places: &Places,
    room: &dyn Fn() -> Result<Room>,
    now: &dyn Fn() -> i64,
    say: &dyn Fn(String),
) -> Result<Slot> {
    let dir = dir_of(places);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let pid = std::process::id();
    let joined = now();
    let waiting = dir.join(file_name(false, joined, pid));
    std::fs::write(&waiting, "").context(|| format!("writing {}", waiting.display()))?;
    // Deleted unless the run takes its slot: a failure on the way leaves no
    // file of a run that waits for nothing.
    let mut mine = Slot {
        path: waiting.clone(),
    };
    let mut said: Option<std::time::Instant> = None;
    loop {
        {
            let _lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
            let entries = read(&dir)?;
            let first = entries
                .iter()
                .filter(|entry| !entry.running)
                .map(|entry| (entry.joined, entry.pid))
                .min();
            let running: Vec<&Entry> = entries.iter().filter(|entry| entry.running).collect();
            let recent = running
                .iter()
                .filter(|entry| now() - entry.joined < RECENT_SECONDS)
                .count() as u32;
            if first == Some((joined, pid as i32)) && admits(room()?, running.len() as u32, recent)
            {
                let taken = dir.join(file_name(true, now(), pid));
                std::fs::rename(&waiting, &taken)
                    .context(|| format!("renaming {}", waiting.display()))?;
                mine.path = taken;
                return Ok(mine);
            }
            if said.is_none_or(|at| at.elapsed() >= SAY_EVERY) {
                said = Some(std::time::Instant::now());
                let ahead = entries
                    .iter()
                    .filter(|entry| {
                        !entry.running && (entry.joined, entry.pid) < (joined, pid as i32)
                    })
                    .count();
                say(format!(
                    "this machine compiles {} app build runs and {ahead} more wait before this one: builds cargo waits for room",
                    running.len()
                ));
            }
        }
        std::thread::sleep(READ_EVERY);
    }
}

/// The room this machine has now.
pub fn room_here(places: &Places) -> Result<Room> {
    let cores = crate::procs::cores() as u32;
    let band = crate::host::read_file(places)?
        .local_band
        .unwrap_or_else(|| Band::of_cores(cores));
    Ok(Room {
        cores,
        load: crate::procs::load_average()[1],
        band,
    })
}

#[cfg(test)]
#[path = "compile_slots_tests.rs"]
mod tests;
