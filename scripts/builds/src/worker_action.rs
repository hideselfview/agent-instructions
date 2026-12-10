//! `builds worker-action -- <command> [<args>...]`: the entrypoint of every
//! NativeLink worker, which runs one action (nativelink_service.rs,
//! action-entry.sh).
//!
//! 1. Gives the action the Xcode that Bazel's local runner would give it. A
//!    remote action carries XCODE_VERSION_OVERRIDE, APPLE_SDK_PLATFORM and
//!    APPLE_SDK_VERSION_OVERRIDE but no DEVELOPER_DIR or SDKROOT, and the
//!    worker's environment is not part of the action's cache key, so every
//!    worker must set both the same way for every action, or a wrong result
//!    enters the shared cache. DEVELOPER_DIR is the installed Xcode whose
//!    build (or, with no build, version) XCODE_VERSION_OVERRIDE names, else
//!    the one xcode-select names; SDKROOT is that Xcode's SDK for the
//!    platform and version. When the action names an Xcode or SDK that is
//!    not installed, the action fails here instead of running against
//!    another one.
//! 2. Waits while the Mac's memory pressure is above normal, checking every
//!    second, so a Mac that is short of memory finishes the actions it runs
//!    instead of compressing and swapping for more of them.
//! 3. Holds the action to the cores it asked for (its cpu_count, 1 when it
//!    names none): a jobserver FIFO of the action's own holds one token for
//!    each core but the first, and MAKEFLAGS and CARGO_MAKEFLAGS name it, so
//!    rustc's code generation threads, cargo build scripts and make take a
//!    token for each thread beyond their first. RUST_TEST_THREADS is the same
//!    count. The FIFO is in the action's folder, which the worker deletes with
//!    the action, so a killed action takes its tokens with it. swift-frontend,
//!    clang and ld read no jobserver.
//! 4. For an action whose environment names a simulator device type
//!    (`SIMULATOR_TYPE`), leases one of the devices builds keeps booted on
//!    this Mac (simulator_lock.rs), booted and of that type (simulator.rs
//!    `ready`), and gives the command its id as `BUILDS_SIMULATOR`. Before
//!    the command runs and when it ends, it ends the device's apps and
//!    uninstalls those that are not Apple's (`end_apps`), so no action sees
//!    the apps of one the worker killed, and then lets the lease go. A failed
//!    cleanup fails the action, naming the device.
//! 5. Runs the command at nice 5, so the sessions on the Mac keep their
//!    cores. The person's builds go first only in the scheduler's queue
//!    (Bazel's --remote_execution_priority); a platform property for them
//!    would be part of every action's cache key and split the cache.
//! 6. Appends a line for the action to NL_LOGS/actions.log: its tool and
//!    output, the cpu_count it asked for, the memory pressure at its start and
//!    how long it waited, its wall time, the CPU time of its processes, its
//!    peak memory footprint (for an action that ran a second or more) and its
//!    exit status. action-summary.py sums the log.
//!
//! The worker starts it with no HOME and no store, and it reads no list: it
//! runs before every other start-up step of builds (main.rs).

use std::collections::BTreeMap;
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
use crate::host_memory::Pressure;
use crate::output::note;
use crate::places::Places;
use crate::simulator_lock::{Lease, LeaseFor};
use crate::system::System;

/// The command's word after `builds`.
pub const COMMAND: &str = "worker-action";

/// The variable of an action's environment that asks for a simulator device
/// of the type it names.
pub const SIMULATOR_TYPE: &str = "BUILDS_SIMULATOR_TYPE";

/// How often it reads the memory pressure while it waits, and the memory of
/// the command's processes while they run.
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

/// What the worker gives the action beside the action's own environment.
struct Worker {
    /// One line per installed Xcode, `BUILD VERSION DEVELOPER_DIR`, the one
    /// xcode-select names first.
    xcodes: String,
    cores: usize,
    action_dir: PathBuf,
    logs: PathBuf,
    /// The simulator devices builds keeps booted here: `builds-1` and on.
    simulators: usize,
}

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
            xcodes: required(environment, "NL_XCODES")?.to_string(),
            cores,
            action_dir: required(environment, "NL_ACTION_DIR")?.into(),
            logs: required(environment, "NL_LOGS")?.into(),
            simulators: whole(
                required(environment, "NL_SIMULATORS")?,
                "NL_SIMULATORS",
                "devices",
            )?,
        })
    }
}

/// 27.2 and 27.2.0 name the same Xcode.
fn three_part(version: &str) -> String {
    let mut version = version.to_string();
    while version.split('.').count() < 3 {
        version.push_str(".0");
    }
    version
}

/// The Developer folder of the Xcode in <xcodes> that <wanted>, an
/// XCODE_VERSION_OVERRIDE such as `27.2.0.27B52`, names: by its build, or,
/// with no build, by its version. With nothing wanted, the first, which
/// xcode-select names.
fn developer_dir(xcodes: &str, wanted: Option<&str>) -> Result<String> {
    let installed = xcodes
        .lines()
        .map(|line| match line.splitn(3, ' ').collect::<Vec<_>>()[..] {
            [build, version, dir] if !dir.is_empty() => Ok((build, version, dir)),
            _ => fail!("NL_XCODES has a line that is not BUILD VERSION DEVELOPER_DIR: {line:?}"),
        })
        .collect::<Result<Vec<_>>>()?;
    let mut installed = installed.into_iter();
    let found = match wanted {
        None => installed.next(),
        // Bazel writes VERSION or VERSION.BUILD, and a build has a letter.
        Some(wanted) => match wanted
            .rsplit('.')
            .next()
            .filter(|last| last.bytes().any(|byte| byte.is_ascii_alphabetic()))
        {
            Some(build) => installed.find(|(installed, _, _)| *installed == build),
            None => installed.find(|(_, version, _)| three_part(version) == three_part(wanted)),
        },
    };
    match (found, wanted) {
        (Some((_, _, dir)), _) => Ok(dir.to_string()),
        (None, Some(wanted)) => {
            fail!("no installed Xcode matches XCODE_VERSION_OVERRIDE={wanted}")
        }
        (None, None) => fail!("NL_XCODES names no Xcode: {xcodes:?}"),
    }
}

/// Sets DEVELOPER_DIR and SDKROOT in <environment> where the action names
/// none, and returns the Developer folder.
fn add_xcode(environment: &mut Environment, xcodes: &str) -> Result<String> {
    let dir = match value(environment, "DEVELOPER_DIR")? {
        Some(dir) => dir.to_string(),
        None => {
            let dir = developer_dir(xcodes, value(environment, "XCODE_VERSION_OVERRIDE")?)?;
            environment.insert("DEVELOPER_DIR".into(), dir.clone().into());
            dir
        }
    };
    if value(environment, "SDKROOT")?.is_none()
        && let Some(platform) = value(environment, "APPLE_SDK_PLATFORM")?
    {
        // Bazel names no version for a platform's default SDK.
        let version = value(environment, "APPLE_SDK_VERSION_OVERRIDE")?.unwrap_or_default();
        let sdk =
            format!("{dir}/Platforms/{platform}.platform/Developer/SDKs/{platform}{version}.sdk");
        if !Path::new(&sdk).is_dir() {
            fail!("no SDK at {sdk}");
        }
        environment.insert("SDKROOT".into(), sdk.into());
    }
    Ok(dir)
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

/// Waits while <pressure>, read once <every> so often, reads above normal.
/// Returns the level it read first and how long it waited.
fn wait_for_memory(
    pressure: &dyn Fn() -> Result<Pressure>,
    every: Duration,
    logs: &Path,
    action: &str,
) -> Result<(Pressure, Duration)> {
    let first = pressure()?;
    let mut level = first;
    let started = Instant::now();
    if level == Pressure::Normal {
        return Ok((first, Duration::ZERO));
    }
    log(
        logs,
        "pressure.log",
        &format!(
            "{} waiting: memory pressure {}, {action}",
            now(),
            level as u8
        ),
    )?;
    while level != Pressure::Normal {
        std::thread::sleep(every);
        level = pressure()?;
    }
    let waited = started.elapsed();
    log(
        logs,
        "pressure.log",
        &format!("{} waited {}s: {action}", now(), waited.as_secs()),
    )?;
    Ok((first, waited))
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

/// Leases one of this Mac's devices `builds-1` to `builds-<count>`, waiting
/// while others lease them all, which only `builds simulator run` does: the
/// scheduler runs no more actions at once than the worker has devices.
fn lease(places: &Places, count: usize) -> Result<Lease> {
    if count == 0 {
        fail!("this worker keeps no simulator devices (`builds host simulators`)");
    }
    let what = "a Bazel test action";
    let devices: Vec<String> = (1..=count).map(crate::simulator::device_name).collect();
    let mut change = None;
    let mut said = false;
    loop {
        let mut holder = String::new();
        for device in &devices {
            match crate::simulator_lock::try_take(
                places,
                crate::host::LOCAL,
                device,
                what,
                LeaseFor::Run,
            )? {
                Ok(lease) => return Ok(lease),
                Err(by) => holder = by,
            }
        }
        if !said {
            note(format!(
                "waiting for a simulator device, which {holder} leases"
            ));
            said = true;
        }
        let change = match &change {
            Some(change) => change,
            None => {
                let file = places.app_simulator_lock_file(crate::host::LOCAL, &devices[0]);
                let folder = file.parent().expect("a lock file has a folder");
                change.insert(crate::lock_wake::Change::start(folder)?)
            }
        };
        for device in &devices {
            let file = places.app_simulator_lock_file(crate::host::LOCAL, device);
            change.watch_lock(&file, libc::LOCK_EX)?;
        }
        change.wait(&[], what, None)?;
    }
}

/// The device an action runs in, leased until this drops.
struct Simulator<'a> {
    places: &'a Places,
    system: &'a System,
    developer_dir: String,
    lease: Lease,
    udid: String,
}

/// Runs <script> on this Mac for the simulator, with the action's Xcode and
/// the home folder, which the worker gives no action.
fn script_runner<'a>(
    places: &'a Places,
    system: &'a System,
    developer_dir: &'a str,
) -> impl FnMut(&str, &str) -> Result<String> + 'a {
    move |script: &str, what: &str| {
        let mut command = system.sh(script);
        command
            .env("HOME", &places.home)
            .env("DEVELOPER_DIR", developer_dir);
        crate::host::output_of(command, what).map_err(crate::fail::Fail::Message)
    }
}

impl<'a> Simulator<'a> {
    /// Leases a booted device of <device_type>, with the Xcode in
    /// <developer_dir>.
    fn lease(
        places: &'a Places,
        system: &'a System,
        developer_dir: String,
        count: usize,
        device_type: &str,
    ) -> Result<Simulator<'a>> {
        let lease = lease(places, count)?;
        let log = crate::simulator_log::Log::new(places, crate::host::LOCAL, "a Bazel test action");
        let ready = crate::simulator::ready(
            &mut script_runner(places, system, &developer_dir),
            &log,
            &crate::simulator::BuildsRoot::here(&places.root),
            &lease.device(),
            device_type,
        )?;
        let udid = match ready {
            Ok(udid) => udid,
            Err(unusable) => fail!(
                "this Mac cannot run the simulator, since {}: `builds host setup local` fixes it",
                unusable.words()
            ),
        };
        let simulator = Simulator {
            places,
            system,
            developer_dir,
            lease,
            udid,
        };
        // An action the worker killed ended none of its apps.
        simulator.end_apps()?;
        Ok(simulator)
    }

    /// Ends the device's apps and uninstalls those that are not Apple's.
    fn end_apps(&self) -> Result<()> {
        let device = self.lease.device();
        crate::simulator::end_apps(
            &mut script_runner(self.places, self.system, &self.developer_dir),
            &device,
            &self.udid,
        )
        .context(|| {
            format!(
                "could not end and uninstall the apps in the simulator device {device} ({})",
                self.udid
            )
        })
    }
}

/// The largest sum, in KiB, of the physical footprints of the processes of
/// this process's group but itself, read every second until <ended> closes.
/// None when it read none, as for a command that ended within a second, or
/// when it could not list the group, which it says. A process that starts and
/// ends between two reads is missed.
fn peak_footprint(ended: mpsc::Receiver<()>) -> Option<u64> {
    let mut peak = None;
    while ended.recv_timeout(SECOND) == Err(RecvTimeoutError::Timeout) {
        let sum = match group_footprint() {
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

/// The processes of this process's group, itself among them.
#[cfg(target_os = "macos")]
fn group_processes() -> Result<Vec<i32>> {
    // `PROC_PGRP_ONLY` of <sys/proc_info.h>.
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0 as libc::pid_t; 4096];
    // SAFETY: <pids> is writable for the size given.
    let size = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            libc::getpgrp() as u32,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as libc::c_int,
        )
    };
    // The group holds this process, so an empty list is a failure too.
    if size <= 0 {
        fail!(
            "could not list the action's processes: {}",
            std::io::Error::last_os_error()
        );
    }
    let count = size as usize / std::mem::size_of::<libc::pid_t>();
    Ok(pids[..count].to_vec())
}

/// Linux runs no worker.
#[cfg(not(target_os = "macos"))]
fn group_processes() -> Result<Vec<i32>> {
    fail!("builds lists a process group's processes only on a Mac")
}

/// The sum, in bytes, of the physical footprints of the processes of this
/// process's group but itself.
fn group_footprint() -> Result<u64> {
    let me = std::process::id() as i32;
    let mut sum = 0;
    for pid in group_processes()? {
        if pid == 0 || pid == me {
            continue;
        }
        match crate::procs::usage(pid) {
            Some((_, footprint)) => sum += footprint,
            None => {
                let error = std::io::Error::last_os_error();
                // A process that has ended has no footprint.
                if error.raw_os_error() != Some(libc::ESRCH) {
                    note(format!(
                        "could not read the memory of process {pid}: {error}"
                    ));
                }
            }
        }
    }
    Ok(sum)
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
    let sampler = std::thread::spawn(move || peak_footprint(ended));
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

/// Runs the action <command> in <environment>, the action's own with what the
/// worker's config adds, and returns the command's exit status. <pressure>
/// reads the Mac's memory pressure.
fn act(
    places: &Places,
    system: &System,
    mut environment: Environment,
    command: &[OsString],
    pressure: &dyn Fn() -> Result<Pressure>,
) -> Result<u8> {
    let worker = Worker::of(&environment)?;
    let developer_dir = add_xcode(&mut environment, &worker.xcodes)?;
    let (tool, what) = describe(command);
    let (level, waited) = wait_for_memory(
        pressure,
        SECOND,
        &worker.logs,
        &format!("tool={tool} what={what}"),
    )?;
    let jobserver = Jobserver::new(&worker.action_dir, worker.cores)?;
    jobserver.add_to(&mut environment, worker.cores);
    for name in OWN_VARIABLES {
        environment.remove(OsStr::new(name));
    }
    let simulator = match value(&environment, SIMULATOR_TYPE)? {
        Some(device_type) => Some(Simulator::lease(
            places,
            system,
            developer_dir,
            worker.simulators,
            device_type,
        )?),
        None => None,
    };
    if let Some(simulator) = &simulator {
        environment.insert(
            crate::simulator::VARIABLE.into(),
            simulator.udid.clone().into(),
        );
    }
    let ran = run_command(command, &environment);
    // The device is cleaned up however the command went.
    // The lease goes once the device is clean again.
    let cleaned = simulator.map_or(Ok(()), |simulator| simulator.end_apps());
    let ran = match ran {
        Ok(ran) => ran,
        Err(error) => {
            if let Err(cleanup) = cleaned {
                note(cleanup.text());
            }
            return Err(error);
        }
    };
    let status = match cleaned {
        Ok(()) => ran.status,
        Err(error) => {
            note(error.text());
            ran.status.max(1)
        }
    };
    log(
        &worker.logs,
        "actions.log",
        &format!(
            "end={} tool={tool} what={what} cpu_count={} pressure={} waited_s={} wall_s={:.3} cpu_s={:.3} peak_mb={} status={status}",
            now(),
            worker.cores,
            level as u8,
            waited.as_secs(),
            ran.wall.as_secs_f64(),
            ran.cpu,
            ran.peak_kib
                .map_or_else(|| "-".to_string(), |kib| (kib / 1024).to_string()),
        ),
    )?;
    Ok(status)
}

/// `builds worker-action -- <command> [<args>...]`, with <args> what follows
/// `worker-action`: runs the action and returns its exit status.
pub fn run(args: &[OsString], system: Result<System>) -> u8 {
    let environment: Environment = std::env::vars_os().collect();
    let acted = || {
        let [dashes, command @ ..] = args else {
            fail!("{}", crate::command::Command::WorkerAction.usage_text());
        };
        if dashes != "--" || command.is_empty() {
            fail!("{}", crate::command::Command::WorkerAction.usage_text());
        }
        // The worker gives no action a HOME, and the places builds keeps
        // things in start from it. The command gets none either, since it
        // gets <environment>, read above.
        if std::env::var_os("HOME").is_none() {
            let Some(home) = std::env::home_dir() else {
                fail!("this account has no home folder");
            };
            // SAFETY: no other thread runs yet, so none reads the
            // environment while set_var writes it.
            unsafe { std::env::set_var("HOME", home) };
        }
        let mut places = Places::from_env()?;
        places.root = required(&environment, "NL_BUILD_ROOT")?.into();
        act(
            &places,
            &system?,
            environment.clone(),
            command,
            &crate::host_memory::here,
        )
    };
    match acted() {
        Ok(status) => status,
        Err(error) => {
            let mac = match environment.get(OsStr::new("NL_WORKER")) {
                Some(name) => format!(" on {}", name.to_string_lossy()),
                None => String::new(),
            };
            note(format!("builds {COMMAND}{mac}: {}", error.text()));
            1
        }
    }
}

#[cfg(test)]
#[path = "worker_action_tests.rs"]
mod tests;
