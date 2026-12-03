//! What an app build step costs, measured on the host that runs it.
//!
//! `builds __measure FILE -- COMMAND...` runs COMMAND with this process's
//! standard streams, working folder and environment, and when it ends writes
//! FILE with the step's `Measures` as one line of JSON and exits with the
//! command's status. app_build.rs wraps every step's command in it, so the
//! measure runs where the step runs: on this Mac for a step here, on the host
//! for a step there (`RemoteApp::with_programs_measured`), and the step's caller reads FILE
//! afterwards.
//!
//! The CPU time is what the command's own process tree used (the kernel's
//! count of every descendant the tree waited for) plus what the build daemons
//! used while the command ran. The compiles of Rust's sccache and of Xcode
//! run in daemons outside the command's tree: the `sccache` server runs
//! rustc, and `XCBBuildService` runs swift-frontend and clang. A daemon's
//! count includes the children it reaped (`cpu_of`), which a poll of the
//! daemon at the start and at each sample of the run reads. The daemons are
//! shared by every step that runs on the host at once, so a step's share is
//! the daemon's whole use while it ran, which counts a concurrent step's
//! compiles too.
//!
//! The peak memory is the largest sum of physical memory that the command's
//! processes (the command and its descendants) and the daemons with their
//! descendants had at one sample, taken every `INTERVAL`.

use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::fail;
use crate::fail::{Context, Result};
use crate::procs::{self, Processes};

/// The command line word that makes builds measure a command
/// (`run_measured`).
pub const COMMAND: &str = "__measure";

/// How often the measure reads the host's processes.
const INTERVAL: Duration = Duration::from_secs(1);

/// The programs whose processes run compiles for any step on the host.
const DAEMONS: [&str; 2] = ["sccache", "XCBBuildService"];

/// What a step cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measures {
    /// User and system CPU time of the step's processes and the daemons that
    /// ran its compiles.
    pub cpu_ms: u64,
    /// The most resident memory those processes had at once.
    pub peak_kib: u64,
}

impl Measures {
    /// The measures the file <text> holds, which `write` made.
    pub fn parse(text: &str) -> Result<Measures> {
        serde_json::from_str(text.trim())
            .context(|| format!("reading the measures of a step from {text:?}"))
    }
}

/// The pids of <roots> and of every process below them in <procs>.
pub fn with_descendants(procs: &Processes, roots: impl Iterator<Item = i32>) -> HashSet<i32> {
    let mut found: HashSet<i32> = HashSet::new();
    let mut pending: Vec<i32> = roots.collect();
    while let Some(pid) = pending.pop() {
        if found.insert(pid) {
            pending.extend(procs.children(pid).map(|child| child.pid));
        }
    }
    found
}

/// What the measure has read of one run.
#[derive(Default)]
struct Tally {
    peak_kib: u64,
    /// For each daemon process seen, its CPU time when first seen (zero for a
    /// process that began after the run did) and when last seen.
    daemons: HashMap<i32, (Duration, Duration)>,
    started: bool,
}

/// What the measure reads of a process: its physical memory in bytes, and its
/// CPU time with the children it waited for.
struct Readers<'a> {
    memory: &'a dyn Fn(i32) -> Option<u64>,
    cpu: &'a dyn Fn(i32) -> Option<Duration>,
}

impl Tally {
    /// Counts the processes of <procs>, a listing taken now: the memory of
    /// the command's tree (<root> and its descendants, none before the
    /// command starts) and of the daemons, and the daemons' CPU time.
    fn observe(&mut self, procs: &Processes, root: Option<i32>, read: &Readers) {
        let tree = with_descendants(procs, root.into_iter());
        let daemons: Vec<i32> = procs
            .list
            .iter()
            .filter(|proc| DAEMONS.contains(&proc.name.as_str()) && !tree.contains(&proc.pid))
            .map(|proc| proc.pid)
            .collect();
        let mut counted = tree;
        counted.extend(with_descendants(procs, daemons.iter().copied()));
        // A process that ended since the listing has no memory to read.
        let resident: u64 = counted.iter().filter_map(|pid| (read.memory)(*pid)).sum();
        self.peak_kib = self.peak_kib.max(resident / 1024);
        // A daemon that ended since the listing has no CPU time to read; its
        // last reading stands.
        for (pid, now) in daemons
            .into_iter()
            .filter_map(|pid| (read.cpu)(pid).map(|now| (pid, now)))
        {
            let seen = self
                .daemons
                .entry(pid)
                .or_insert((if self.started { Duration::ZERO } else { now }, now));
            seen.1 = now.max(seen.1);
        }
        self.started = true;
    }

    /// The CPU time the daemons used since the first observation.
    fn daemon_cpu(&self) -> Duration {
        self.daemons
            .values()
            .map(|(first, last)| last.saturating_sub(*first))
            .sum()
    }
}

/// The CPU time of every child this process has waited for, and the largest
/// resident memory of one of them, in KiB.
fn children_usage() -> (Duration, u64) {
    let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
    // SAFETY: the call fills the struct it is given.
    unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) };
    let part = |time: libc::timeval| {
        Duration::new(time.tv_sec.max(0) as u64, time.tv_usec.max(0) as u32 * 1000)
    };
    // macOS counts ru_maxrss in bytes, Linux in KiB.
    let largest = usage.ru_maxrss.max(0) as u64;
    let kib = if cfg!(target_os = "macos") {
        largest / 1024
    } else {
        largest
    };
    (part(usage.ru_utime) + part(usage.ru_stime), kib)
}

/// <command> run under `builds __measure`, which writes the command's
/// measures to <file>, where <builds> is the `builds` program of the host the
/// command runs on. The measure starts the command in the working folder it
/// has, and finds a program by its name as the command's own start would.
pub fn measured(builds: &str, file: &str, command: &[String]) -> Vec<String> {
    [builds, COMMAND, file, "--"]
        .into_iter()
        .map(str::to_string)
        .chain(command.iter().cloned())
        .collect()
}

/// What a command that runs here runs under: <builds>'s `__measure`, which
/// writes the command's measures to <file>, with the <variables> (`NAME`,
/// value) in its environment and the command's.
pub struct Under<'a> {
    pub builds: &'a std::path::Path,
    pub file: &'a MeasureFile,
    pub variables: &'a [(&'static str, String)],
}

/// A file on this Mac for the measures of one command that runs here:
/// `measured` names it, and `read` reads what the command left. The file is
/// deleted when the value is dropped.
pub struct MeasureFile(std::path::PathBuf);

impl MeasureFile {
    /// A file of no name that another command uses, in the run's temporary
    /// folder.
    pub fn new() -> MeasureFile {
        MeasureFile(std::env::temp_dir().join(format!(
            "step-measures-{}-{}",
            std::process::id(),
            crate::job_claim::now_nanos()
        )))
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }

    /// What the command measured, or None when it left no file: the measure
    /// writes it as the command ends, so a command that did not start or that
    /// a SIGKILL ended leaves none.
    pub fn read(&self) -> Result<Option<Measures>> {
        match std::fs::read_to_string(&self.0) {
            Ok(text) => Measures::parse(&text).map(Some),
            Err(error) if crate::fail::gone(&error) => Ok(None),
            Err(error) => Err(error).context(|| format!("reading {}", self.0.display())),
        }
    }
}

impl Drop for MeasureFile {
    fn drop(&mut self) {
        // The file may not exist (`read`), and nothing waits on its removal.
        std::fs::remove_file(&self.0).ok();
        std::fs::remove_file(self.0.with_extension("part")).ok();
    }
}

/// Runs <command> to its end, reading the processes of the host every
/// `INTERVAL`, and returns its exit status with what it cost.
pub fn run_measured(command: &[String]) -> Result<(i32, Measures)> {
    let Some((program, args)) = command.split_first() else {
        fail!("{COMMAND} takes a command to run");
    };
    let tally = Arc::new(Mutex::new(Tally::default()));
    let sample = {
        let tally = tally.clone();
        move |root: Option<i32>| {
            let read = Readers {
                memory: &|pid| procs::usage(pid).map(|(_, bytes)| bytes),
                cpu: &|pid| procs::tree_cpu(pid).map(Duration::from_secs_f64),
            };
            match Processes::read() {
                Ok(procs) => tally
                    .lock()
                    .expect("no thread panicked holding it")
                    .observe(&procs, root, &read),
                Err(error) => crate::output::note(format!(
                    "builds could not measure a step: {}",
                    error.text()
                )),
            }
        }
    };
    // The daemons' CPU time when the command starts is the baseline.
    sample(None);
    let mut child = Command::new(program)
        .args(args)
        .spawn()
        .context(|| format!("running {program}"))?;
    let root = child.id() as i32;
    CHILD.store(root, Ordering::SeqCst);
    let (ended, over) = channel::<()>();
    let sampler = {
        let sample = sample.clone();
        std::thread::spawn(move || {
            while over.recv_timeout(INTERVAL) == Err(RecvTimeoutError::Timeout) {
                sample(Some(root));
            }
        })
    };
    let status = child.wait();
    CHILD.store(0, Ordering::SeqCst);
    drop(ended);
    sampler.join().expect("the sampler does not panic");
    // The processes that outlast the command, the daemons among them, are
    // counted as the command ended.
    sample(Some(root));
    let status = status.context(|| format!("waiting for {program}"))?;
    let (tree_cpu, largest_kib) = children_usage();
    let tally = tally.lock().expect("no thread panicked holding it");
    Ok((
        crate::fail::exit_code(status),
        Measures {
            cpu_ms: (tree_cpu + tally.daemon_cpu()).as_millis() as u64,
            peak_kib: tally.peak_kib.max(largest_kib),
        },
    ))
}

/// The pid of the command, which a signal to the measure passes on to.
static CHILD: AtomicI32 = AtomicI32::new(0);

extern "C" fn pass_on(signal: libc::c_int) {
    let child = CHILD.load(Ordering::SeqCst);
    if child > 0 {
        // SAFETY: kill is async-signal-safe.
        unsafe { libc::kill(child, signal) };
    }
}

/// Makes a stop signal to the measure reach the command and leaves the
/// measure alive to write what the command cost. The command has the default
/// handlers again once it starts.
fn pass_stop_signals_on() {
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the handler only calls async-signal-safe functions.
        unsafe { libc::signal(signal, pass_on as *const () as usize) };
    }
}

/// `builds __measure FILE -- COMMAND...`: returns the command's exit status.
pub fn cmd_measure(args: &[String]) -> Result<i32> {
    let [file, dashes, command @ ..] = args else {
        fail!("{COMMAND} takes FILE, --, and the command to run");
    };
    if dashes != "--" {
        fail!("{COMMAND} takes FILE, --, and the command to run");
    }
    pass_stop_signals_on();
    let (code, measures) = run_measured(command)?;
    write(std::path::Path::new(file), &measures)?;
    Ok(code)
}

/// Writes <measures> to <file> whole, through a file it then renames, so a
/// reader never sees half of it.
fn write(file: &std::path::Path, measures: &Measures) -> Result<()> {
    let part = file.with_extension("part");
    let what = || format!("writing {}", file.display());
    let text = serde_json::to_string(measures).context(what)?;
    std::fs::write(&part, format!("{text}\n")).context(what)?;
    std::fs::rename(&part, file).context(what)
}

#[cfg(test)]
#[path = "step_measure_tests.rs"]
mod tests;
