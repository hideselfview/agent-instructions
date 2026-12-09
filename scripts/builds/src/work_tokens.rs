//! The tokens that a builds command whose work takes no token of its own
//! holds for the cores that work keeps busy: the cleanup (cleanup.rs), whose
//! disk walks run on its own threads and whose deletes run in `rm`, and a
//! `builds checks run` (checks_run.rs), whose lines run formatters and static
//! checks such as `cargo machete`.
//!
//! While the work runs, a thread of the command joins the host's token pool
//! as a job of its own, which started when the work did, and once a second
//! (`step_meter::EVERY`) reads the CPU time of the work (`TreeMeter`): the
//! time of the command's own threads and every process below it, less the
//! time of each process that joined the pool as a job of its own, such as a
//! `builds cargo` run, and of the processes below that, which hold that
//! job's tokens. It gives the
//! time to the keeper that the hold of an app build's step uses
//! (step_tokens.rs), which holds a token of the job for each core the work
//! kept busy over the last `step_tokens::WINDOW`, as requests the pool grants
//! in the job's turn, so the pool's count of tokens out follows the cores the
//! work uses.
//!
//! The work starts at once and never waits for the pool or a token: when it
//! starts is not the pool's to say. When the work ends, the hold gives its
//! tokens back and the job leaves the pool.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

use crate::fail;
use crate::fail::Result;
use crate::procs::Processes;
use crate::step_meter::Reader;

/// The CPU milliseconds a command's work has used so far.
pub type Cpu = Box<dyn FnMut() -> Result<u64> + Send>;

/// A process a tree's time counts, by its pid and start.
type Key = (i32, i64);

/// A counted process as the last look saw it: its parent, and the CPU
/// seconds it and the children it waited for had used.
#[derive(Clone, Copy, Debug)]
struct Seen {
    ppid: i32,
    cpu: f64,
}

/// The CPU time of the processes of some trees: their roots, which change
/// from look to look, and every process below them.
#[derive(Default)]
struct TreeTime {
    seen: HashMap<Key, Seen>,
    /// The CPU seconds of counted processes that ended and passed their time
    /// to no counted process.
    kept: f64,
}

impl TreeTime {
    /// Reads the trees of <roots> in <processes>, and returns the CPU
    /// seconds their processes have used so far: each one's own and that of
    /// the children it waited for. A process that ended counts what the last
    /// look read of it, unless its parent, or the parent of each ended
    /// parent in turn, still counts and so took its time.
    fn look(&mut self, processes: &Processes, reader: &dyn Reader, roots: &[i32]) -> f64 {
        let mut now: HashMap<Key, Seen> = HashMap::new();
        for pid in processes.descendants_parents_first(roots.iter().copied()) {
            // A process with no usage ended since the listing: the next look
            // finds it gone.
            if let (Some(process), Some(usage)) = (processes.get(pid), reader.usage(pid)) {
                now.insert(
                    (pid, process.started),
                    Seen {
                        ppid: process.ppid,
                        cpu: usage.own_cpu + usage.children_cpu,
                    },
                );
            }
        }
        let counted: HashSet<i32> = now.keys().map(|(pid, _)| *pid).collect();
        let runs = |(pid, started): &Key| {
            processes
                .get(*pid)
                .is_some_and(|process| process.started == *started)
        };
        let ended: HashMap<i32, i32> = self
            .seen
            .iter()
            .filter(|(key, _)| !now.contains_key(key) && !runs(key))
            .map(|((pid, _), seen)| (*pid, seen.ppid))
            .collect();
        let passed_on = |mut parent: i32| loop {
            if counted.contains(&parent) {
                return true;
            }
            match ended.get(&parent) {
                Some(&up) => parent = up,
                None => return false,
            }
        };
        for (key, gone) in &self.seen {
            // A process that still runs outside the trees passes its time to
            // no one.
            if now.contains_key(key) || (!runs(key) && passed_on(gone.ppid)) {
                continue;
            }
            self.kept += gone.cpu;
        }
        self.seen = now;
        self.kept + self.seen.values().map(|seen| seen.cpu).sum::<f64>()
    }
}

/// The CPU time of a command's work: the time of the command's whole tree,
/// less that of each tree in it whose root joined the pool as a job of its
/// own.
pub struct TreeMeter {
    root: i32,
    all: TreeTime,
    jobs: TreeTime,
}

impl TreeMeter {
    /// The meter of the command whose process is <root>.
    pub fn new(root: i32) -> TreeMeter {
        TreeMeter {
            root,
            all: TreeTime::default(),
            jobs: TreeTime::default(),
        }
    }

    /// Reads the processes once, and returns the CPU milliseconds the work
    /// has used so far: the time of the root's tree, less that of each tree
    /// below the root whose root is among <jobs>, the processes that joined
    /// the pool as jobs of their own and hold that job's tokens. A job's
    /// process that ends passes its time to its parent in the root's tree,
    /// and its tree counts what the last look read of it, so the work gains
    /// what the job used after that look. Fails when the root's CPU time
    /// does not read.
    pub fn look(&mut self, reader: &dyn Reader, jobs: &HashSet<i32>) -> Result<u64> {
        let processes = reader.processes()?;
        if reader.usage(self.root).is_none() {
            fail!("the CPU time of process {} does not read", self.root);
        }
        let below = processes.descendants_parents_first(std::iter::once(self.root));
        // The topmost jobs, since a job's tree holds the jobs below it.
        let job_roots: Vec<i32> = below
            .iter()
            .copied()
            .filter(|pid| *pid != self.root && jobs.contains(pid))
            .filter(|pid| {
                !processes
                    .ancestry(*pid)
                    .iter()
                    .skip(1)
                    .take_while(|process| process.pid != self.root)
                    .any(|process| jobs.contains(&process.pid))
            })
            .collect();
        let all = self.all.look(&processes, reader, &[self.root]);
        let in_jobs = self.jobs.look(&processes, reader, &job_roots);
        Ok(((all - in_jobs).max(0.0) * 1000.0).round() as u64)
    }
}

/// The CPU time of the work of this process, which holds tokens of the pool
/// whose folder is <pool>.
pub fn this_process(pool: PathBuf) -> Cpu {
    let mut meter = TreeMeter::new(std::process::id() as i32);
    Box::new(move || {
        let jobs = crate::token_pool_job::joined_pids(&pool)?;
        meter.look(&crate::step_meter::Here, &jobs)
    })
}

/// The hold of a running command's tokens, from `start` to `finish`.
pub struct Hold {
    /// Dropped when the work ends.
    stop: mpsc::Sender<()>,
    thread: std::thread::JoinHandle<Vec<String>>,
}

impl Hold {
    /// Starts holding tokens of the pool whose folder is <pool>
    /// (`Places::token_pool`), as the job <what> that started at
    /// <started_ms>, for the cores that <cpu> says the work keeps busy.
    /// Returns at once.
    pub fn start(pool: PathBuf, started_ms: i64, what: String, cpu: Cpu) -> Hold {
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::spawn(move || hold(&pool, started_ms, &what, cpu, &stopped));
        Hold { stop, thread }
    }

    /// Gives back every token the hold holds and leaves the pool, and
    /// returns why the hold held fewer tokens than the work's cores, if it
    /// did. Waits at most for the join, which gives up once no pool has
    /// answered for `token_pool_service::AWAY_LIMIT`.
    pub fn finish(self) -> Vec<String> {
        // The hold's thread waits on the channel between its looks, and
        // stops once no sender is left.
        drop(self.stop);
        match self.thread.join() {
            Ok(why) => why,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
}

/// The hold's thread: joins the pool, then gives the keeper the work's CPU
/// time at each look until <stopped> says the work ended.
fn hold(
    pool: &Path,
    started_ms: i64,
    what: &str,
    mut cpu: Cpu,
    stopped: &mpsc::Receiver<()>,
) -> Vec<String> {
    let socket = crate::token_pool::socket(pool);
    if !socket.exists() {
        return vec![format!(
            "no token pool runs on this host ({} is missing), so {what} held no tokens",
            socket.display()
        )];
    }
    let job = match crate::token_pool_job::Joined::join(pool, started_ms, what) {
        Ok(job) => job,
        Err(error) => {
            return vec![format!(
                "{what} could not join the token pool, so it held no tokens: {}",
                error.text()
            )];
        }
    };
    let Some(mut keeper) =
        crate::step_tokens::Keeper::of_fifo(job.fifo(), crate::procs::cores() as u32)
    else {
        return vec![format!(
            "no token pool listens beside {}, so {what} held no tokens",
            job.fifo().display()
        )];
    };
    let mut why = Vec::new();
    loop {
        match cpu() {
            Ok(cpu_ms) => keeper.look(Instant::now(), cpu_ms),
            Err(error) => {
                why.push(format!(
                    "the CPU time of {what} did not read, so it held no more tokens: {}",
                    error.text()
                ));
                break;
            }
        }
        match stopped.recv_timeout(crate::step_meter::EVERY) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let (_, missed) = keeper.finish(Instant::now());
    why.extend(missed);
    why
}

#[cfg(test)]
#[path = "work_tokens_tests.rs"]
mod tests;
