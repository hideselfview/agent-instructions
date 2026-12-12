//! Every Bazel invocation of builds: `builds bazel` and each command that
//! builds or tests through Bazel run it through `run`. The one other code of
//! builds that starts Bazel is bazel_diff.rs, whose bazel-diff reads a graph
//! with `bazel query` and executes nothing.
//!
//! An invocation that builds, tests or runs (`Verb::executes`) sends every
//! action to the NativeLink scheduler on this Mac through the repo's .bazelrc,
//! which sets `common --config=remote`; builds adds it no second time, since
//! Bazel would then apply its repeatable flags twice. There is no local
//! fallback: when the scheduler is not ready, the invocation fails before
//! Bazel starts. Before it starts, it waits while builds is paused, unless it
//! is the person's (pause.rs); an invocation that has started finishes. Under
//! the hard floor of free space on the build volume, it fails before Bazel
//! starts (cleanup.rs `require_room`). It
//! passes the run's priority (`--remote_execution_priority`), which orders
//! NativeLink's queue and is no part of an action's cache key: the person's
//! first, then the checks that a commit or a landing waits on
//! (`Queue::Blocking`), then items placed first, then the rest. It passes an invocation id. It downloads only
//! each test's log and report, unless the caller asks for more (`Download`).
//! Bazel prints the rest: each failed test's log and the test times.
//!
//! A test, or a build with `--config=check`, runs its Rust on a cloud box while
//! one is connected to the scheduler (`route`): builds adds the repo's `box`
//! config, which sets the platform Rust executes on, and says on its first line
//! where the Rust runs. Any other build, while such a box is connected, gets
//! the repo's `box_exec` config if it declares one, which moves the steps it
//! names to the box (in bae, every step that can run there) and leaves the
//! target platform. Every
//! other invocation, and every one with no box connected, runs on the Macs.
//!
//! While Bazel runs, builds waits for the client with bazel_client.rs: a stop
//! signal that this process gets cancels the server's command through the
//! client, and so does a step that waits in NativeLink's queue for properties
//! that no worker offers (stall.rs), which fails the run with a message
//! naming the properties and what the workers offer.
//!
//! While Bazel runs, a folder in `Places::invocations` named for the
//! invocation id holds a file that names who runs it (`Owner`) and Bazel's
//! event file (`--build_event_json_file`), so the dashboard can show whose
//! Bazel runs go on and how far each has come (bazel_events.rs). The
//! invocation deletes the folder when Bazel ends, and `builds fix` deletes
//! one whose process is gone (`sweep`).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::checkout::Checkout;
use crate::cleanup::Room;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::places::Places;
use crate::priority::Priority;

/// The scheduler's client address (`/Volumes/Builds/nativelink/CLIENT.md`).
const SCHEDULER: &str = "127.0.0.1:50051";

/// How long the scheduler has to answer its health check.
const HEALTH_LIMIT: Duration = Duration::from_secs(2);

/// The verbs of Bazel that builds runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Build,
    Test,
    Run,
    Query,
    Cquery,
    Aquery,
    Info,
    Shutdown,
}

impl Verb {
    const ALL: [Verb; 8] = [
        Verb::Build,
        Verb::Test,
        Verb::Run,
        Verb::Query,
        Verb::Cquery,
        Verb::Aquery,
        Verb::Info,
        Verb::Shutdown,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Verb::Build => "build",
            Verb::Test => "test",
            Verb::Run => "run",
            Verb::Query => "query",
            Verb::Cquery => "cquery",
            Verb::Aquery => "aquery",
            Verb::Info => "info",
            Verb::Shutdown => "shutdown",
        }
    }

    /// The verb <word> names, or why builds refuses it.
    pub fn of(word: &str) -> Result<Verb> {
        if let Some(verb) = Verb::ALL.into_iter().find(|verb| verb.word() == word) {
            return Ok(verb);
        }
        let verbs: Vec<&str> = Verb::ALL.iter().map(|verb| verb.word()).collect();
        let runs = format!("builds bazel runs {}", crate::text::and_list(&verbs));
        match word {
            "clean" | "expunge" => fail!("{}", crate::measuring::refusal(word)),
            _ => fail!("builds bazel refuses {word}: {runs}"),
        }
    }

    /// Whether the verb executes actions, so the scheduler runs them: build,
    /// test and run. The others read Bazel's graph or its server, and get no
    /// priority, download settings or pause.
    pub fn executes(self) -> bool {
        matches!(self, Verb::Build | Verb::Test | Verb::Run)
    }
}

/// Which outputs of an executing invocation come to this Mac. No build output
/// lands in a worktree unless a command asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Download {
    /// Only each test's test.log and test.xml, which Bazel names after a
    /// failed test for the caller to read (`--remote_download_minimal` and
    /// `--remote_download_regex`).
    Reports,
    /// The outputs of the targets the command names, as Bazel downloads them
    /// by default (`--remote_download_toplevel`): `builds bazel --download`,
    /// and a command that uses what it built.
    TopLevel,
}

/// Where an invocation's actions wait in NativeLink's queue, beside its
/// priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Queue {
    /// In turn: behind every action of a higher priority.
    InTurn,
    /// The checks a commit's hook or a landing runs, which block their
    /// agent: their actions go before every agent's other actions, and after
    /// the person's.
    Blocking,
}

/// One invocation of Bazel.
#[derive(Clone, Debug)]
pub struct Invocation {
    /// The folder of the caller's checkout that Bazel runs in, so relative
    /// labels mean what they mean there.
    pub checkout: PathBuf,
    pub verb: Verb,
    /// The words after the verb, as the caller gave them.
    pub args: Vec<String>,
    pub priority: Priority,
    pub queue: Queue,
    pub download: Download,
    /// The project the command's --project names, which the invocation's
    /// owner file names when the checkout's claim names none.
    pub project: Option<String>,
    /// Whether it runs an app's tests or shots, whose Rust runs on the Macs.
    pub app: bool,
}

/// The number NativeLink orders its queue by for <priority> in <queue>: a
/// higher one runs first (CLIENT.md, The person's builds).
pub fn priority_number(priority: Priority, queue: Queue) -> u8 {
    match (priority, queue) {
        (Priority::Person, _) => 3,
        (_, Queue::Blocking) => 2,
        (Priority::First, Queue::InTurn) => 1,
        (Priority::Normal, Queue::InTurn) => 0,
    }
}

/// The word for the priority number <number> that NativeLink gives an action:
/// its Priority's word, or "check" for a commit's or a landing's check.
pub fn priority_word(number: i64) -> Option<&'static str> {
    [Queue::InTurn, Queue::Blocking]
        .into_iter()
        .flat_map(|queue| {
            Priority::ALL
                .into_iter()
                .map(move |priority| (priority, queue))
        })
        .find(|(priority, queue)| i64::from(priority_number(*priority, *queue)) == number)
        .map(|(priority, queue)| match (priority, queue) {
            (Priority::Person, _) | (_, Queue::InTurn) => priority.word(),
            (_, Queue::Blocking) => "check",
        })
}

/// The program that runs Bazel, at the version the checkout's .bazelversion
/// names, and its home (bazel-common.md of the migration's plan).
pub(crate) fn bazelisk(places: &Places) -> (PathBuf, PathBuf) {
    let spike = places.root.join("spike-bazel");
    (spike.join("bin/bazelisk"), spike.join("bazelisk"))
}

/// The file the NativeLink installer writes once the service runs.
fn ready_file(places: &Places) -> PathBuf {
    places.root.join("nativelink/READY")
}

/// How often a run of `builds bazel` asks whether its steps can run.
const WATCH_EVERY: Duration = Duration::from_secs(30);

/// Why the run <me> cannot go on: steps that no worker of the scheduler
/// offers and no cloud box would offer wait in its queue (stall.rs). None when
/// they do not, or when the scheduler's answers cannot be read.
fn unoffered_steps_of(places: &Places, me: &str) -> Option<String> {
    let read = || -> Result<Option<String>> {
        let port = crate::nativelink_service::WORKER_PORT;
        let workers = crate::nativelink_workers::read(std::net::Ipv4Addr::LOCALHOST, port)?;
        let queued = crate::nativelink_queue::read(std::net::Ipv4Addr::LOCALHOST, port)?;
        let (runs, _) = running(places)?;
        let now_ms = (crate::job_claim::now_nanos() / 1_000_000) as u64;
        Ok(crate::stall::no_worker_cause(
            now_ms, &runs, me, &workers, &queued,
        ))
    };
    match read() {
        Ok(cause) => cause,
        Err(error) => {
            crate::output::note(format!(
                "builds bazel: could not check that workers offer what its steps ask for: {}",
                error.text()
            ));
            None
        }
    }
}

/// The file in an invocation's folder that names its owner.
const OWNER_FILE: &str = "owner.json";

/// The file in an invocation's folder that Bazel writes its events to.
const EVENTS_FILE: &str = "events.json";

/// The startup options of every Bazel server builds runs. NativeLink runs the
/// actions, so a server needs memory only for analysis and a build's
/// bookkeeping: its heap grows to 2 GB, where the most one held after a full
/// collection was 1.1 GB, and Java would else let it grow to a quarter of the
/// Mac's memory. The free-heap ratios make a collection give macOS the free
/// heap back, but only when one runs, and an idle server runs none: G1's
/// periodic collection runs one every minute of idleness. An idle server exits
/// after 15 minutes. Every call passes the same options, because Bazel restarts a
/// server whose options differ.
pub const STARTUP_OPTIONS: [&str; 5] = [
    "--host_jvm_args=-Xmx2g",
    "--host_jvm_args=-XX:MinHeapFreeRatio=10",
    "--host_jvm_args=-XX:MaxHeapFreeRatio=30",
    "--host_jvm_args=-XX:G1PeriodicGCInterval=60000",
    "--max_idle_secs=900",
];

/// The options that every command takes (Bazel's common command options)
/// and that bound Bazel's repo contents cache: a build that
/// uses an entry touches it, and the server collects an entry unused for this
/// long, but only once it has idled (`--repo_contents_cache_gc_idle_delay`),
/// which a busy shared server rarely does. The cleanup deletes the entries
/// that nothing collected when the volume is under the floor (repo_contents.rs).
/// Bazel's own default age is 14 days.
const REPO_CONTENTS_OPTIONS: [&str; 1] = ["--repo_contents_cache_gc_max_age=3d"];

/// The repo config that runs a build's Rust on the box.
const BOX_CONFIG: &str = "box";

/// The repo config that moves where some of a build's steps execute, such as
/// every step of bae's builds that can run on Linux, to the box, and leaves
/// its target platform.
pub const BOX_EXEC_CONFIG: &str = "box_exec";

/// Where an invocation's Rust runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// On the cloud box whose worker has this name.
    Box(String),
    /// On the cloud box whose worker has this name for the steps that the
    /// `box_exec` config moves, and on the Macs for the rest.
    Exec(String),
    /// On the Macs, for the reason given.
    Macs(String),
}

impl Route {
    /// The line that says where the Rust runs.
    pub fn line(&self) -> String {
        match self {
            Route::Box(name) => format!("builds bazel: Rust runs on {name}"),
            Route::Exec(name) => format!(
                "builds bazel: the steps of the {BOX_EXEC_CONFIG} config run on {name}, and the rest on the Macs"
            ),
            Route::Macs(why) => format!("builds bazel: Rust runs on the Macs ({why})"),
        }
    }

    /// The config that the route adds to the invocation, if any.
    fn config(&self) -> Option<&'static str> {
        match self {
            Route::Box(_) => Some(BOX_CONFIG),
            Route::Exec(_) => Some(BOX_EXEC_CONFIG),
            Route::Macs(_) => None,
        }
    }
}

/// Whether <args> ask for the checks' configuration.
fn asks_for_checks(args: &[String]) -> bool {
    args.iter()
        .take_while(|word| *word != "--")
        .any(|word| word == "--config=check")
}

/// Whether <args> compile the Rust on the Macs: the last value they give a
/// `rust_exec` build setting is `macos`.
fn asks_for_the_macs(args: &[String]) -> bool {
    args.iter()
        .take_while(|word| *word != "--")
        .filter_map(|word| word.strip_prefix("--//")?.split_once('='))
        .filter(|(setting, _)| setting.ends_with(":rust_exec"))
        .last()
        .is_some_and(|(_, value)| value == "macos")
}

/// What a repo's .bazelrc says of the config `box`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoxConfig {
    /// The repo declares none.
    Absent,
    /// It declares one that names no platform, so any cloud box may take the
    /// Rust.
    Any,
    /// It declares one that selects the Linux platform of this CPU
    /// (`--extra_execution_platforms=//...:linux_<cpu>`), and only a box with
    /// that `cpu_arch` takes the Rust.
    Cpu(String),
}

/// What the text of a .bazelrc says of the config `box`.
pub fn box_config(bazelrc: &str) -> Result<BoxConfig> {
    config_platform(bazelrc, BOX_CONFIG)
}

/// Whether the text of a .bazelrc declares a `box_exec` config whose steps a
/// box of the `box` config's platform (<box_config>) can run: one that selects
/// no platform of its own runs on that one, and none runs while the `box`
/// config selects no platform. Fails on one that selects a platform of another
/// CPU than the `box` config's, whose steps no box that builds picks would run.
pub fn box_exec_config(bazelrc: &str, box_config: &BoxConfig) -> Result<bool> {
    match (config_platform(bazelrc, BOX_EXEC_CONFIG)?, box_config) {
        (BoxConfig::Absent, _) => Ok(false),
        (BoxConfig::Any, _) => Ok(true),
        (BoxConfig::Cpu(_), BoxConfig::Absent | BoxConfig::Any) => Ok(false),
        (BoxConfig::Cpu(exec), BoxConfig::Cpu(cpu)) if exec == *cpu => Ok(true),
        (BoxConfig::Cpu(exec), BoxConfig::Cpu(_)) => fail!(
            "the {BOX_EXEC_CONFIG} config selects linux_{exec}, and the {BOX_CONFIG} config does not select the same platform, so builds cannot tell which box can run its steps"
        ),
    }
}

/// What the text of a .bazelrc says of the config <name>: a line whose first
/// word is `<command>:<name>` declares it, and its `--extra_execution_platforms`
/// flag names the platform. Fails on such a flag that is not
/// `--extra_execution_platforms=//<package>:linux_<cpu>`, since a box of
/// another CPU would then take the steps and never run them.
fn config_platform(bazelrc: &str, name: &str) -> Result<BoxConfig> {
    let mut found = BoxConfig::Absent;
    for line in bazelrc.lines() {
        if !line_declares(line, name) {
            continue;
        }
        let mut words = line.split_whitespace().skip(1);
        found = BoxConfig::Any;
        if let Some(word) = words.find(|word| word.starts_with("--extra_execution_platforms")) {
            let cpu = word
                .strip_prefix("--extra_execution_platforms=")
                .and_then(|label| label.rsplit_once(':'))
                .and_then(|(_, name)| name.strip_prefix("linux_"))
                .filter(|cpu| !cpu.is_empty());
            match cpu {
                Some(cpu) => return Ok(BoxConfig::Cpu(cpu.to_string())),
                None => fail!(
                    "the {name} config's `{word}` is not --extra_execution_platforms=//<package>:linux_<cpu>, so builds cannot tell which boxes can take its steps"
                ),
            }
        }
    }
    Ok(found)
}

/// Whether the .bazelrc line <line> is one of the config <name>'s.
fn line_declares(line: &str, name: &str) -> bool {
    line.split_whitespace()
        .next()
        .and_then(|word| word.split_once(':'))
        .is_some_and(|(_, config)| config == name)
}

/// Where the Rust of <invocation> runs, given what its repo's .bazelrc says of
/// the `box` config and, from <boxes>, the worker names of the boxes connected
/// to the scheduler whose `cpu_arch` is the one asked for (None: any). A box of
/// another `cpu_arch` than the platform the config selects could take none of
/// its actions. Only a test or a build with `--config=check` runs its Rust on a
/// box, and not one that runs an app (`Invocation::app`): an app's Rust, which
/// the other builds make, stays on the Macs. Any other build, when the repo
/// declares the `box_exec` config (<box_exec>), runs that config's steps on a
/// box of the `cpu_arch` of the platform the `box` config selects, and on the
/// Macs when the `box` config selects none. A command that sets `rust_exec` to
/// `macos` itself gets neither config: the box's platform, which both select,
/// would still take its C steps, and the Mac's compiler cannot run the box's
/// linker.
pub fn route(
    invocation: &Invocation,
    config: &BoxConfig,
    box_exec: bool,
    boxes: impl FnOnce(Option<&str>) -> Result<Vec<String>>,
) -> Route {
    if invocation.app {
        return Route::Macs("an app's tests or shots".into());
    }
    if asks_for_the_macs(&invocation.args) {
        return Route::Macs("the command sets rust_exec to macos".into());
    }
    let checks = invocation.verb == Verb::Test || asks_for_checks(&invocation.args);
    let exec = box_exec && invocation.verb == Verb::Build;
    if !(checks || exec) {
        return Route::Macs("not a test or a check".into());
    }
    let cpu = match config {
        BoxConfig::Absent if checks => {
            return Route::Macs("the repo declares no box config".into());
        }
        BoxConfig::Absent | BoxConfig::Any if !checks => {
            return Route::Macs(format!(
                "the repo's box config names no platform, so no box's cpu_arch is known to run its {BOX_EXEC_CONFIG} config"
            ));
        }
        BoxConfig::Absent | BoxConfig::Any => None,
        BoxConfig::Cpu(cpu) => Some(cpu.as_str()),
    };
    match boxes(cpu) {
        Ok(boxes) => match boxes.into_iter().next() {
            Some(name) if checks => Route::Box(name),
            Some(name) => Route::Exec(name),
            None => Route::Macs(match cpu {
                Some(cpu) => format!("no cloud box with cpu_arch {cpu} is connected"),
                None => "no cloud box is connected".to_string(),
            }),
        },
        Err(error) => Route::Macs(error.text()),
    }
}

/// The words after bazelisk for <invocation>, with <id> its invocation id and
/// <folder> its folder in `Places::invocations`.
pub fn words(invocation: &Invocation, id: &str, folder: &Path) -> Vec<String> {
    let mut words: Vec<String> = STARTUP_OPTIONS.map(String::from).into();
    words.push(invocation.verb.word().to_string());
    words.extend(REPO_CONTENTS_OPTIONS.map(String::from));
    if invocation.verb.executes() {
        words.push(format!(
            "--remote_execution_priority={}",
            priority_number(invocation.priority, invocation.queue)
        ));
        if invocation.download == Download::Reports {
            words.push("--remote_download_minimal".to_string());
            words.push(r"--remote_download_regex=.*/test\.(xml|log)$".to_string());
        }
        words.push(format!("--invocation_id={id}"));
        words.push(format!(
            "--build_event_json_file={}",
            folder.join(EVENTS_FILE).display()
        ));
    }
    words.extend(invocation.args.iter().cloned());
    words
}

/// Fails, naming the service and `builds host list`, unless the NativeLink
/// scheduler is ready: its installer wrote <ready>, and it answers its
/// health check at <address> within `HEALTH_LIMIT`.
fn require_scheduler(ready: &Path, address: &str) -> Result<()> {
    let refuse = |why: String| -> Result<()> {
        fail!(
            "builds bazel sends every action to the NativeLink scheduler (local.nativelink-server), and {why}; builds runs nothing locally instead. See `builds host list` and /Volumes/Builds/nativelink/CLIENT.md"
        )
    };
    if !ready.is_file() {
        return refuse(format!("{} is missing", ready.display()));
    }
    if let Err(why) = health(address, HEALTH_LIMIT) {
        return refuse(format!("it gives no answer at {address}: {}", why.text()));
    }
    Ok(())
}

/// Asks the server at <address> for its health within <limit>. NativeLink
/// 1.9.4 serves no gRPC health service: its health check is `GET /status` on
/// the listener of its gRPC services, which answers 200 while its stores are
/// healthy.
pub fn health(address: &str, limit: Duration) -> Result<()> {
    let to: SocketAddr = address
        .parse()
        .context(|| format!("reading the address {address}"))?;
    let mut stream = TcpStream::connect_timeout(&to, limit).context(|| "connecting".into())?;
    stream
        .set_read_timeout(Some(limit))
        .and_then(|()| stream.set_write_timeout(Some(limit)))
        .context(|| "setting the time limit".into())?;
    stream
        .write_all(
            format!("GET /status HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .context(|| "asking for /status".into())?;
    let mut head = [0u8; 12];
    stream
        .read_exact(&mut head)
        .context(|| "reading the answer".into())?;
    match &head {
        b"HTTP/1.1 200" => Ok(()),
        other => fail!(
            "it answered {:?}",
            String::from_utf8_lossy(other).trim_end()
        ),
    }
}

/// A new invocation id: a random UUID, version 4.
fn invocation_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .context(|| "reading /dev/urandom".to_string())?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Who runs an invocation, as its file in `Places::invocations` says while
/// Bazel runs. Each field builds cannot tell is None.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Owner {
    /// The builds process that runs Bazel, as `remote::job_id` names it: its
    /// pid and when it started (`Holders::holder`).
    pub run: String,
    /// The folder Bazel runs in.
    pub checkout: String,
    pub repo: Option<String>,
    /// The project the checkout's work is in (`store::project_of`).
    pub project: Option<String>,
    /// Who holds the checkout's claim.
    pub claim: Option<String>,
    /// The agent that ran the command (`--agent` or `BUILDS_AGENT`).
    pub agent: Option<String>,
    /// Bazel's verb and the words after it, as the caller gave them.
    pub command: String,
}

impl Owner {
    /// The owner of <invocation>, run by this process for <agent>.
    fn of(places: &Places, invocation: &Invocation, agent: Option<String>) -> Result<Owner> {
        let dir = &invocation.checkout;
        let flag = invocation.project.as_deref();
        let checkout = Checkout::at_keeping_env(dir)?;
        let project = match &checkout {
            Some(checkout) => match crate::lists::store::project_of(places, checkout, flag) {
                Ok(project) => project,
                Err(why) => {
                    crate::output::note(format!(
                        "the invocation's file names no project: {}",
                        why.text()
                    ));
                    None
                }
            },
            None => None,
        };
        let claim = match &checkout {
            Some(checkout) => {
                crate::claim::Claim::read(&checkout.claim_file())?.map(|claim| claim.who)
            }
            None => None,
        };
        Ok(Owner {
            run: crate::remote::job_id(),
            checkout: dir.display().to_string(),
            repo: checkout.as_ref().map(Checkout::repo),
            project,
            claim,
            agent,
            command: std::iter::once(invocation.verb.word())
                .chain(invocation.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
        })
    }
}

/// The folder of a running invocation, deleted when the value is dropped.
struct Owned(PathBuf);

impl Drop for Owned {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && !crate::fail::gone(&error)
        {
            crate::output::note(format!("deleting {}: {error}", self.0.display()));
        }
    }
}

/// Makes the folder of invocation <id> with <owner>'s file in it: in a
/// folder of another name that it then renames, so a reader never sees the
/// folder without its owner.
fn own(places: &Places, id: &str, owner: &Owner) -> Result<Owned> {
    let made = places.invocations().join(format!(".{id}.new"));
    std::fs::create_dir_all(&made).context(|| format!("making {}", made.display()))?;
    let text = serde_json::to_string(owner).context(|| "writing the invocation's owner".into())?;
    crate::whole_file::write(&made.join(OWNER_FILE), text)?;
    let folder = places.invocations().join(id);
    std::fs::rename(&made, &folder)
        .context(|| format!("renaming {} to {}", made.display(), folder.display()))?;
    Ok(Owned(folder))
}

/// An invocation that runs now: who runs it, and what Bazel's event file
/// says of it so far, or why the file could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub owner: Owner,
    pub events: std::result::Result<Option<crate::bazel_events::Progress>, String>,
}

/// The invocations that run now, by their folders in `Places::invocations`,
/// and, apart, why each folder whose owner cannot be read fails. A folder
/// that goes while it is read is an invocation that ended.
pub fn running(places: &Places) -> Result<(Vec<Running>, Vec<String>)> {
    let folder = places.invocations();
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if crate::fail::gone(&error) => return Ok(Default::default()),
        Err(error) => fail!("listing {}: {error}", folder.display()),
    };
    let (mut owners, mut unread) = (Vec::new(), Vec::new());
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", folder.display()))?
            .path();
        if !path.is_dir() {
            unread.push(format!("{} is no invocation's folder", path.display()));
            continue;
        }
        let file = path.join(OWNER_FILE);
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) if crate::fail::gone(&error) => continue,
            Err(error) => {
                unread.push(format!("reading {}: {error}", file.display()));
                continue;
            }
        };
        match serde_json::from_str::<Owner>(&text) {
            Ok(owner) => owners.push(Running {
                owner,
                events: crate::bazel_events::read(&path.join(EVENTS_FILE)).map_err(Fail::text),
            }),
            Err(error) => unread.push(format!("reading {}: {error}", file.display())),
        }
    }
    unread.sort();
    Ok((owners, unread))
}

/// Deletes the folder of each invocation whose builds process is gone
/// (`Holders::holder`), and lists the entries that name no run of builds. A
/// folder it cannot delete goes in `undeleted`.
pub fn sweep(
    places: &Places,
    holders: &crate::job_claim::Holders,
) -> Result<crate::run_tmp::Swept> {
    let folder = places.invocations();
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if crate::fail::gone(&error) => return Ok(Default::default()),
        Err(error) => fail!("listing {}: {error}", folder.display()),
    };
    let mut swept = crate::run_tmp::Swept::default();
    for entry in entries {
        let path = entry
            .context(|| format!("listing {}", folder.display()))?
            .path();
        let run = std::fs::read_to_string(path.join(OWNER_FILE))
            .ok()
            .and_then(|text| serde_json::from_str::<Owner>(&text).ok())
            .map(|owner| owner.run);
        match run.as_deref().and_then(|run| holders.holder(run)) {
            Some(crate::job_claim::Holder::Runs) => {}
            Some(crate::job_claim::Holder::Gone) => match std::fs::remove_dir_all(&path) {
                Ok(()) => swept.deleted.push(path.display().to_string()),
                Err(error) => swept
                    .undeleted
                    .push(format!("deleting {}: {error}", path.display())),
            },
            None => swept.unexpected.push(path.display().to_string()),
        }
    }
    Ok(swept)
}

/// Runs <invocation> with Bazel's output passed through as it comes, and
/// returns Bazel's exit code; see the module's comment.
pub fn run(room: Room, invocation: &Invocation) -> Result<i32> {
    start(Some(room), invocation, false, |_| Ok(())).map(|(code, _, ())| code)
}

/// Of each test an invocation ran, its label and its folder, relative to
/// Bazel's output path (`bazel info output_path`).
pub type TestFolders = Vec<(String, PathBuf)>;

/// `run` of a test, which also returns where its tests' folders are; None when
/// Bazel wrote no event file, as when it refuses the command line.
pub fn test(room: Room, invocation: &Invocation) -> Result<(i32, Option<TestFolders>)> {
    start(Some(room), invocation, false, |events| {
        events
            .is_file()
            .then(|| crate::bazel_events::test_folders(events))
            .transpose()
    })
    .map(|(code, _, folders)| (code, folders))
}

/// `run` of a verb that executes nothing, with Bazel's stdout and stderr kept
/// and returned instead of passed through: for a query whose answer builds
/// reads.
pub fn output(invocation: &Invocation) -> Result<(i32, Kept)> {
    start(None, invocation, true, |_| Ok(())).map(|(code, kept, ())| (code, kept))
}

/// `run`, with Bazel's stdout and stderr kept and returned.
pub fn run_output(room: Room, invocation: &Invocation) -> Result<(i32, Kept)> {
    start(Some(room), invocation, true, |_| Ok(())).map(|(code, kept, ())| (code, kept))
}

/// What Bazel printed, for `output`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kept {
    pub stdout: String,
    pub stderr: String,
}

/// Runs <invocation>, and gives <read> its event file before the invocation's
/// folder is deleted.
fn start<T>(
    room: Option<Room>,
    invocation: &Invocation,
    keep: bool,
    read: impl FnOnce(&Path) -> Result<T>,
) -> Result<(i32, Kept, T)> {
    let places = Places::from_env()?;
    if invocation.verb.executes() {
        if invocation.priority != Priority::Person {
            crate::pause::wait_while_paused_here(&places)?;
        }
        require_scheduler(&ready_file(&places), SCHEDULER)?;
        let room = room.expect("a verb that executes runs through `run`, `test` or `run_output`");
        crate::cleanup::require_room(&places, room)?;
    }
    let routed;
    let invocation = if invocation.verb.executes() {
        let bazelrc = invocation.checkout.join(".bazelrc");
        let bazelrc = std::fs::read_to_string(&bazelrc)
            .context(|| format!("reading {}", bazelrc.display()))?;
        let config = box_config(&bazelrc)?;
        let box_exec = box_exec_config(&bazelrc, &config)?;
        let route = route(invocation, &config, box_exec, |cpu| {
            Ok(crate::nativelink_workers::boxes(
                &crate::nativelink_workers::read(
                    std::net::Ipv4Addr::LOCALHOST,
                    crate::nativelink_service::WORKER_PORT,
                )?,
                cpu,
            ))
        });
        crate::output::note(route.line());
        if let Some(name) = route.config() {
            let mut args = vec![format!("--config={name}")];
            args.extend(invocation.args.iter().cloned());
            routed = Invocation {
                args,
                ..invocation.clone()
            };
            &routed
        } else {
            invocation
        }
    } else {
        invocation
    };
    let id = invocation_id()?;
    let owner = Owner::of(&places, invocation, crate::ack::agent::from_env()?)?;
    let owned = own(&places, &id, &owner)?;
    let (program, home) = bazelisk(&places);
    let mut command = std::process::Command::new(&program);
    command
        .args(words(invocation, &id, &owned.0))
        .current_dir(&invocation.checkout)
        .env("BAZELISK_HOME", &home)
        .stdin(Stdio::null());
    if keep {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
    } else {
        command
            .stdout(crate::output::inherit())
            .stderr(crate::output::inherit());
    }
    let child = command
        .spawn()
        .context(|| format!("running {}", program.display()))?;
    let watch_for_workers = invocation.verb.executes();
    let me = owner.run.clone();
    let (finished, ended) = crate::bazel_client::wait(child, WATCH_EVERY, || {
        if watch_for_workers {
            unoffered_steps_of(&places, &me)
        } else {
            None
        }
    })
    .context(|| format!("waiting for {}", program.display()))?;
    if let Some(signal) = ended.signal {
        // Bazel's client has cancelled its server's command on the SIGINT it
        // got. The signal ends this process too, as it would without the wait.
        crate::output::note(format!(
            "builds bazel: got signal {signal}; Bazel's client cancelled its server's command"
        ));
        drop(owned);
        // SAFETY: the wait put back the handlers that were in place.
        unsafe { libc::raise(signal) };
        // A landing's handler ends the process from its own thread, after it
        // has put the worktree back: this call must not return into the
        // landing before then.
        while crate::land_stop::ends_process_on_signal() {
            std::thread::park();
        }
        return Err(Fail::Exit(128 + signal));
    }
    if let Some(why) = ended.cancelled {
        fail!("builds bazel cancelled the run, since its steps would wait for ever: {why}");
    }
    let kept = Kept {
        stdout: String::from_utf8_lossy(&finished.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&finished.stderr).into_owned(),
    };
    let read = read(&owned.0.join(EVENTS_FILE))?;
    // The command wrote the checkout's output base, whatever its exit code.
    if invocation.verb.executes()
        && let Some(checkout) = Checkout::at_keeping_env(&invocation.checkout)?
    {
        crate::daemon::client::outputs_changed(&places, std::slice::from_ref(&checkout.top));
    }
    Ok((crate::fail::exit_code(finished.status), kept, read))
}

/// `builds bazel [--person] [--download] <verb> [--affected] [<args>...]`:
/// runs the verb in the working folder, at the person's priority with
/// `--person`, else at the priority of the checkout (priority.rs
/// `priority_of`), and exits with Bazel's code. `--affected`, among the words
/// before a `--`, stands for the targets the branch's changes alter
/// (affected.rs `of_branch`); when they alter none, builds says so and runs
/// no Bazel.
pub fn cmd_bazel(room: Room, args: &crate::args::Args) -> Result<()> {
    let Some((verb, rest)) = args.positional().split_first() else {
        fail!("{}", crate::command::Command::Bazel.usage_text());
    };
    let verb = Verb::of(verb)?;
    crate::measuring::require_cached(rest)?;
    let dir = crate::args::current_dir()?;
    let project = args.value("project")?;
    let mut rest = rest.to_vec();
    if let Some(at) = rest
        .iter()
        .take_while(|word| *word != "--")
        .position(|word| word == AFFECTED)
    {
        let found = crate::affected::of_branch(&dir, project)?;
        if found.is_empty() {
            crate::output::note("the branch's changes alter no target; builds runs no Bazel");
            return Ok(());
        }
        rest.splice(at..=at, affected_words(verb, found)?);
    }
    let priority = if args.switch("person") {
        Priority::Person
    } else {
        let checkout = Checkout::at_keeping_env(&dir)?;
        crate::priority::priority_of(&Places::from_env()?, checkout.as_ref())?
    };
    let invocation = Invocation {
        checkout: dir,
        verb,
        args: rest,
        priority,
        queue: Queue::InTurn,
        download: if args.switch("download") {
            Download::TopLevel
        } else {
            Download::Reports
        },
        project: project.map(str::to_string),
        app: false,
    };
    match run(room, &invocation)? {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

/// The word that stands for the targets the branch's changes alter.
pub const AFFECTED: &str = "--affected";

/// The words that stand in for `--affected` in a <verb> of <targets>: the
/// targets, after `--skip_incompatible_explicit_targets`, so that a target
/// this Mac's platform cannot build is skipped as `//...` skips it rather
/// than failing the build. Only build and test take `--affected`.
pub fn affected_words(verb: Verb, targets: Vec<String>) -> Result<Vec<String>> {
    if !matches!(verb, Verb::Build | Verb::Test) {
        fail!(
            "builds bazel {} takes no {AFFECTED}: it stands for the targets to build or test",
            verb.word()
        );
    }
    let mut words = vec!["--skip_incompatible_explicit_targets".to_string()];
    words.extend(targets);
    Ok(words)
}

#[cfg(test)]
#[path = "bazel_tests.rs"]
mod tests;
