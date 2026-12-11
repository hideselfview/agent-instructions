//! `builds worker-action -- <command> [<args>...]`: the entrypoint of every
//! NativeLink worker, which runs one action (nativelink_service.rs,
//! action-entry.sh). A Mac worker's action runs through worker_action_macos.rs
//! and a Linux worker's, in a Mac's Linux container or on a cloud box, through
//! worker_action_linux.rs, which say what each does before the command runs.
//! Both then:
//!
//! 1. Hold the action to the cores it asked for (its cpu_count, 1 when it
//!    names none): a jobserver FIFO of the action's own holds one token for
//!    each core but the first, and MAKEFLAGS and CARGO_MAKEFLAGS name it, so
//!    rustc's code generation threads, cargo build scripts and make take a
//!    token for each thread beyond their first. RUST_TEST_THREADS is the same
//!    count. The FIFO is in the action's folder, which the worker deletes with
//!    the action, so a killed action takes its tokens with it. swift-frontend,
//!    clang and ld read no jobserver.
//! 2. Run the command at nice 5, so the other programs on the machine keep
//!    their cores. The person's builds go first only in the scheduler's queue
//!    (Bazel's --remote_execution_priority); a platform property for them
//!    would be part of every action's cache key and split the cache.
//! 3. Append a line for the action to NL_LOGS/actions.log: the worker
//!    (NL_WORKER), its tool and output, the cpu_count it asked for, its wall
//!    time, the CPU time of its processes, the most memory in use they had at
//!    once (`peak_in_use_mb`, for an action that ran a second or more; every
//!    process the action starts counts, as `action_processes` finds them) and
//!    its exit status. action-summary.py sums the logs. A Mac worker's action
//!    also appends the worker process's own CPU to NL_LOGS/worker-cpu.log
//!    (worker_cpu.rs).
//!
//! The worker starts it with no HOME and no store, and it reads no list: it
//! runs before every other start-up step of builds (main.rs).

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;

#[cfg(any(target_os = "linux", test))]
#[path = "worker_action_linux.rs"]
mod linux;
#[cfg(target_os = "macos")]
#[path = "worker_action_macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
#[path = "worker_cpu.rs"]
mod worker_cpu;

#[cfg(target_os = "linux")]
use linux::{memory_of, processes};
#[cfg(target_os = "macos")]
use macos::{memory_of, processes};

/// The command's word after `builds`.
pub const COMMAND: &str = "worker-action";

/// The variable of an action's environment that asks for a simulator device
/// of the type it names.
pub const SIMULATOR_TYPE: &str = "BUILDS_SIMULATOR_TYPE";

/// How often it reads the memory of the command's processes while they run.
const SECOND: Duration = Duration::from_secs(1);

/// The variables of the worker's config (worker.json5.in) that are this
/// program's own, which no command gets.
const OWN_VARIABLES: [&str; 7] = [
    "NL_ACTION_DIR",
    "NL_BUILDS",
    "NL_BUILD_ROOT",
    "NL_CPU_COUNT",
    "NL_LOGS",
    "NL_SIMULATORS",
    "NL_XCODES",
];

/// An action's environment, which holds what the worker's config adds.
pub type Environment = BTreeMap<OsString, OsString>;

/// The value of <name> in <environment>, when it is set to something.
fn value<'a>(environment: &'a Environment, name: &str) -> Result<Option<&'a str>> {
    match environment.get(OsStr::new(name)) {
        Some(value) if !value.is_empty() => match value.to_str() {
            Some(value) => Ok(Some(value)),
            None => fail!("{name} is not UTF-8: {value:?}"),
        },
        _ => Ok(None),
    }
}

/// The value of <name>, which the worker's config sets for every action.
fn required<'a>(environment: &'a Environment, name: &str) -> Result<&'a str> {
    match value(environment, name)? {
        Some(value) => Ok(value),
        None => fail!("{name} is not set: the worker's config sets it"),
    }
}

/// <text> as a whole number of <what>.
fn whole(text: &str, name: &str, what: &str) -> Result<usize> {
    match text.parse() {
        Ok(number) if text.bytes().all(|byte| byte.is_ascii_digit()) => Ok(number),
        _ => fail!("{name} {text} is not a whole number of {what}"),
    }
}

/// What every worker gives an action beside the action's own environment.
struct Worker {
    /// The worker's name, as the log of actions gives it.
    name: String,
    cores: usize,
    action_dir: PathBuf,
    logs: PathBuf,
}

impl Worker {
    fn of(environment: &Environment) -> Result<Worker> {
        // An action that names no cpu_count has an empty or no NL_CPU_COUNT.
        let cores = match value(environment, "NL_CPU_COUNT")? {
            Some(count) => match whole(count, "cpu_count", "cores")? {
                0 => fail!("cpu_count 0 is not a whole number of cores"),
                cores => cores,
            },
            None => 1,
        };
        Ok(Worker {
            name: required(environment, "NL_WORKER")?.to_string(),
            cores,
            action_dir: required(environment, "NL_ACTION_DIR")?.into(),
            logs: required(environment, "NL_LOGS")?.into(),
        })
    }
}

/// What the action log calls <command>: its tool and what it makes.
fn describe(command: &[OsString]) -> (String, String) {
    let words: Vec<String> = command
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let base = |word: &str| word.rsplit('/').next().unwrap_or(word).to_string();
    let mut tool = words.first().map(|word| base(word)).unwrap_or_default();
    let mut args = words.get(1..).unwrap_or_default();
    // For a wrapper, the tool it runs.
    if tool == "process_wrapper"
        && let Some(dashes) = args.iter().position(|word| word == "--")
    {
        tool = args
            .get(dashes + 1)
            .map(|word| base(word))
            .unwrap_or_default();
        args = args.get(dashes + 2..).unwrap_or_default();
    }
    // The first argument that names a params file or an output says what the
    // action makes.
    let what = args
        .iter()
        .find_map(|word| {
            word.strip_prefix('@')
                .or_else(|| word.starts_with("bazel-out/").then_some(word.as_str()))
        })
        .or_else(|| args.first().map(String::as_str))
        .unwrap_or("");
    let what = match what
        .strip_prefix("bazel-out/")
        .and_then(|rest| rest.split_once("/bin/"))
    {
        Some((_, made)) => made,
        None => what,
    };
    let what = what
        .chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .take(200)
        .collect();
    (tool, what)
}

/// The local time now, as `2026-12-10T13:14:54`.
fn now() -> String {
    let epoch = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .expect("the clock reads after 1970")
        .as_secs();
    crate::text::local_second(epoch as i64).replace(' ', "T")
}

/// Appends <line> to the log <name> in the folder <logs>.
fn log(logs: &Path, name: &str, line: &str) -> Result<()> {
    let file = logs.join(name);
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        // One write, so the lines of actions that end at once stay whole.
        .and_then(|mut log| log.write_all(format!("{line}\n").as_bytes()))
        .context(|| format!("writing {}", file.display()))
}

/// The jobserver of an action of <cores> cores: the FIFO in the action's
/// folder, which holds a token for each core but the first until it drops.
struct Jobserver {
    path: PathBuf,
    _fifo: std::fs::File,
}

impl Jobserver {
    fn new(folder: &Path, cores: usize) -> Result<Jobserver> {
        let path = folder.join("jobserver");
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
            .context(|| format!("naming {}", path.display()))?;
        // SAFETY: <c_path> is a NUL-terminated path.
        if unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) } != 0 {
            fail!(
                "could not make {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            );
        }
        // Read and write, so the open waits for no reader.
        let mut fifo = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .context(|| format!("opening {}", path.display()))?;
        fifo.write_all(&vec![b'+'; cores - 1])
            .context(|| format!("writing {}", path.display()))?;
        Ok(Jobserver { path, _fifo: fifo })
    }

    /// Names the jobserver and the count in <environment>.
    fn add_to(&self, environment: &mut Environment, cores: usize) {
        let flags = format!("-j{cores} --jobserver-auth=fifo:{}", self.path.display());
        environment.insert("MAKEFLAGS".into(), flags.clone().into());
        environment.insert("CARGO_MAKEFLAGS".into(), flags.into());
        environment.insert("RUST_TEST_THREADS".into(), cores.to_string().into());
    }
}

impl Drop for Jobserver {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.path) {
            note(format!("could not remove {}: {error}", self.path.display()));
        }
    }
}

/// One process of the machine, with what tells whose action it is.
struct Process {
    pid: i32,
    ppid: i32,
    group: i32,
    /// When it started, in the platform's own unit: a later process with the
    /// same pid started at another time.
    started: u64,
}

/// The largest sum, in KiB, of the memory in use of the action's processes
/// (`action_processes`), read every second until <ended> closes. None when it
/// read none, as for a command that ended within a second, or when it could
/// not read them, which it says. A process that starts and ends between two
/// reads is missed.
fn peak_memory(ended: mpsc::Receiver<()>) -> Option<u64> {
    let mut peak = None;
    let mut found = HashSet::new();
    while ended.recv_timeout(SECOND) == Err(RecvTimeoutError::Timeout) {
        let sum = match action_memory(&mut found) {
            Ok(sum) => sum,
            Err(error) => {
                note(error.text());
                return None;
            }
        };
        if sum > 0 {
            peak = peak.max(Some(sum / 1024));
        }
    }
    peak
}

/// The sum, in bytes, of the memory in use of the action's processes.
fn action_memory(found: &mut HashSet<(i32, u64)>) -> Result<u64> {
    // SAFETY: getpgrp takes nothing and always succeeds.
    let group = unsafe { libc::getpgrp() };
    let me = std::process::id() as i32;
    memory_of(&action_processes(&processes()?, me, group, found))
}

/// The action's processes among <processes>: each one that <me>, the process
/// of process group <group>, started, and each one those started. A process is
/// the action's when its parent is <me> or one of the action's, when it is in
/// <group> or in the group of one of the action's, or when it is in <found>,
/// what earlier reads found, which this one adds to. Neither parents nor
/// groups are enough: Bazel's test-setup.sh puts the test in a group of its
/// own (`set -m`), and a process whose parent exits gets another parent.
fn action_processes(
    processes: &[Process],
    me: i32,
    group: i32,
    found: &mut HashSet<(i32, u64)>,
) -> Vec<i32> {
    let mut groups = HashSet::from([group]);
    let mut members = HashSet::new();
    loop {
        let before = members.len();
        for process in processes.iter().filter(|process| process.pid != me) {
            if process.ppid == me
                || members.contains(&process.ppid)
                || groups.contains(&process.group)
                || found.contains(&(process.pid, process.started))
            {
                members.insert(process.pid);
                found.insert((process.pid, process.started));
                // 0 and -1 name no group.
                if process.group > 0 {
                    groups.insert(process.group);
                }
            }
        }
        if members.len() == before {
            return members.into_iter().collect();
        }
    }
}

/// The CPU time of the processes this one has waited for, in seconds.
fn children_cpu() -> f64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: <usage> is the struct getrusage writes.
    let read = unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) };
    assert_eq!(read, 0, "getrusage reads this process's children");
    // SAFETY: getrusage wrote it.
    let usage = unsafe { usage.assume_init() };
    let seconds = |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1e6;
    seconds(usage.ru_utime) + seconds(usage.ru_stime)
}

/// What running the command took.
struct Ran {
    status: u8,
    wall: Duration,
    cpu: f64,
    peak_kib: Option<u64>,
}

/// Runs <command> at nice 5 with <environment> alone.
fn run_command(command: &[OsString], environment: &Environment) -> Result<Ran> {
    let (ending, ended) = mpsc::channel();
    let sampler = std::thread::spawn(move || peak_memory(ended));
    let cpu_before = children_cpu();
    let started = Instant::now();
    let status = Command::new("/usr/bin/nice")
        .args(["-n", "5"])
        .args(command)
        .env_clear()
        .envs(environment)
        .status()
        .context(|| "running /usr/bin/nice".to_string());
    let wall = started.elapsed();
    let cpu = children_cpu() - cpu_before;
    drop(ending);
    let peak_kib = sampler.join().expect("the sampler does not panic");
    let status = status?;
    let status = match status.code() {
        Some(code) => code as u8,
        None => 128 + status.signal().unwrap_or(0) as u8,
    };
    Ok(Ran {
        status,
        wall,
        cpu,
        peak_kib,
    })
}

/// Runs <command> as <worker>'s action, held to its cores, in <environment>
/// without the worker's own variables.
fn run_held(worker: &Worker, mut environment: Environment, command: &[OsString]) -> Result<Ran> {
    let jobserver = Jobserver::new(&worker.action_dir, worker.cores)?;
    jobserver.add_to(&mut environment, worker.cores);
    for name in OWN_VARIABLES {
        environment.remove(OsStr::new(name));
    }
    run_command(command, &environment)
}

/// Appends the line of <command>, which <worker> ran and which exited with
/// <status>, to the log of actions.
fn record(worker: &Worker, command: &[OsString], ran: &Ran, status: u8) -> Result<()> {
    let (tool, what) = describe(command);
    log(
        &worker.logs,
        "actions.log",
        &format!(
            "end={} worker={} tool={tool} what={what} cpu_count={} wall_s={:.3} cpu_s={:.3} peak_in_use_mb={} status={status}",
            now(),
            worker.name,
            worker.cores,
            ran.wall.as_secs_f64(),
            ran.cpu,
            ran.peak_kib
                .map_or_else(|| "-".to_string(), |kib| (kib / 1024).to_string()),
        ),
    )
}

/// The command that <args>, what follows `worker-action`, give after `--`.
fn command_in(args: &[OsString]) -> Result<&[OsString]> {
    match args {
        [dashes, command @ ..] if dashes == "--" && !command.is_empty() => Ok(command),
        _ => fail!("{}", crate::command::Command::WorkerAction.usage_text()),
    }
}

/// The exit status of an action that <acted>, with what it said when it
/// failed, naming the worker of <environment>.
fn answer(acted: Result<u8>, environment: &Environment) -> u8 {
    match acted {
        Ok(status) => status,
        Err(error) => {
            let on = match environment.get(OsStr::new("NL_WORKER")) {
                Some(name) => format!(" on {}", name.to_string_lossy()),
                None => String::new(),
            };
            note(format!("builds {COMMAND}{on}: {}", error.text()));
            1
        }
    }
}

/// `builds worker-action -- <command> [<args>...]`, with <args> what follows
/// `worker-action`: runs the action and returns its exit status.
#[cfg(target_os = "macos")]
pub fn run(args: &[OsString], system: Result<crate::system::System>) -> u8 {
    let environment: Environment = std::env::vars_os().collect();
    let acted =
        command_in(args).and_then(|command| macos::start(environment.clone(), system, command));
    answer(acted, &environment)
}

/// As on macOS (above).
#[cfg(target_os = "linux")]
pub fn run(args: &[OsString]) -> u8 {
    let environment: Environment = std::env::vars_os().collect();
    let acted = command_in(args).and_then(|command| linux::start(environment.clone(), command));
    answer(acted, &environment)
}

#[cfg(test)]
#[path = "worker_action_tests.rs"]
mod tests;
