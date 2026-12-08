//! The sessions builds has open on a host's shared ssh connections. A host's
//! sshd allows `MaxSessions` sessions on one connection (10 unless its
//! sshd_config says otherwise), and a session past the limit is refused: ssh
//! then opens a connection of its own for that command. So builds opens
//! several master connections to a host and gives each command a session on
//! the first master with room.
//!
//! The count lives in lock files, because many builds processes share a host.
//! A host has one file per session slot, `<key>.session-<n>` in the masters'
//! folder; slot n belongs to master n / capacity. A command takes the lowest
//! free slot with flock(2) and keeps the lock until its ssh process exits (the
//! ssh process inherits the descriptor), so a crashed builds frees its slots.
//! A master that a command's ssh started in the background holds that command's
//! slot until the master ends, which keeps the count above the real number of
//! sessions, never below.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fail::{Context, Result};

/// The sessions on one connection that sshd allows when its configuration says
/// nothing (`MaxSessions`).
pub const DEFAULT_LIMIT: usize = 10;

/// How many sessions of a connection builds leaves to what it does not count:
/// the ssh that git and rsync run share the first master.
const SPARE: usize = 2;

/// How many master connections builds opens to one host. Commands past the
/// sessions of all of them wait for one to end.
pub const MASTERS: usize = 4;

/// What ssh prints when the master's host refuses a session.
pub const REFUSED: &str = "Session open refused by peer";

/// How many sessions builds opens on one master when the host allows <limit>.
pub fn capacity(limit: usize) -> usize {
    limit.saturating_sub(SPARE).max(1)
}

/// The master that session slot <slot> uses, when each master takes <capacity>.
pub fn master_of(slot: usize, capacity: usize) -> usize {
    slot / capacity
}

/// The ControlPath option's value for master <master> of the connections whose
/// sockets are in <folder>: `%C` is ssh's hash of the connection's user, host
/// and port.
pub fn control_path(folder: &Path, master: usize) -> String {
    match master {
        0 => format!("{}/%C", folder.display()),
        n => format!("{}/%C-{n}", folder.display()),
    }
}

/// The limit a host's `sshd -T` printed, if it printed one.
pub fn parse_limit(sshd_config: &str) -> Option<usize> {
    sshd_config.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next()?.eq_ignore_ascii_case("maxsessions")).then(|| words.next()?.parse().ok())?
    })
}

/// The name that files about the host at <target> carry.
fn key(target: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(target.as_bytes());
    digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A session slot on a master, held until the command that took it ends.
pub struct Slot {
    pub master: usize,
    file: File,
}

impl Slot {
    /// Has <command>'s process keep the slot until it exits: the process
    /// inherits the locked descriptor. This builds process drops its own copy
    /// with <command>.
    pub fn keep_for(self, command: &mut Command) {
        use std::os::unix::process::CommandExt;
        let file = self.file;
        // SAFETY: the closure makes only an fcntl call, which is safe between
        // fork and exec.
        unsafe {
            command.pre_exec(move || crate::flock::inherit(file.as_raw_fd()));
        }
    }
}

/// The lowest free session slot of the host at <target>, whose slot files are
/// in <folder>, when the host allows <limit> sessions on a connection. Waits
/// while all `MASTERS` masters are full.
pub fn claim(folder: &Path, target: &str, limit: usize) -> Result<Slot> {
    let capacity = capacity(limit);
    let total = capacity * MASTERS;
    let path = |slot: usize| folder.join(format!("{}.session-{slot}", key(target)));
    for slot in 0..total {
        if let Some(file) = crate::flock::try_lock_creating(&path(slot), libc::LOCK_EX)? {
            return Ok(Slot {
                master: master_of(slot, capacity),
                file,
            });
        }
    }
    // Every slot is taken. Wait on one, chosen so that waiting commands do
    // not all queue on the same.
    let slot = std::process::id() as usize % total;
    let file = crate::flock::lock_creating(&path(slot), libc::LOCK_EX)?;
    Ok(Slot {
        master: master_of(slot, capacity),
        file,
    })
}

/// The file in <folder> that records the limit read from the host at <target>.
fn limit_file(folder: &Path, target: &str) -> PathBuf {
    folder.join(format!("{}.max-sessions", key(target)))
}

/// The limit recorded for the host at <target>, if builds read one.
pub fn recorded_limit(folder: &Path, target: &str) -> Option<usize> {
    std::fs::read_to_string(limit_file(folder, target))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Records <limit> for the host at <target>: written whole, then renamed into
/// place, so no reader sees half of it.
pub fn record_limit(folder: &Path, target: &str, limit: usize) -> Result<()> {
    let file = limit_file(folder, target);
    let temporary = file.with_extension(format!("max-sessions-{}", std::process::id()));
    std::fs::write(&temporary, format!("{limit}\n"))
        .context(|| format!("writing {}", temporary.display()))?;
    std::fs::rename(&temporary, &file).context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
#[path = "ssh_sessions_tests.rs"]
mod tests;
