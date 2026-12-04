//! The log of every change of a host's simulator devices of builds
//! (simulator.rs): each create, boot, shutdown and delete, with what asked
//! for it, so that a device that changes state can always be explained.
//!
//! builds writes a line where it acts (`Log::create`, `Log::change`): the
//! process, the job it acts for ("bae's ios-1, step shots") and why. Another
//! process, such as xcodebuild, which shuts a device down and boots it again
//! when its test process dies, says nothing to builds, so builds compares
//! each reading of a host's devices with the states it last saw (`Log::saw`):
//! the builds daemon reads every host's devices each round, and a step reads
//! them before it changes one. Each difference that builds did not make is a
//! line that names the state seen, when builds saw it, and the run that
//! leased the device then.
//!
//! The log is `<root>/.app-simulators/<host>.log`, one line per change, and
//! the states builds last saw are `<host>.seen` beside it, read and written
//! under the lock `<host>.seen.lock`. While builds changes a device it marks
//! the device's name in the seen file with its process, and a comparison
//! leaves a marked device alone, so builds' own change never reads as
//! another process's. A comparison also leaves a device that builds set in
//! the millisecond of the reading or after it, since the reading may be
//! older than builds' change.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;
use crate::simulator::Device;

/// A change of a simulator device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Create,
    Boot,
    ShutDown,
    Delete,
}

impl Change {
    /// The words of the change done to a device: "shut it down".
    fn done(self) -> &'static str {
        match self {
            Change::Create => "created it",
            Change::Boot => "booted it",
            Change::ShutDown => "shut it down",
            Change::Delete => "deleted it",
        }
    }

    /// The words of the change to do: "shut down".
    fn verb(self) -> &'static str {
        match self {
            Change::Create => "create",
            Change::Boot => "boot",
            Change::ShutDown => "shut down",
            Change::Delete => "delete",
        }
    }
}

/// When each boot and shutdown of a device that <text>, a host's log, says
/// happened, in seconds since 1970, in the log's order. A line of builds' own
/// change counts when it succeeded; a line of another process counts each
/// change it names. Creations, deletions, failed attempts and the line that
/// begins the watch are no boot or shutdown.
fn state_changes(text: &str) -> Vec<i64> {
    let mut at = Vec::new();
    for line in text.lines() {
        let Some(when) = line.get(..19).and_then(crate::text::local_second_epoch) else {
            continue;
        };
        let Some((_, said)) = line.split_once("): ") else {
            continue;
        };
        let changes = if said.starts_with("builds booted it for ")
            || said.starts_with("builds shut it down for ")
        {
            1
        } else if let Some(other) = said.strip_prefix("another process, such as xcodebuild, ") {
            let done = other.split(": builds found").next().unwrap_or(other);
            done.matches("booted it").count() + done.matches("shut it down").count()
        } else {
            0
        };
        at.extend(std::iter::repeat_n(when, changes));
    }
    at
}

/// Each host that has a simulator log, by name, and when its devices booted
/// or shut down at or after <since>, in seconds since 1970.
pub fn state_changes_since(places: &Places, since: i64) -> Result<Vec<(String, Vec<i64>)>> {
    let folder = places
        .app_simulator_log_file("any")
        .parent()
        .expect("a log file has a folder")
        .to_path_buf();
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).context(|| format!("reading {}", folder.display())),
    };
    let mut hosts = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("reading {}", folder.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(host) = name.strip_suffix(".log") else {
            continue;
        };
        let file = entry.path();
        let text =
            std::fs::read_to_string(&file).context(|| format!("reading {}", file.display()))?;
        let at = state_changes(&text)
            .into_iter()
            .filter(|at| *at >= since)
            .collect();
        hosts.push((host.to_string(), at));
    }
    hosts.sort();
    Ok(hosts)
}

/// What builds last knew of one device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Known {
    name: String,
    booted: bool,
    /// When builds read or set this state, in milliseconds since 1970.
    at: u64,
}

/// The states builds last saw of a host's devices, and the devices it
/// changes now.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    /// Each device of builds, by its id.
    devices: BTreeMap<String, Known>,
    /// The name of each device that builds changes now, with the process
    /// that changes it.
    changing: BTreeMap<String, i32>,
}

/// The log of one host's devices, written for one process of builds.
pub struct Log<'a> {
    places: &'a Places,
    host: String,
    /// What this process of builds acts for: "bae's ios-1, step shots".
    by: String,
}

/// Milliseconds since 1970 at <at>.
fn millis(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .expect("the clock reads after 1970")
        .as_millis() as u64
}

/// The local time of <at> milliseconds since 1970, to the second.
fn local(at: u64) -> String {
    crate::text::local_second((at / 1000) as i64)
}

impl<'a> Log<'a> {
    /// The log of <host>'s devices for the process of builds that acts for
    /// <by>.
    pub fn new(places: &'a Places, host: &str, by: &str) -> Log<'a> {
        Log {
            places,
            host: host.to_string(),
            by: by.to_string(),
        }
    }

    fn seen_file(&self) -> PathBuf {
        self.places.app_simulator_seen_file(&self.host)
    }

    /// Reads the seen file, None when builds has not watched the host yet,
    /// and gives it to <change> under its lock, then writes what <change>
    /// left, and appends the lines <change> returns to the log.
    fn update<T>(
        &self,
        change: impl FnOnce(&mut Option<Seen>) -> Result<(T, Vec<String>)>,
    ) -> Result<T> {
        let file = self.seen_file();
        let (_lock, mut seen) = read_locked(&file)?;
        let before = seen.clone();
        let (value, lines) = change(&mut seen)?;
        if let Some(seen) = &seen
            && Some(seen) != before.as_ref()
        {
            crate::whole_file::write(
                &file,
                serde_json::to_vec(seen).expect("the seen states serialize"),
            )?;
        }
        self.append(&lines)?;
        Ok(value)
    }

    /// Appends <lines> to the log and says each one.
    fn append(&self, lines: &[String]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let file = self.places.app_simulator_log_file(&self.host);
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .context(|| format!("opening {}", file.display()))?;
        let mut text = String::new();
        for line in lines {
            crate::output::note(format!("simulator: {line}"));
            text.push_str(line);
            text.push('\n');
        }
        log.write_all(text.as_bytes())
            .context(|| format!("writing {}", file.display()))
    }

    /// The start of a line about the device <name> (<udid>) at <at>.
    fn line_start(&self, at: u64, name: &str, udid: &str) -> String {
        format!("{} {} {name} ({udid})", local(at), self.host)
    }

    /// Compares <devices>, every device of the host as builds read them at
    /// <read_at>, with the states builds last saw, and writes a line for
    /// each change of a device of builds that builds did not make. Leaves
    /// each device that builds changes now, and each that builds set at
    /// <read_at> or after. The first reading of a host writes one line that lists its
    /// devices.
    pub fn saw(&self, devices: &[Device], read_at: SystemTime) -> Result<()> {
        let read_at = millis(read_at);
        let ours: Vec<&Device> = devices
            .iter()
            .filter(|device| crate::simulator::device_number(&device.name).is_some())
            .collect();
        self.update(|seen| {
            let Some(seen) = seen else {
                *seen = Some(Seen {
                    devices: ours
                        .iter()
                        .map(|device| (device.udid.clone(), known(device, read_at)))
                        .collect(),
                    changing: BTreeMap::new(),
                });
                let listed: Vec<String> = ours
                    .iter()
                    .map(|device| {
                        format!("{} ({}) {}", device.name, device.udid, state(device.booted))
                    })
                    .collect();
                let line = format!(
                    "{} {}: builds began to watch its simulator devices: {}",
                    local(read_at),
                    self.host,
                    if listed.is_empty() {
                        "none".to_string()
                    } else {
                        listed.join(", ")
                    }
                );
                return Ok(((), vec![line]));
            };
            seen.changing.retain(|_, pid| crate::procs::runs(*pid));
            let mut udids: Vec<String> = seen.devices.keys().cloned().collect();
            udids.extend(ours.iter().map(|device| device.udid.clone()));
            udids.sort();
            udids.dedup();
            let mut lines = Vec::new();
            for udid in udids {
                let before = seen.devices.get(&udid).cloned();
                let now = ours.iter().find(|device| device.udid == udid);
                let name = match (&before, now) {
                    (_, Some(device)) => device.name.clone(),
                    (Some(known), None) => known.name.clone(),
                    (None, None) => unreachable!("each id is a known or a read device's"),
                };
                if seen.changing.contains_key(&name)
                    || before.as_ref().is_some_and(|known| known.at >= read_at)
                {
                    continue;
                }
                let changes = differences(before.as_ref(), now.map(|device| device.booted));
                if !changes.is_empty() {
                    let found = match now {
                        Some(device) => state(device.booted),
                        None => "gone",
                    };
                    let last = match &before {
                        Some(known) => format!(
                            ", and had seen it {} at {}",
                            state(known.booted),
                            local(known.at)
                        ),
                        None => String::new(),
                    };
                    let leased = match crate::simulator_lock::holder(self.places, &self.host, &name)?
                    {
                        Some(holder) => format!("{holder} leased it"),
                        None => "no run leased it".to_string(),
                    };
                    let done: Vec<&str> = changes.iter().map(|change| change.done()).collect();
                    lines.push(format!(
                        "{}: another process, such as xcodebuild, {}: builds found it {found} at {}{last}; {leased}",
                        self.line_start(read_at, &name, &udid),
                        done.join(" and "),
                        local(read_at),
                    ));
                }
                match now {
                    Some(device) => {
                        seen.devices.insert(udid, known(device, read_at));
                    }
                    None => {
                        seen.devices.remove(&udid);
                    }
                }
            }
            Ok(((), lines))
        })
    }

    /// Marks the device <name> as one this process changes, runs <act>, and
    /// writes the line that says what builds did to it and why (<why>), or
    /// that the change failed. <act> returns the device's id, which `change`
    /// knows before and `create` learns from the act. On a host builds has
    /// not watched yet, the line is all it writes: the first reading lists
    /// the devices.
    fn record(
        &self,
        change: Change,
        name: &str,
        why: &str,
        act: impl FnOnce() -> Result<String>,
    ) -> Result<String> {
        let pid = std::process::id() as i32;
        self.update(|seen| {
            if let Some(seen) = seen {
                seen.changing.insert(name.to_string(), pid);
            }
            Ok(((), Vec::new()))
        })?;
        let acted = act();
        let at = millis(SystemTime::now());
        let by = format!("{} (process {pid})", self.by);
        self.update(|seen| {
            if let Some(seen) = seen.as_mut() {
                seen.changing.remove(name);
                if let Ok(udid) = &acted {
                    match change {
                        Change::Delete => {
                            seen.devices.remove(udid);
                        }
                        Change::Create | Change::Boot | Change::ShutDown => {
                            seen.devices.insert(
                                udid.clone(),
                                Known {
                                    name: name.to_string(),
                                    booted: change == Change::Boot,
                                    at,
                                },
                            );
                        }
                    }
                }
            }
            let line = match &acted {
                Ok(udid) => format!(
                    "{}: builds {} for {by}, because {why}",
                    self.line_start(at, name, udid),
                    change.done()
                ),
                Err(error) => format!(
                    "{} {} {name}: builds tried to {} it for {by}, because {why}, and failed: {error}",
                    local(at),
                    self.host,
                    change.verb(),
                ),
            };
            Ok(((), vec![line]))
        })?;
        acted
    }

    /// Creates the device <name> with <act>, which returns its id, because
    /// of <why>, writing the line that says so.
    pub fn create(
        &self,
        name: &str,
        why: &str,
        act: impl FnOnce() -> Result<String>,
    ) -> Result<String> {
        self.record(Change::Create, name, why, act)
    }

    /// Makes <change> of the device <name>, whose id is <udid>, with <act>,
    /// because of <why>, writing the line that says so.
    pub fn change(
        &self,
        change: Change,
        (name, udid): (&str, &str),
        why: &str,
        act: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.record(change, name, why, || act().map(|()| udid.to_string()))
            .map(|_| ())
    }
}

/// The changes that took a device from <before>, what builds last knew of
/// it (None when it did not exist), to <now>, whether it is booted (None
/// when it is gone), in the order they happened.
fn differences(before: Option<&Known>, now: Option<bool>) -> Vec<Change> {
    match (before.map(|known| known.booted), now) {
        (None, Some(true)) => vec![Change::Create, Change::Boot],
        (None, Some(false)) => vec![Change::Create],
        (Some(true), None) => vec![Change::ShutDown, Change::Delete],
        (Some(false), None) => vec![Change::Delete],
        (Some(true), Some(false)) => vec![Change::ShutDown],
        (Some(false), Some(true)) => vec![Change::Boot],
        (Some(true), Some(true)) | (Some(false), Some(false)) | (None, None) => Vec::new(),
    }
}

/// What builds knows of <device> as it read it at <at>.
fn known(device: &Device, at: u64) -> Known {
    Known {
        name: device.name.clone(),
        booted: device.booted,
        at,
    }
}

/// The seen file <file> under its lock: the lock, which the caller holds
/// while it uses what it read, and the file's states, None when builds has
/// not watched the host yet.
fn read_locked(file: &Path) -> Result<(std::fs::File, Option<Seen>)> {
    crate::host_lock::create_folder_of(file)?;
    let lock = crate::flock::lock_creating(&lock_file(file), libc::LOCK_EX)?;
    let seen = match std::fs::read(file) {
        Ok(text) => match serde_json::from_slice::<Seen>(&text) {
            Ok(seen) => Some(seen),
            Err(error) => fail!("reading {}: {error}", file.display()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    Ok((lock, seen))
}

/// The devices of builds on <host> that builds last saw, by name in number
/// order, each with whether it was booted; none when builds has not watched
/// the host yet.
pub fn last_seen(places: &Places, host: &str) -> Result<Vec<(String, bool)>> {
    let (_lock, seen) = read_locked(&places.app_simulator_seen_file(host))?;
    let Some(seen) = seen else {
        return Ok(Vec::new());
    };
    // Two ids of one name, as a delete and a create leave them until the
    // next reading, count as one device, booted when either is.
    let mut named: BTreeMap<String, bool> = BTreeMap::new();
    for known in seen.devices.into_values() {
        *named.entry(known.name).or_default() |= known.booted;
    }
    let mut devices: Vec<(String, bool)> = named.into_iter().collect();
    devices.sort_by_key(|(name, _)| crate::simulator::device_number(name));
    Ok(devices)
}

/// The word of a device's state.
fn state(booted: bool) -> &'static str {
    if booted { "booted" } else { "shut down" }
}

/// The lock of the seen file <file>.
fn lock_file(file: &Path) -> PathBuf {
    let mut name = file
        .file_name()
        .expect("the seen file has a name")
        .to_owned();
    name.push(".lock");
    file.with_file_name(name)
}

#[cfg(test)]
#[path = "simulator_log_tests.rs"]
mod tests;
