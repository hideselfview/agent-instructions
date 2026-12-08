//! flock(2): how builds opens a lock file and takes, or tries to take, its
//! lock. Every lock builds takes on a whole file goes through here.

use std::fs::File;
use std::os::fd::{AsRawFd, RawFd};
use std::path::Path;

use crate::fail;
use crate::fail::{Context, Fail, Result};

/// Allows a descriptor to stay open across exec. Uses only syscalls, so a
/// caller can set the flag in the forked child before it execs.
pub fn inherit(fd: RawFd) -> std::io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Makes a descriptor close on exec again, so that no program the process
/// starts keeps the lock on it.
pub fn close_on_exec(fd: RawFd) -> std::io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// The descriptor that the environment variable <variable> names, which a
/// parent process passed on with `inherit`; None when the variable is unset.
pub fn descriptor_named(variable: &str) -> Result<Option<RawFd>> {
    let Some(value) = std::env::var_os(variable) else {
        return Ok(None);
    };
    match value.to_str().and_then(|text| text.parse().ok()) {
        Some(fd) => Ok(Some(fd)),
        None => fail!("{variable} names no descriptor: {value:?}"),
    }
}

/// The lock file that descriptor <fd> names, which a parent process locked
/// and passed on with `inherit`. The descriptor closes on exec from here on.
/// The caller owns the descriptor: nothing else closes it.
pub fn adopt(fd: RawFd) -> Result<File> {
    use std::os::fd::FromRawFd;
    close_on_exec(fd)
        .map_err(|error| Fail::Message(format!("reading descriptor {fd}: {error}")))?;
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Releases <file>'s lock for every process that holds the same open file,
/// the parent that passed it on included.
pub fn unlock(file: &File) -> std::io::Result<()> {
    flock(file, libc::LOCK_UN).map(|_| ())
}

/// Calls flock(2) with <operation> on <file>, and calls it again when a
/// signal interrupts the wait. Returns false when <operation> has `LOCK_NB`
/// and another process holds a lock that keeps this one out.
fn flock(file: &File, operation: libc::c_int) -> std::io::Result<bool> {
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), operation) } == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        match error.kind() {
            std::io::ErrorKind::Interrupted => continue,
            std::io::ErrorKind::WouldBlock => return Ok(false),
            _ => return Err(error),
        }
    }
}

/// Takes <how> (`LOCK_SH` or `LOCK_EX`) on <file>, waiting while another
/// process holds a lock that keeps this one out.
pub fn lock_io(file: &File, how: libc::c_int) -> std::io::Result<()> {
    flock(file, how).map(|_| ())
}

/// Takes <how> (`LOCK_SH` or `LOCK_EX`) on <file>, the file at <path>,
/// waiting while another process holds a lock that keeps this one out. A
/// stop signal ends the wait with a failure (lock_wake.rs `lock_until_stopped`).
pub fn lock(file: &File, how: libc::c_int, path: &Path) -> Result<()> {
    if try_lock(file, how, path)? {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    return crate::lock_wake::lock_until_stopped(file, how, path);
    // Off macOS no kqueue waits, so the lock waits in `flock`.
    #[cfg(not(target_os = "macos"))]
    lock_io(file, how).map_err(|error| failed(path, error))
}

/// Tries to take <how> (`LOCK_SH` or `LOCK_EX`) on <file>: returns false at
/// once when another process holds a lock that keeps this one out.
pub fn try_lock_io(file: &File, how: libc::c_int) -> std::io::Result<bool> {
    flock(file, how | libc::LOCK_NB)
}

/// `try_lock_io` on <file>, the file at <path>, which its error names.
pub fn try_lock(file: &File, how: libc::c_int, path: &Path) -> Result<bool> {
    try_lock_io(file, how).map_err(|error| failed(path, error))
}

/// The error that says locking the file at <path> failed with <error>.
pub fn failed(path: &Path, error: std::io::Error) -> Fail {
    Fail::Message(format!("locking {}: {error}", path.display()))
}

/// Opens the lock file at <path> for reading and writing, creates it when it
/// is missing, and never empties it.
pub fn open_creating(path: &Path) -> Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .context(|| format!("opening {}", path.display()))
}

/// Takes <how> (`LOCK_SH` or `LOCK_EX`) on the file at <path>, creating it
/// when it is missing, waiting while another process holds a lock that keeps
/// this one out. The lock lasts until the file returned is dropped, and in
/// each process that inherits its descriptor (`inherit`).
pub fn lock_creating(path: &Path, how: libc::c_int) -> Result<File> {
    let file = open_creating(path)?;
    lock(&file, how, path)?;
    Ok(file)
}

/// `lock_creating` without the wait: None while another process holds a lock
/// that keeps this one out.
pub fn try_lock_creating(path: &Path, how: libc::c_int) -> Result<Option<File>> {
    loop {
        let file = open_creating(path)?;
        if !try_lock(&file, how, path)? {
            return Ok(None);
        }
        // A holder that removed the file let go of it after this opened it:
        // the lock is on a file no other process takes, so it keeps no one
        // out. Open the file at the path again.
        if names(&file, path)? {
            return Ok(Some(file));
        }
    }
}

/// Whether the path <path> names the open file <file>: a lock file that
/// another process removed, or removed and made again, after this one opened
/// it names another file or none.
pub fn names(file: &File, path: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let open = file
        .metadata()
        .context(|| format!("reading {}", path.display()))?;
    match std::fs::metadata(path) {
        Ok(named) => Ok(named.dev() == open.dev() && named.ino() == open.ino()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => fail!("reading {}: {error}", path.display()),
    }
}

/// Whether a process holds a lock at <path>. A missing path has no lock.
pub fn is_held(path: &Path) -> Result<bool> {
    match File::open(path) {
        Ok(file) => Ok(!try_lock(&file, libc::LOCK_EX, path)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => fail!("opening {}: {error}", path.display()),
    }
}

/// How often a wait for another job says that it still waits. A step's time
/// limit counts from the step's last output, so a wait that says nothing
/// would count against the step.
const WAIT_SAYS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Takes <how> on the lock at <path>. When another process holds it, tells
/// <say> that builds waits while another job <what>, and again each
/// `WAIT_SAYS_EVERY` until it has the lock.
pub fn wait_for(path: &Path, how: libc::c_int, what: &str, say: &dyn Fn(String)) -> Result<File> {
    wait_for_saying_every(path, how, what, say, WAIT_SAYS_EVERY)
}

/// `wait_for`, saying again each <every>. The lock is taken on a thread that
/// blocks on it, and this thread says the words each time <every> passes
/// without the lock.
pub fn wait_for_saying_every(
    path: &Path,
    how: libc::c_int,
    what: &str,
    say: &dyn Fn(String),
    every: std::time::Duration,
) -> Result<File> {
    if let Some(lock) = try_lock_creating(path, how)? {
        return Ok(lock);
    }
    let words = format!("builds waits while another builds job {what}");
    say(words.clone());
    std::thread::scope(|scope| {
        let (taken, taking) = std::sync::mpsc::channel();
        scope.spawn(move || {
            let _ = taken.send(lock_creating(path, how));
        });
        loop {
            match taking.recv_timeout(every) {
                Ok(lock) => return lock,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => say(words.clone()),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    unreachable!("the thread sends before it ends")
                }
            }
        }
    })
}

#[cfg(test)]
#[path = "flock_tests.rs"]
mod tests;
