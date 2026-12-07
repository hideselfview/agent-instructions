//! A wait for a file lock that a signal can end, shared by the queue's wait
//! for its turn (queue.rs, SIGUSR1) and the wait for a host's window lock
//! (window_lock.rs, SIGUSR2). Threads blocked in `flock` report over a
//! channel and write a byte to a pipe for each report, and the waiter sleeps
//! in a kqueue that watches the pipe, the signal and the stop signals (lock.rs `STOP_SIGNALS`), which end every wait of a
//! build. The kqueue counts the signals from `Wake::new` on, so a signal is
//! seen whether or not the waiter is blocked at that moment.

use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use crate::fail;
#[cfg(target_os = "macos")]
use crate::fail::Context;
use crate::fail::Result;
#[cfg(target_os = "macos")]
use crate::kqueue::{Queue, event};

/// What the threads blocked in `flock` and the wait agree on.
pub struct Shared {
    /// The waits whose results are wanted; a thread of another one lets its
    /// ticket go.
    pub current: std::collections::HashSet<u64>,
    /// False once the wait has ended.
    pub open: bool,
}

/// What a thread got: the file it locked, or why it could not.
type Locked = std::io::Result<File>;

/// A wait's kqueue: it holds a signal (counted from `new` on) and the read end
/// of the pipe through which a thread says that it reported.
pub struct Wake {
    #[cfg(target_os = "macos")]
    kqueue: Queue,
    read: libc::c_int,
    write: libc::c_int,
    /// The threads' reports, each sent before its byte in the pipe.
    reports: Sender<(u64, Locked)>,
    reported: Receiver<(u64, Locked)>,
}

/// What `Wake::wait` woke for. Only a report needs reading; the signal alone
/// makes the caller read the order again.
pub struct Woke {
    pub ready: bool,
}

impl Wake {
    /// Off macOS no queue waits: app builds, whose lanes the queue orders,
    /// run only on a Mac.
    #[cfg(not(target_os = "macos"))]
    pub fn new(_signal: libc::c_int) -> Result<Wake> {
        fail!("a wait that a signal can end uses macOS's kqueue, so it runs only on a Mac")
    }

    #[cfg(not(target_os = "macos"))]
    pub fn wait(&self) -> Result<Woke> {
        unreachable!("Wake::new fails off macOS")
    }

    #[cfg(not(target_os = "macos"))]
    pub fn watch_folder(&self, _folder: &std::path::Path) -> Result<std::os::fd::OwnedFd> {
        unreachable!("Wake::new fails off macOS")
    }

    /// Starts a wait for <signal> and the stop signals, counted from now on.
    #[cfg(target_os = "macos")]
    pub fn new(signal: libc::c_int) -> Result<Wake> {
        let mut ends = [0; 2];
        let kqueue =
            Queue::new().context(|| "Builds could not open the lock's event queue".to_string())?;
        if unsafe { libc::pipe(ends.as_mut_ptr()) } < 0 {
            fail!(
                "making a queue to wait in: {}",
                std::io::Error::last_os_error()
            );
        }
        unsafe {
            for end in ends {
                libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            libc::fcntl(ends[0], libc::F_SETFL, libc::O_NONBLOCK);
        }
        let (reports, reported) = std::sync::mpsc::channel();
        let wake = Wake {
            kqueue,
            read: ends[0],
            write: ends[1],
            reports,
            reported,
        };
        let mut changes: Vec<libc::kevent> = std::iter::once(signal)
            .chain(crate::lock::STOP_SIGNALS)
            .map(|signal| {
                event(
                    signal as usize,
                    libc::EVFILT_SIGNAL,
                    libc::EV_ADD | libc::EV_CLEAR,
                    0,
                )
            })
            .collect();
        changes.push(event(
            wake.read as usize,
            libc::EVFILT_READ,
            libc::EV_ADD,
            0,
        ));
        wake.kqueue
            .change(&changes)
            .context(|| "Builds could not register the events for the lock wait".to_string())?;
        Ok(wake)
    }

    /// Starts a thread that waits for the lock on <path> and reports the
    /// result for wait <generation>, unless that is no longer the current one.
    pub fn block_on(
        &self,
        path: PathBuf,
        generation: u64,
        mode: libc::c_int,
        shared: Arc<Mutex<Shared>>,
    ) -> Result<()> {
        let write = self.notifier()?;
        let opened = File::open(&path);
        self.block_on_file(opened, write, generation, mode, shared);
        Ok(())
    }

    /// Starts a thread that waits for the lock on <file>, as `block_on` does.
    fn block_on_file(
        &self,
        opened: std::io::Result<File>,
        write: libc::c_int,
        generation: u64,
        mode: libc::c_int,
        shared: Arc<Mutex<Shared>>,
    ) {
        let reports = self.reports.clone();
        std::thread::spawn(move || {
            let locked = opened.and_then(|file| crate::flock::lock_io(&file, mode).map(|()| file));
            {
                let shared = shared.lock().expect("no panic holding it");
                // A report that is not wanted drops here, with its lock.
                if shared.open && shared.current.contains(&generation) {
                    reports
                        .send((generation, locked))
                        .expect("an open wait receives reports");
                    // SAFETY: <write> is this thread's own descriptor.
                    let sent = unsafe { libc::write(write, [0u8].as_ptr().cast(), 1) };
                    assert_eq!(sent, 1, "an open wait's pipe takes the byte");
                }
            }
            unsafe { libc::close(write) };
        });
    }

    #[cfg(target_os = "macos")]
    /// Starts a thread that waits for the lock on a copy of <file>'s
    /// descriptor, which names the same open file, so the lock is <file>'s.
    pub fn block_on_copy(
        &self,
        file: &File,
        generation: u64,
        mode: libc::c_int,
        shared: Arc<Mutex<Shared>>,
    ) -> Result<()> {
        let write = self.notifier()?;
        self.block_on_file(file.try_clone(), write, generation, mode, shared);
        Ok(())
    }

    /// A descriptor of its own that makes `wait` return once a byte is
    /// written to it, which its holder closes after writing.
    pub fn notifier(&self) -> Result<libc::c_int> {
        // SAFETY: F_DUPFD_CLOEXEC copies the descriptor or fails with -1.
        let write = unsafe { libc::fcntl(self.write, libc::F_DUPFD_CLOEXEC, 0) };
        if write < 0 {
            fail!("starting a wait: {}", std::io::Error::last_os_error());
        }
        Ok(write)
    }

    /// Ends the wait: no thread of it reports from now on, and a report not
    /// read yet is let go.
    pub fn end(&self, shared: &Arc<Mutex<Shared>>) {
        shared.lock().expect("no panic holding it").open = false;
        while self.message().is_some() {}
    }

    /// Blocks until a signal came, a thread reported or a folder from
    /// `watch_folder` changed.
    #[cfg(target_os = "macos")]
    pub fn wait(&self) -> Result<Woke> {
        // Room for every signal the kqueue counts and the pipe.
        let mut events = [event(0, 0, 0, 0); 8];
        let reported = self
            .kqueue
            .wait(&mut events, None)
            .context(|| "Builds could not wait for a lock event".to_string())?;
        for event in reported {
            if event.filter == libc::EVFILT_SIGNAL {
                crate::lock::signal_reported(event.ident as libc::c_int);
            }
        }
        let ready = reported
            .iter()
            .any(|event| event.filter == libc::EVFILT_READ);
        Ok(Woke { ready })
    }

    /// Makes `wait` return when an entry is added, removed or renamed in
    /// <folder>, which exists, for as long as the descriptor returned lives.
    #[cfg(target_os = "macos")]
    pub fn watch_folder(&self, folder: &std::path::Path) -> Result<std::os::fd::OwnedFd> {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(folder.as_os_str().as_bytes())
            .map_err(|_| crate::fail::Fail::Message(format!("{} holds a NUL", folder.display())))?;
        // SAFETY: open returns a new descriptor or -1.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) };
        if fd < 0 {
            fail!(
                "watching {}: {}",
                folder.display(),
                std::io::Error::last_os_error()
            );
        }
        // SAFETY: fd is a descriptor this function just opened.
        let folder_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        self.kqueue
            .change(&[event(
                folder_fd.as_raw_fd() as usize,
                libc::EVFILT_VNODE,
                libc::EV_ADD | libc::EV_CLEAR,
                libc::NOTE_WRITE | libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_LINK,
            )])
            .context(|| format!("watching {}", folder.display()))?;
        Ok(folder_fd)
    }

    /// The next report: the wait it is for and what its thread got.
    pub fn message(&self) -> Option<(u64, Locked)> {
        let mut byte = [0u8];
        let read = unsafe { libc::read(self.read, byte.as_mut_ptr().cast(), 1) };
        (read == 1).then(|| {
            self.reported
                .try_recv()
                .expect("a thread sends its report before its byte")
        })
    }
}

/// Takes <how> on <file>, the file at <path>, once no other process holds a
/// lock that keeps it out, or fails once this process gets a stop signal,
/// saying the build stopped while it waited for the lock (lock.rs
/// `refuse_when_stopped`). A thread blocks in `flock` on a copy of <file>'s
/// descriptor, and the waiter sleeps in a kqueue that counts the stop
/// signals, so a stop signal ends a wait whatever the signal handlers do
/// with a blocked system call.
#[cfg(target_os = "macos")]
pub fn lock_until_stopped(file: &File, how: libc::c_int, path: &std::path::Path) -> Result<()> {
    wait_with(
        &[path.to_path_buf()],
        &format!("the lock on {}", path.display()),
        &|| false,
        |wake, index, shared| wake.block_on_copy(file, index, how, shared),
    )
    .map(|_| ())
}

/// Waits for the exclusive lock on <file>, which exists, and returns the
/// locked file (closed on exec), or None as soon as <stopped> says a takeover
/// stopped this build. A thread blocks in `flock` and reports as `block_on`
/// does, and the waiter sleeps in a kqueue that counts SIGUSR2 and the stop signals
/// from the moment it exists, so a takeover or a stop signal is seen whether
/// it came before or after. A stop signal fails the wait (lock.rs
/// `refuse_when_stopped`), saying the build <waiting_for>.
pub fn wait_for_lock(
    file: &std::path::Path,
    waiting_for: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<File>> {
    wait_for_lock_mode(file, waiting_for, stopped, libc::LOCK_EX)
}

pub fn wait_for_lock_mode(
    file: &std::path::Path,
    waiting_for: &str,
    stopped: &dyn Fn() -> bool,
    mode: libc::c_int,
) -> Result<Option<File>> {
    Ok(
        wait_for_any_lock(&[file.to_path_buf()], waiting_for, stopped, mode)?
            .map(|(_, locked)| locked),
    )
}

/// Waits as `wait_for_lock_mode` does for the first of <files>, which
/// exist, that it locks in <mode>, and returns its index in <files> with
/// the locked file. A thread blocks on each file; once one reports, a lock
/// another thread takes later is let go at once.
pub fn wait_for_any_lock(
    files: &[PathBuf],
    waiting_for: &str,
    stopped: &dyn Fn() -> bool,
    mode: libc::c_int,
) -> Result<Option<(usize, File)>> {
    wait_with(files, waiting_for, stopped, |wake, index, shared| {
        wake.block_on(files[index as usize].clone(), index, mode, shared)
    })
}

/// The wait of `wait_for_any_lock` for the locks on <files>, which
/// <start> blocks on, one thread for each index, with the shared state of the
/// wait.
fn wait_with(
    files: &[PathBuf],
    waiting_for: &str,
    stopped: &dyn Fn() -> bool,
    start: impl Fn(&Wake, u64, Arc<Mutex<Shared>>) -> Result<()>,
) -> Result<Option<(usize, File)>> {
    let wake = Wake::new(libc::SIGUSR2)?;
    // Each file's wait is numbered by its index in <files>.
    let shared = Arc::new(Mutex::new(Shared {
        current: (0..files.len() as u64).collect(),
        open: true,
    }));
    for index in 0..files.len() as u64 {
        start(&wake, index, shared.clone())?;
    }
    let taken = (|| -> Result<Option<(usize, File)>> {
        loop {
            if stopped() {
                return Ok(None);
            }
            crate::lock::refuse_when_stopped(&format!("waited for {waiting_for}"))?;
            if wake.wait()?.ready
                && let Some((index, locked)) = wake.message()
            {
                let index = index as usize;
                return match locked {
                    Ok(locked) => Ok(Some((index, locked))),
                    Err(error) => Err(crate::flock::failed(&files[index], error)),
                };
            }
        }
    })();
    // No thread reports from here on, and a report not read is let go.
    wake.end(&shared);
    taken
}

/// Off macOS no kqueue waits: builds places every job on a Mac.
#[cfg(not(target_os = "macos"))]
pub struct Change;

#[cfg(not(target_os = "macos"))]
impl Change {
    pub fn start(_folder: &std::path::Path) -> Result<Change> {
        fail!("builds reserves cores on a Mac, and this is not one")
    }

    pub fn wait(
        &self,
        _exits: &[i32],
        _waiting_for: &str,
        _stopped: &dyn Fn() -> bool,
        _deadline: Option<std::time::Instant>,
    ) -> Result<bool> {
        unreachable!("Change::start fails off macOS")
    }

    pub fn watch_lock(&self, _path: &std::path::Path, _mode: libc::c_int) -> Result<()> {
        unreachable!("Change::start fails off macOS")
    }

    pub fn watch_folder(&mut self, _folder: &std::path::Path) -> Result<()> {
        unreachable!("Change::start fails off macOS")
    }
}

/// A wait for a folder to change or a process to exit, which a signal ends
/// as it ends the waits above. The watch of the folder starts with
/// `Change::start`, before the caller reads the state the folder records,
/// so a change made after that reading is reported whenever it came. One
/// `Change` serves each wait of a caller that reads the state again after
/// each one: a change made since the last wait is reported at the next.
#[cfg(target_os = "macos")]
pub struct Change {
    wake: Wake,
    /// The folders it watches, `start`'s first.
    _folders: Vec<std::os::fd::OwnedFd>,
    /// The lock files a thread of `watch_lock` blocks on now.
    watched: Arc<Mutex<std::collections::HashSet<PathBuf>>>,
}

#[cfg(target_os = "macos")]
impl Change {
    /// Starts watching <folder>, which exists, for entries added, removed or
    /// renamed in it.
    pub fn start(folder: &std::path::Path) -> Result<Change> {
        let wake = Wake::new(libc::SIGUSR2)?;
        let folder_fd = wake.watch_folder(folder)?;
        Ok(Change {
            wake,
            _folders: vec![folder_fd],
            watched: Arc::default(),
        })
    }

    /// Watches <folder>, which exists, as `start` watches its own, from now
    /// on.
    pub fn watch_folder(&mut self, folder: &std::path::Path) -> Result<()> {
        let fd = self.wake.watch_folder(folder)?;
        self._folders.push(fd);
        Ok(())
    }

    /// Makes `wait` return once no other process holds a lock on <path>, a
    /// lock file, that keeps out <mode>: for a lock that a process holds
    /// whose release changes nothing in the folder. A thread blocks in
    /// `flock` on the file, lets the lock go as soon as it has it, and writes
    /// a byte to the wait's pipe. A path that a thread blocks on already
    /// gets no second one.
    pub fn watch_lock(&self, path: &std::path::Path, mode: libc::c_int) -> Result<()> {
        let path = path.to_path_buf();
        if !self
            .watched
            .lock()
            .expect("no panic holding it")
            .insert(path.clone())
        {
            return Ok(());
        }
        let unwatch = {
            let watched = Arc::clone(&self.watched);
            let path = path.clone();
            move || {
                watched.lock().expect("no panic holding it").remove(&path);
            }
        };
        let write = match self.wake.notifier() {
            Ok(write) => write,
            Err(error) => {
                unwatch();
                return Err(error);
            }
        };
        let opened = match File::open(&path) {
            Ok(opened) => opened,
            Err(error) => {
                unwatch();
                // SAFETY: <write> is this wait's own descriptor.
                unsafe { libc::close(write) };
                fail!("opening {} to wait for its lock: {error}", path.display());
            }
        };
        std::thread::spawn(move || {
            if let Err(error) = crate::flock::lock_io(&opened, mode) {
                crate::output::note(format!(
                    "builds could not wait for the lock on {}, so it reads the record again now: {error}",
                    path.display()
                ));
            }
            drop(opened);
            // Before the byte: the wait that reads the byte may watch the
            // path again.
            unwatch();
            // SAFETY: <write> is this thread's own descriptor.
            let sent = unsafe { libc::write(write, [0u8].as_ptr().cast(), 1) };
            let error = std::io::Error::last_os_error();
            // SAFETY: <write> is this thread's own descriptor.
            unsafe { libc::close(write) };
            // A wait that ended closed its end of the pipe.
            if sent != 1 && error.raw_os_error() != Some(libc::EPIPE) {
                crate::output::note(format!(
                    "builds could not wake the wait for the lock on {}: {error}",
                    path.display()
                ));
            }
        });
        Ok(())
    }

    /// Blocks until the folder changed since `start` or since the last
    /// `wait`, a process of <exits> exits (one that has exited already
    /// counts), a lock that `watch_lock` watches frees, or <deadline> passes,
    /// and returns true; returns false as soon
    /// as <stopped> says a takeover stopped this build. A stop signal fails
    /// the wait (lock.rs `refuse_when_stopped`), saying the build
    /// <waiting_for>.
    pub fn wait(
        &self,
        exits: &[i32],
        waiting_for: &str,
        stopped: &dyn Fn() -> bool,
        deadline: Option<std::time::Instant>,
    ) -> Result<bool> {
        for pid in exits {
            match self.wake.kqueue.watch_exit(*pid) {
                Ok(()) => {}
                // The process is gone: what it held is free to read again.
                Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return Ok(true),
                Err(error) => fail!("watching process {pid} exit: {error}"),
            }
        }
        let mut events = [event(0, 0, 0, 0); 8];
        loop {
            if stopped() {
                return Ok(false);
            }
            crate::lock::refuse_when_stopped(&format!("waited for {waiting_for}"))?;
            let reported = match self.wake.kqueue.wait(&mut events, deadline) {
                Ok(reported) => reported,
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => return Ok(true),
                Err(error) => fail!("Builds could not wait for a change: {error}"),
            };
            let mut changed = false;
            for event in reported {
                match event.filter {
                    libc::EVFILT_SIGNAL => crate::lock::signal_reported(event.ident as libc::c_int),
                    libc::EVFILT_VNODE | libc::EVFILT_PROC => changed = true,
                    libc::EVFILT_READ => {
                        // The pipe reports while a byte is in it, so the
                        // next wait would return at once: read every byte.
                        let mut bytes = [0u8; 64];
                        // SAFETY: the read end is the wake's own descriptor,
                        // which does not block.
                        while unsafe {
                            libc::read(self.wake.read, bytes.as_mut_ptr().cast(), bytes.len())
                        } > 0
                        {}
                        changed = true;
                    }
                    _ => {}
                }
            }
            if changed {
                return Ok(true);
            }
        }
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.read);
            libc::close(self.write);
        }
    }
}
