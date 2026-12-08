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
//! free slot with flock(2). The ssh process cannot keep the lock itself: ssh
//! closes every descriptor it inherits. So a builds process of its own
//! (`COMMAND`) holds the lock and runs ssh as its child, and the lock lasts
//! until ssh exits, however the caller treats the command it started. A
//! crashed holder frees its slot.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};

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

/// The command line word that makes builds hold a session slot while it runs
/// the ssh command that follows (`run_holding`).
pub const COMMAND: &str = "__ssh-session";

/// The environment variable that names the descriptor of the held slot.
const SLOT_FD: &str = "BUILDS_SSH_SLOT_FD";

/// A session slot on a master, held until the command that took it ends.
pub struct Slot {
    pub master: usize,
    file: File,
}

impl Slot {
    /// <ssh>, run by a builds process that holds this slot until ssh exits:
    /// `<builds> __ssh-session <program> <args>`. The new process inherits the
    /// locked descriptor; this process drops its copy with the command.
    pub fn hold_for(self, ssh: &Command) -> Result<Command> {
        use std::os::unix::process::CommandExt;
        let builds =
            std::env::current_exe().context(|| "finding the builds program".to_string())?;
        let mut command = Command::new(builds);
        command
            .arg(COMMAND)
            .arg(ssh.get_program())
            .args(ssh.get_args())
            .env(SLOT_FD, self.file.as_raw_fd().to_string());
        let file = self.file;
        // SAFETY: the closure makes only an fcntl call, which is safe between
        // fork and exec.
        unsafe {
            command.pre_exec(move || crate::flock::inherit(file.as_raw_fd()));
        }
        Ok(command)
    }
}

/// The pid of the ssh process that `run_holding` waits for, for the handler
/// that passes on a signal.
static CHILD: AtomicI32 = AtomicI32::new(0);

extern "C" fn pass_signal(signal: libc::c_int) {
    let child = CHILD.load(Ordering::SeqCst);
    if child > 0 {
        unsafe { libc::kill(child, signal) };
    }
}

/// Runs <program> with <args> and its standard streams, passes on the signals
/// that end it, waits for it, and holds the slot that `SLOT_FD` names until it
/// exits. Returns the exit code ssh gives: its own, or 128 and the signal that
/// ended it.
pub fn run_holding(program: &OsStr, args: &[OsString]) -> Result<i32> {
    let fd = crate::flock::descriptor_named(SLOT_FD)?
        .ok_or_else(|| crate::fail::Fail::Message(format!("{SLOT_FD} is not set")))?;
    // Closes on exec, so the ssh process does not hold the lock.
    let _slot = crate::flock::adopt(fd)?;
    let mut child = Command::new(program)
        .args(args)
        .env_remove(SLOT_FD)
        .spawn()
        .context(|| format!("running {}", program.to_string_lossy()))?;
    CHILD.store(child.id() as i32, Ordering::SeqCst);
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        unsafe { libc::signal(signal, pass_signal as extern "C" fn(libc::c_int) as usize) };
    }
    let status = child
        .wait()
        .context(|| format!("waiting for {}", program.to_string_lossy()))?;
    Ok(status.code().unwrap_or_else(|| {
        use std::os::unix::process::ExitStatusExt;
        128 + status.signal().unwrap_or(0)
    }))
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

/// The limit recorded for the host at <target>: None when builds recorded
/// none, and a failure when the record cannot be read or is no number.
pub fn recorded_limit(folder: &Path, target: &str) -> Result<Option<usize>> {
    let file = limit_file(folder, target);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => crate::fail!("reading {}: {error}", file.display()),
    };
    match text.trim().parse() {
        Ok(limit) => Ok(Some(limit)),
        Err(_) => crate::fail!(
            "{} holds {:?}, which is no number",
            file.display(),
            text.trim()
        ),
    }
}

/// Records <limit> for the host at <target>, whole.
pub fn record_limit(folder: &Path, target: &str, limit: usize) -> Result<()> {
    crate::whole_file::write(&limit_file(folder, target), format!("{limit}\n"))
}

#[cfg(test)]
#[path = "ssh_sessions_tests.rs"]
mod tests;
