//! What one step of an app build uses, measured on the host it runs on by the
//! `builds programs hold` that runs the step (programs.rs): the CPU time and
//! the most physical memory (footprint) of every process the step starts, and
//! the footprint of each warm simulator device and Gradle daemon the step
//! uses, before the step and at most while it runs.
//!
//! The hold reads every process once a second (`EVERY`). The step's processes
//! are the hold's own tree, and the processes of this user that launchd or
//! sccache's server started for the step, with everything below them: those
//! whose environment carries the step's reservation (`reservations::ID_VARIABLE`), such as
//! the compiles the server runs for the step's sccache clients, and those
//! that run a program from the step's checkout, such as a Mac app under test
//! and its test runner. The simulator device the step leases (`BUILDS_SIMULATOR`)
//! is its `launchd_sim` and everything below it, the iOS app under test
//! included; launchd starts it, so it is outside the step's tree. A step that
//! uses Gradle (`GRADLE_VARIABLE`) uses the Gradle and Kotlin daemons of
//! builds, those whose environment carries a reservation of any job, since a
//! daemon serves the steps after the one that started it.
//!
//! The step's figures cover all of these at once. Its CPU time is what each
//! process used while the hold watched: a process that ran before the step
//! counts from the hold's first look at it, and one the step started counts
//! whole. The kernel adds an ended process's CPU time to its parent's once
//! the parent waits for it, so a process that ends under a parent the step
//! counts passes its time to the parent. A parent that ends between the same
//! two looks passes that time on to its own parent, as cargo does with the
//! compiler it waited for last. A process that ends under any other parent,
//! such as launchd, keeps what the last look read. The hold counts
//! its own CPU time and memory in neither figure, only what its children
//! used.
//!
//! The figures also split the CPU time into the intervals of about
//! `SAMPLE_EVERY` that the meter's looks fell in (`CpuSample`), which show
//! the step's peaks that its whole CPU time hides.
//!
//! At each look the meter also gives the step's CPU time so far to the
//! keeper of the tokens the step's work outside the tokens uses
//! (step_tokens.rs), when the step's job has a pool, and the figures end with
//! the token time the job held (`TokenTime`).
//!
//! When the step ends, the hold prints one line (`MARKER`, then the figures
//! as JSON), which the app build reads from the step's output
//! (app_build_step_usage.rs).

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::fail::{Context, Result};
use crate::procs::{Process, Processes};

/// How often the hold reads the processes.
pub const EVERY: Duration = Duration::from_secs(1);

/// How long each interval of the CPU time lasts at least (`CpuSample`).
pub const SAMPLE_EVERY: Duration = Duration::from_secs(5);

/// The words that start the line of a step's figures.
pub const MARKER: &str = "builds step usage: ";

/// The variable that tells a step's hold that the step uses the Gradle
/// daemons of builds; its value is `1`.
pub const GRADLE_VARIABLE: &str = "BUILDS_USES_GRADLE";

/// The names in a Gradle or Kotlin daemon's arguments.
pub const DAEMON_WORDS: [&str; 2] = ["GradleDaemon", "KotlinCompileDaemon"];

/// The memory of a warm thing during one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarmMemory {
    /// Its memory when the step began; None when it did not run then.
    pub idle_bytes: Option<u64>,
    /// The most memory it had at once while the step ran.
    pub peak_bytes: u64,
}

/// The CPU time the measured processes used in one interval of a meter's
/// run, which ends at the first look `SAMPLE_EVERY` or more after the
/// interval before it, or at the meter's last look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuSample {
    /// When the interval ended, in milliseconds since the meter began.
    pub at_ms: u64,
    pub cpu_ms: u64,
}

impl CpuSample {
    /// The interval in the columns of <row> from <at> on: its end and its CPU
    /// time.
    pub fn from_row(row: &rusqlite::Row, at: usize) -> rusqlite::Result<CpuSample> {
        Ok(CpuSample {
            at_ms: row.get::<_, i64>(at)? as u64,
            cpu_ms: row.get::<_, i64>(at + 1)? as u64,
        })
    }
}

/// What a step used, as its hold measured it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Measured {
    pub cpu_ms: u64,
    /// The CPU time of each interval of the run, in order, which add up to
    /// `cpu_ms`.
    pub cpu: Vec<CpuSample>,
    /// The most memory the step's processes, its warm things' included, had
    /// at once.
    pub peak_bytes: u64,
    /// The simulator device's memory; None for a step that leased none.
    pub simulator: Option<WarmMemory>,
    /// The Gradle daemons' memory; None for a step that does not use them.
    pub gradle: Option<WarmMemory>,
    /// The token time the step's job held while the step ran; None for a
    /// step whose job has no pool.
    pub tokens: Option<crate::step_tokens::TokenTime>,
}

impl Measured {
    /// The line the hold prints.
    pub fn line(&self) -> String {
        crate::text::marked_line(MARKER, self)
    }

    /// The figures <line> carries, None for a line without `MARKER`, and an
    /// error for one whose figures do not read.
    pub fn in_line(line: &str) -> Option<std::result::Result<Measured, String>> {
        let (_, json) = line.split_once(MARKER)?;
        Some(crate::text::read_marked(json, line, "the step's figures"))
    }
}

/// Which processes are a step's: those of its user that carry its reservation
/// or run a program from its checkout.
#[derive(Clone, Debug)]
pub struct StepId {
    /// The user whose processes the step's are.
    pub uid: u32,
    /// The step's reservation id (`reservations::ID_VARIABLE`).
    pub reservation: String,
    /// The step's checkout, as given and with its links resolved.
    pub checkout: Vec<PathBuf>,
}

impl StepId {
    /// The step with <reservation> in <checkout>, run by this user. Fails
    /// when the checkout's links do not resolve.
    pub fn new(reservation: String, checkout: &Path) -> Result<StepId> {
        let real = std::fs::canonicalize(checkout)
            .context(|| format!("resolving {}", checkout.display()))?;
        let mut paths = vec![checkout.to_path_buf()];
        if real != checkout {
            paths.push(real);
        }
        Ok(StepId {
            // SAFETY: getuid reads this process's user and cannot fail.
            uid: unsafe { libc::getuid() },
            reservation,
            checkout: paths,
        })
    }

    /// Whether a process of the user whose environment carries <reservation>
    /// (None when it reads none) and whose arguments are <args> is the step's.
    fn owns(&self, reservation: Option<&std::ffi::OsStr>, args: &[String]) -> bool {
        reservation.is_some_and(|id| id.to_string_lossy() == self.reservation)
            || args.first().is_some_and(|program| {
                self.checkout
                    .iter()
                    .any(|top| Path::new(program).starts_with(top))
            })
    }

    /// The pids of the step's processes now, apart from builds' own, and why
    /// each process of the user whose arguments did not read is not among
    /// them: each process that carries the step's reservation or runs a
    /// program from its checkout, and everything below them, parents first.
    /// The step's hold is not among them, since the hold is a builds process.
    pub fn processes(&self, reader: &dyn Reader) -> Result<(Vec<i32>, Vec<String>)> {
        let processes = reader.processes()?;
        let mut roots = Vec::new();
        let mut unread = Vec::new();
        for process in &processes.list {
            if process.uid != self.uid {
                continue;
            }
            match reader.args(process.pid) {
                Ok(Some(args)) => {
                    let environment = reader.environment(process.pid);
                    let reservation = environment.as_deref().and_then(|environment| {
                        crate::procs::environment_value(
                            environment,
                            crate::reservations::ID_VARIABLE,
                        )
                    });
                    if self.owns(reservation, &args) {
                        roots.push(process.pid);
                    }
                }
                Ok(None) => {}
                Err(why) => unread.push(why),
            }
        }
        let pids = processes
            .descendants_parents_first(roots.into_iter())
            .into_iter()
            .filter(|pid| processes.get(*pid).is_some_and(|p| p.name != "builds"))
            .collect();
        Ok((pids, unread))
    }
}

/// What a step's hold watches.
#[derive(Clone, Debug)]
pub struct Watch {
    /// The hold's pid, the root of the step's tree.
    pub root: i32,
    pub step: StepId,
    /// The id of the simulator device the step leased.
    pub simulator: Option<String>,
    pub gradle: bool,
    /// When the step began, seconds since 1970.
    pub since: i64,
}

impl Watch {
    /// What the hold <root> that runs a step in <checkout> watches, from its
    /// environment: None when the environment names no reservation, since only
    /// a step of a job is measured. Fails when a variable it reads is not
    /// text, or the checkout's links do not resolve.
    pub fn of_step(root: i32, checkout: &Path, since: i64) -> Result<Option<Watch>> {
        let text = |name: &str| -> Result<Option<String>> {
            match std::env::var_os(name) {
                None => Ok(None),
                Some(value) => match value.into_string() {
                    Ok(text) => Ok(Some(text)),
                    Err(value) => crate::fail!("{name} is not text: {value:?}"),
                },
            }
        };
        let Some(reservation) = text(crate::reservations::ID_VARIABLE)? else {
            return Ok(None);
        };
        // A step that leases no simulator device has no such variable.
        let simulator = text(crate::simulator::VARIABLE)?;
        Ok(Some(Watch {
            root,
            step: StepId::new(reservation, checkout)?,
            simulator,
            gradle: text(GRADLE_VARIABLE)?.as_deref() == Some("1"),
            since,
        }))
    }
}

/// What the meter reads of the host's processes.
pub trait Reader {
    fn processes(&self) -> Result<Processes>;
    /// The CPU seconds <pid> used itself, those of the children it waited
    /// for, and its footprint in bytes; None when it has ended.
    fn usage(&self, pid: i32) -> Option<Usage>;
    /// The arguments of <pid>: None when it can be no process of builds
    /// (procs.rs `live_args`), and an error that names it when it runs as
    /// this user and its arguments do not read, such as in the middle of an
    /// exec, which the next look reads again.
    fn args(&self, pid: i32) -> std::result::Result<Option<Vec<String>>, String>;
    fn environment(&self, pid: i32) -> Option<Vec<OsString>>;
}

/// One process's usage, as `Reader::usage` reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Usage {
    pub own_cpu: f64,
    pub children_cpu: f64,
    pub footprint: u64,
}

/// This host's processes.
pub struct Here;

impl Reader for Here {
    fn processes(&self) -> Result<Processes> {
        Processes::read()
    }

    fn usage(&self, pid: i32) -> Option<Usage> {
        let (own_cpu, footprint) = crate::procs::usage(pid)?;
        let tree = crate::procs::tree_cpu(pid)?;
        Some(Usage {
            own_cpu,
            children_cpu: (tree - own_cpu).max(0.0),
            footprint,
        })
    }

    fn args(&self, pid: i32) -> std::result::Result<Option<Vec<String>>, String> {
        crate::procs::live_args_now(pid)
    }

    fn environment(&self, pid: i32) -> Option<Vec<OsString>> {
        crate::procs::environment(pid)
    }
}

/// Which figures a process launchd started counts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Step,
    Simulator,
    Gradle,
    Outside,
}

/// A process a meter counts, by its pid and start.
pub type Key = (i32, i64);

/// The CPU time of a counted process: what it had when the meter first
/// counted it, and at the last look, both its own and its waited children's.
#[derive(Clone, Copy, Debug)]
pub struct Tracked {
    pub ppid: i32,
    pub base: f64,
    pub last: f64,
}

/// The CPU seconds that the processes a meter counted at its last look
/// (<before>) used and that no process it counts now (<now>) holds: each
/// that stopped counting, as one that ended or runs outside the counted
/// ones now, used what the last look read of it since it was first counted,
/// unless it ended and its parent, or the parent of each ended parent in
/// turn, still counts and so took its time when it waited for it.
/// <processes> are the processes now.
pub fn left_uncounted(
    before: &HashMap<Key, Tracked>,
    now: &HashMap<Key, Tracked>,
    processes: &Processes,
) -> f64 {
    let present: HashSet<i32> = now.keys().map(|(pid, _)| *pid).collect();
    let runs = |(pid, started): &Key| {
        processes
            .get(*pid)
            .is_some_and(|process| process.started == *started)
    };
    let ended: HashMap<i32, i32> = before
        .iter()
        .filter(|(key, _)| !now.contains_key(key) && !runs(key))
        .map(|((pid, _), seen)| (*pid, seen.ppid))
        .collect();
    let passed_on = |mut parent: i32| loop {
        if present.contains(&parent) {
            return true;
        }
        match ended.get(&parent) {
            Some(&up) => parent = up,
            None => return false,
        }
    };
    before
        .iter()
        // A process that still runs outside the counted ones, such as one
        // whose parent ended under launchd, passes its time to no one.
        .filter(|(key, gone)| !now.contains_key(key) && (runs(key) || !passed_on(gone.ppid)))
        .map(|(_, gone)| gone.last - gone.base)
        .sum()
}

/// The figures of one step so far.
pub struct Meter {
    watch: Watch,
    kinds: HashMap<Key, Kind>,
    tracked: HashMap<Key, Tracked>,
    /// The CPU seconds of counted processes that ended under a parent the
    /// meter does not count.
    kept: f64,
    peak: u64,
    /// The memory of the simulator device and of the Gradle daemons, each
    /// None when the step does not use it.
    simulator: Option<WarmMemory>,
    gradle: Option<WarmMemory>,
    looked: bool,
    /// Why the meter could not tell where each process whose arguments did
    /// not read counts, by the process, until a later look reads them.
    unread: HashMap<Key, String>,
    /// The CPU time of each interval that `mark` ended.
    cpu: Vec<CpuSample>,
}

impl Meter {
    pub fn new(watch: Watch) -> Meter {
        let unseen = WarmMemory {
            idle_bytes: None,
            peak_bytes: 0,
        };
        Meter {
            simulator: watch.simulator.is_some().then_some(unseen),
            gradle: watch.gradle.then_some(unseen),
            watch,
            kinds: HashMap::new(),
            tracked: HashMap::new(),
            kept: 0.0,
            peak: 0,
            looked: false,
            unread: HashMap::new(),
            cpu: Vec::new(),
        }
    }

    /// Ends an interval of the CPU time at <at_ms> milliseconds since the
    /// meter began: what the processes used since the interval before it.
    pub fn mark(&mut self, at_ms: u64) {
        let before: u64 = self.cpu.iter().map(|sample| sample.cpu_ms).sum();
        self.cpu.push(CpuSample {
            at_ms,
            cpu_ms: self.cpu_ms().saturating_sub(before),
        });
    }

    /// Which figures <process>, one of this user's processes that may run
    /// for the step outside its tree, counts in; an error when it still runs
    /// and its arguments do not read.
    fn kind_of(&self, process: &Process, reader: &dyn Reader) -> std::result::Result<Kind, String> {
        // A process that ended since the listing counts in nothing more.
        let Some(args) = reader.args(process.pid)? else {
            return Ok(Kind::Outside);
        };
        let names = |word: &str| args.iter().any(|arg| arg.contains(word));
        if process.name == "launchd_sim" {
            return Ok(match &self.watch.simulator {
                Some(id) if names(id) => Kind::Simulator,
                _ => Kind::Outside,
            });
        }
        // The kernel hides the environment of Apple's own programs, which
        // carry no reservation then.
        let environment = reader.environment(process.pid);
        let reservation = environment.as_deref().and_then(|environment| {
            crate::procs::environment_value(environment, crate::reservations::ID_VARIABLE)
        });
        if self.watch.gradle && DAEMON_WORDS.iter().any(|word| names(word)) && reservation.is_some()
        {
            return Ok(Kind::Gradle);
        }
        Ok(if self.watch.step.owns(reservation, &args) {
            Kind::Step
        } else {
            Kind::Outside
        })
    }

    /// Reads the processes once and adds what they show to the figures.
    pub fn look(&mut self, reader: &dyn Reader) -> Result<()> {
        let processes = reader.processes()?;
        // The roots of the step's own processes, of the device's and of the
        // Gradle daemons'.
        let mut roots: [Vec<i32>; 3] = [vec![self.watch.root], Vec::new(), Vec::new()];
        // sccache's server, which launchd or systemd runs, starts the
        // compiles that each job's sccache client asks of it, with the
        // client's environment. A compile that a client starts itself is in
        // its job's tree already, and counts once however many roots reach it.
        let compiled_for_a_client = |ppid: i32| {
            processes
                .get(ppid)
                .is_some_and(|parent| parent.name == "sccache")
        };
        for process in &processes.list {
            let candidate = process.ppid == 1
                || compiled_for_a_client(process.ppid)
                || (self.watch.gradle && process.name == "java")
                || process.name == "launchd_sim";
            if process.uid != self.watch.step.uid || process.pid == self.watch.root || !candidate {
                continue;
            }
            let key = (process.pid, process.started);
            let kind = match self.kinds.get(&key) {
                Some(kind) => *kind,
                None => match self.kind_of(process, reader) {
                    Ok(kind) => {
                        self.unread.remove(&key);
                        self.kinds.insert(key, kind);
                        kind
                    }
                    // The next look reads it again.
                    Err(why) => {
                        self.unread.insert(key, why);
                        continue;
                    }
                },
            };
            match kind {
                Kind::Step => roots[0].push(process.pid),
                Kind::Simulator => roots[1].push(process.pid),
                Kind::Gradle => roots[2].push(process.pid),
                Kind::Outside => {}
            }
        }
        let groups: Vec<Vec<i32>> = roots
            .into_iter()
            .map(|group| processes.descendants_parents_first(group.into_iter()))
            .collect();
        let counted: HashSet<i32> = groups.iter().flatten().copied().collect();
        let mut usage: HashMap<i32, Usage> = HashMap::new();
        for pid in &counted {
            if let Some(read) = reader.usage(*pid) {
                usage.insert(*pid, read);
            }
        }
        // A process with no usage ended since the listing and holds no
        // memory; the hold's own memory is not the step's.
        let footprint = |pid: &i32| -> u64 {
            match usage.get(pid) {
                Some(read) if *pid != self.watch.root => read.footprint,
                _ => 0,
            }
        };
        self.peak = self.peak.max(counted.iter().map(footprint).sum());
        let first = !self.looked;
        for (warm, group) in [&mut self.simulator, &mut self.gradle]
            .into_iter()
            .zip(&groups[1..])
        {
            // A warm thing the step does not use has no figures.
            let Some(warm) = warm else { continue };
            let held: u64 = group.iter().map(footprint).sum();
            if first && !group.is_empty() {
                warm.idle_bytes = Some(held);
            }
            warm.peak_bytes = warm.peak_bytes.max(held);
        }
        let mut now: HashMap<Key, Tracked> = HashMap::new();
        for pid in &counted {
            // A process with no usage ended since the listing: the next
            // look finds it gone.
            let (Some(process), Some(read)) = (processes.get(*pid), usage.get(pid)) else {
                continue;
            };
            let cpu = if *pid == self.watch.root {
                read.children_cpu
            } else {
                read.own_cpu + read.children_cpu
            };
            let key = (process.pid, process.started);
            let base = match self.tracked.get(&key) {
                Some(seen) => seen.base,
                None if process.started < self.watch.since => cpu,
                None => 0.0,
            };
            now.insert(
                key,
                Tracked {
                    ppid: process.ppid,
                    base,
                    last: cpu,
                },
            );
        }
        self.kept += left_uncounted(&self.tracked, &now, &processes);
        self.tracked = now;
        self.looked = true;
        Ok(())
    }

    /// Why the figures may leave out a process: for each process whose
    /// arguments did not read at any look while it ran, the error.
    pub fn unread(&self) -> Vec<&str> {
        let mut said: Vec<&str> = self.unread.values().map(String::as_str).collect();
        said.sort_unstable();
        said
    }

    /// The CPU time of the step's processes so far.
    pub fn cpu_ms(&self) -> u64 {
        let live: f64 = self
            .tracked
            .values()
            .map(|seen| seen.last - seen.base)
            .sum();
        ((self.kept + live).max(0.0) * 1000.0).round() as u64
    }

    /// The figures so far, with the intervals that `mark` ended and the
    /// job's token time <tokens>.
    pub fn measured(&self, tokens: Option<crate::step_tokens::TokenTime>) -> Measured {
        Measured {
            cpu_ms: self.cpu_ms(),
            cpu: self.cpu.clone(),
            peak_bytes: self.peak,
            simulator: self.simulator,
            gradle: self.gradle,
            tokens,
        }
    }
}

/// A meter that looks once each `EVERY` on a thread of its own until
/// `finish`.
pub struct Running {
    stop: mpsc::Sender<()>,
    thread: std::thread::JoinHandle<Result<Measured>>,
}

/// Starts a meter of <watch> on this host's processes, which gives each
/// look to <keeper>, when the step's job has a pool.
pub fn start(watch: Watch, mut keeper: Option<crate::step_tokens::Keeper>) -> Result<Running> {
    let (stop, stopped) = mpsc::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("step meter".to_string())
        .spawn(move || {
            let mut meter = Meter::new(watch);
            let began = std::time::Instant::now();
            let since = |at: std::time::Instant| at.duration_since(began).as_millis() as u64;
            let mut marked = began;
            loop {
                meter.look(&Here)?;
                let now = std::time::Instant::now();
                if let Some(keeper) = keeper.as_mut() {
                    keeper.look(now, meter.cpu_ms());
                }
                if now.duration_since(marked) >= SAMPLE_EVERY {
                    meter.mark(since(now));
                    marked = now;
                }
                match stopped.recv_timeout(EVERY) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            // The last look comes after the step's root ended and the hold
            // waited for it, so the root's time is in the hold's.
            meter.look(&Here)?;
            let now = std::time::Instant::now();
            meter.mark(since(now));
            for why in meter.unread() {
                crate::output::note(format!("the step's figures may leave out a process: {why}"));
            }
            let tokens = keeper.map(|keeper| {
                let (tokens, missed) = keeper.finish(now);
                for why in missed {
                    crate::output::note(format!("the step's token figures may be short: {why}"));
                }
                tokens
            });
            Ok(meter.measured(tokens))
        })
        .context(|| "starting the step's meter".to_string())?;
    Ok(Running { stop, thread })
}

impl Running {
    /// Looks once more and gives the figures; call it once the step's root
    /// has ended and been waited for.
    pub fn finish(self) -> Result<Measured> {
        // A send fails only when the thread has ended, and then the join
        // gives its error.
        let _ = self.stop.send(());
        match self.thread.join() {
            Ok(measured) => measured,
            Err(_) => crate::fail!("the step's meter panicked"),
        }
    }
}

#[cfg(test)]
#[path = "step_meter_tests.rs"]
mod tests;
