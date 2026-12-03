//! Stops and continues the processes of one job that builds placed on a host
//! (reservations.rs, a person's job that takes the cores of other jobs). A job's
//! processes are those whose environment carries its reservation's id
//! (`job_memory::VARIABLE`) and every process below them, so a simulator
//! device or an app under test that launchd started, which descends from
//! neither, keeps running. This Mac signals its own jobs here, and a host runs
//! `builds __job-signal`, which signals its jobs.

use std::sync::Arc;

use crate::fail;
use crate::fail::Result;
use crate::host::{Host, Ssh};
use crate::places::Places;
use crate::procs::{self, Processes};

/// The command line word that makes builds signal a job's processes
/// (`cmd_signal`).
pub const COMMAND: &str = "__job-signal";

/// What a job's processes are told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Stop,
    Continue,
}

impl Action {
    pub fn word(self) -> &'static str {
        match self {
            Action::Stop => "stop",
            Action::Continue => "continue",
        }
    }

    fn parse(word: &str) -> Result<Action> {
        match word {
            "stop" => Ok(Action::Stop),
            "continue" => Ok(Action::Continue),
            _ => fail!("{COMMAND} takes stop or continue, not {word:?}"),
        }
    }

    fn signal(self) -> libc::c_int {
        match self {
            Action::Stop => libc::SIGSTOP,
            Action::Continue => libc::SIGCONT,
        }
    }
}

/// Where the processes of a job stop and continue: the host the job runs on.
pub trait Stopper: Send + Sync {
    /// Tells the processes of job <id> on the host what <action> says. A
    /// stop reaches the processes the job started while it signalled too.
    fn signal(&self, id: &str, action: Action) -> Result<()>;
}

/// The pids of job <id>'s processes on this host: the ones whose environment
/// carries the id, and everything below them, except this process.
fn pids_of(id: &str) -> Result<Vec<i32>> {
    let processes = Processes::read()?;
    // SAFETY: getuid reads this process's user and cannot fail.
    let me = unsafe { libc::getuid() };
    let own = std::process::id() as i32;
    let carriers: Vec<i32> = processes
        .list
        .iter()
        .filter(|process| process.uid == me)
        .filter(|process| {
            procs::environment(process.pid)
                .and_then(|environment| crate::job_memory::job_id(&environment))
                .is_some_and(|job| job == id)
        })
        .map(|process| process.pid)
        .collect();
    Ok(processes
        .with_descendants(carriers.into_iter())
        .into_iter()
        .filter(|pid| *pid != own)
        .collect())
}

/// Sends <action>'s signal to the processes of job <id> on this host. A stop
/// lists them again until a listing has none it has not stopped, since a
/// process that ran while the first listing was read may have started more.
pub fn send(id: &str, action: Action) -> Result<()> {
    let mut signalled: std::collections::HashSet<i32> = std::collections::HashSet::new();
    // A job starts processes only as fast as it runs them, so a few rounds
    // reach each one the stops left.
    for _ in 0..8 {
        let fresh: Vec<i32> = pids_of(id)?
            .into_iter()
            .filter(|pid| signalled.insert(*pid))
            .collect();
        if fresh.is_empty() {
            return Ok(());
        }
        for pid in fresh {
            // SAFETY: kill sends a signal; a process that ended since the
            // listing makes it fail with ESRCH, which needs no word.
            let sent = unsafe { libc::kill(pid, action.signal()) };
            if sent != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    fail!("sending {} to process {pid}: {error}", action.word());
                }
            }
        }
        if action == Action::Continue {
            return Ok(());
        }
    }
    fail!("job {id} kept starting processes while builds stopped it")
}

/// `builds __job-signal stop|continue <id>`: signals job <id>'s processes on
/// this host.
pub fn cmd_signal(action: &str, id: &str) -> Result<()> {
    send(id, Action::parse(action)?)
}

/// A host that signals its jobs through `builds __job-signal`: this Mac
/// directly, any other over ssh.
pub struct Over {
    places: Places,
    ssh: Ssh,
    host: Host,
}

impl Over {
    pub fn on(places: &Places, ssh: &Ssh, host: &Host) -> Arc<dyn Stopper> {
        Arc::new(Over {
            places: places.clone(),
            ssh: ssh.clone(),
            host: host.clone(),
        })
    }
}

impl Stopper for Over {
    fn signal(&self, id: &str, action: Action) -> Result<()> {
        if self.host.target.is_none() {
            return send(id, action);
        }
        let doing = format!(
            "telling job {id} on {} to {}",
            crate::host::place(&self.host.name),
            action.word()
        );
        let words = format!("{COMMAND} {} {id}", action.word());
        match crate::host_setup::ask_builds_there(
            &self.places,
            &self.ssh,
            &self.host,
            &words,
            &doing,
        )? {
            Ok(_) => Ok(()),
            Err(error) => fail!("{error}"),
        }
    }
}

/// A stand-in host for tests that records the signals it is asked to send.
#[cfg(test)]
#[derive(Default)]
pub struct Recording {
    sent: std::sync::Mutex<Vec<(String, Action)>>,
    changed: std::sync::Condvar,
    /// Whether a stop fails.
    pub fails: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl Recording {
    /// A host that records the signals it is asked to send.
    pub fn standing_by() -> Arc<dyn Stopper> {
        Arc::new(Recording::default())
    }

    /// The signals sent so far, in order.
    pub fn sent(&self) -> Vec<(String, Action)> {
        self.sent
            .lock()
            .expect("no test panicked holding it")
            .clone()
    }

    /// Waits until <action> has gone to job <id>; false when it has not
    /// within ten seconds.
    pub fn wait_for(&self, id: &str, action: Action) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut sent = self.sent.lock().expect("no test panicked holding it");
        while !sent.iter().any(|(job, what)| job == id && *what == action) {
            let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return false;
            };
            sent = self
                .changed
                .wait_timeout(sent, left)
                .expect("no test panicked holding it")
                .0;
        }
        true
    }
}

#[cfg(test)]
impl Stopper for Recording {
    fn signal(&self, id: &str, action: Action) -> Result<()> {
        if action == Action::Stop && self.fails.load(std::sync::atomic::Ordering::SeqCst) {
            fail!("the host does not answer");
        }
        self.sent
            .lock()
            .expect("no test panicked holding it")
            .push((id.to_string(), action));
        self.changed.notify_all();
        Ok(())
    }
}

#[cfg(test)]
#[path = "job_signal_tests.rs"]
mod tests;
