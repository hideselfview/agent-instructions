//! Every Bazel invocation of builds: `builds bazel` and each command that
//! builds or tests through Bazel run it through `run`, and no other code of
//! builds starts bazel or bazelisk.
//!
//! An invocation that builds, tests or runs (`Verb::executes`) sends every
//! action to the NativeLink scheduler on this Mac through the repo's .bazelrc,
//! which sets `common --config=remote`; builds adds it no second time, since
//! Bazel would then apply its repeatable flags twice. There is no local
//! fallback: when the scheduler is not ready, the invocation fails before
//! Bazel starts. Before it
//! starts, it waits while builds is paused, unless it is the person's
//! (pause.rs); an invocation that has started finishes. It passes the run's
//! priority (`--remote_execution_priority`), which orders NativeLink's queue
//! and is no part of an action's cache key, an invocation id, and a BEP file
//! in the run's temporary folder (run_tmp.rs). It downloads only the test
//! reports that builds reads afterwards, unless the caller asks for more
//! (`Download`). After a test it prints the log of each failed or flaky test
//! target and the test times, from the BEP file and each target's test.xml.
//! Each invocation is recorded in the project's store (bazel_run.rs).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::checkout::Checkout;
use crate::clock::Moment;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::pause::Pause;
use crate::places::Places;
use crate::reservations::Priority;

/// The scheduler's client address (`/Volumes/Builds/nativelink/CLIENT.md`).
const SCHEDULER: &str = "127.0.0.1:50051";

/// How long the scheduler has to answer its health check.
const HEALTH_LIMIT: Duration = Duration::from_secs(2);

/// How often a paused invocation looks at the pause again.
const PAUSE_LOOK: Duration = Duration::from_secs(2);

/// How often a paused invocation says that builds is paused.
const PAUSE_SAY: Duration = Duration::from_secs(60);

/// How many of the slowest targets and test cases `test times:` lists.
const LISTED: usize = 5;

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
            "clean" => fail!(
                "builds bazel refuses clean: it throws away the output base that every later build in this checkout reads; {runs}"
            ),
            _ => fail!("builds bazel refuses {word}: {runs}"),
        }
    }

    /// Whether the verb executes actions, so the scheduler runs them: build,
    /// test and run. The others read Bazel's graph or its server, and get no
    /// remote settings, BEP file, priority or pause.
    pub fn executes(self) -> bool {
        matches!(self, Verb::Build | Verb::Test | Verb::Run)
    }
}

/// Why an invocation runs, as its record says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// An agent's `builds bazel`, and its `builds affected`.
    Agent,
    /// The person's `builds bazel --person`, and the dashboard's builds.
    Person,
}

impl Purpose {
    pub fn word(self) -> &'static str {
        match self {
            Purpose::Agent => "agent",
            Purpose::Person => "person",
        }
    }
}

/// Which outputs of an executing invocation come to this Mac. No build output
/// lands in a worktree unless a command asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Download {
    /// Only each test's test.xml and test.log, which builds reads after a
    /// test (`--remote_download_minimal` and `--remote_download_regex`).
    Reports,
    /// The outputs of the targets the command names, as Bazel downloads them
    /// by default (`--remote_download_toplevel`): `builds bazel --download`,
    /// and a command that uses what it built.
    TopLevel,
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
    pub purpose: Purpose,
    pub download: Download,
}

/// How an invocation ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// Bazel's exit code.
    pub code: i32,
    /// The targets that failed to build and the test targets that failed,
    /// from the BEP file; empty for a verb that writes none.
    pub failed_targets: Vec<String>,
}

/// The number NativeLink orders its queue by for <priority>: a higher one
/// runs first.
pub fn priority_number(priority: Priority) -> u8 {
    match priority {
        Priority::Person => 2,
        Priority::First => 1,
        Priority::Normal => 0,
    }
}

/// The program that runs Bazel, at the version the checkout's .bazelversion
/// names, and its home (bazel-common.md of the migration's plan).
fn bazelisk(places: &Places) -> (PathBuf, PathBuf) {
    let spike = places.root.join("spike-bazel");
    (spike.join("bin/bazelisk"), spike.join("bazelisk"))
}

/// The file the NativeLink installer writes once the service runs.
fn ready_file(places: &Places) -> PathBuf {
    places.root.join("nativelink/READY")
}

/// The words after bazelisk for <invocation>, with <id> its invocation id and
/// <bep> its BEP file.
pub fn words(invocation: &Invocation, id: &str, bep: &Path) -> Vec<String> {
    let mut words = vec![invocation.verb.word().to_string()];
    if invocation.verb.executes() {
        words.push(format!(
            "--remote_execution_priority={}",
            priority_number(invocation.priority)
        ));
        if invocation.download == Download::Reports {
            words.push("--remote_download_minimal".to_string());
            words.push(r"--remote_download_regex=.*/test\.(xml|log)$".to_string());
        }
        words.push(format!("--invocation_id={id}"));
        words.push(format!("--build_event_json_file={}", bep.display()));
    }
    words.extend(invocation.args.iter().cloned());
    words
}

/// The target patterns of <args>: the words that do not start with `-`,
/// before a `--` that starts a program's own arguments.
pub fn targets(args: &[String]) -> Vec<String> {
    args.iter()
        .take_while(|word| *word != "--")
        .filter(|word| !word.starts_with('-'))
        .cloned()
        .collect()
}

/// A clock that a paused wait reads and sleeps on; tests give a fake one.
pub trait Clock {
    fn now(&mut self) -> Duration;
    fn sleep(&mut self, time: Duration);
}

/// The clock that counts through sleep (clock.rs).
struct RealClock(Moment);

impl Clock for RealClock {
    fn now(&mut self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// Waits while <read> says builds is paused, looking again every
/// `PAUSE_LOOK`, and gives <say> the pause's line when the wait starts and
/// once a minute after. A pause that cannot be read keeps the wait going and
/// is said in the same way. The wait never times out and never fails: it
/// ends when the pause does.
pub fn wait_while_paused(
    read: &mut dyn FnMut() -> Result<Option<Pause>>,
    clock: &mut dyn Clock,
    say: &mut dyn FnMut(String),
) {
    let mut said: Option<Duration> = None;
    loop {
        let line = match read() {
            Ok(None) => return,
            Ok(Some(pause)) => format!("{}; this build starts when it ends", pause.line()),
            Err(why) => format!(
                "builds cannot read whether it is paused ({}); this build starts once it can",
                why.text()
            ),
        };
        let now = clock.now();
        if said.is_none_or(|at| now.saturating_sub(at) >= PAUSE_SAY) {
            say(line);
            said = Some(now);
        }
        clock.sleep(PAUSE_LOOK);
    }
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

/// Runs <invocation> with Bazel's output passed through as it comes, and
/// records it; see the module's comment.
pub fn run(invocation: &Invocation) -> Result<Outcome> {
    start(invocation, false).map(|(outcome, _)| outcome)
}

/// `run`, with Bazel's stdout and stderr kept and returned instead of passed
/// through: for a query whose answer builds reads.
pub fn output(invocation: &Invocation) -> Result<(Outcome, Kept)> {
    start(invocation, true)
}

/// What Bazel printed, for `output`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Kept {
    pub stdout: String,
    pub stderr: String,
}

fn start(invocation: &Invocation, keep: bool) -> Result<(Outcome, Kept)> {
    let places = Places::from_env()?;
    if invocation.verb.executes() {
        if invocation.priority != Priority::Person {
            wait_while_paused(
                &mut || crate::pause::read(&places),
                &mut RealClock(Moment::now()),
                &mut |line| crate::output::note(line),
            );
        }
        require_scheduler(&ready_file(&places), SCHEDULER)?;
    }
    let id = invocation_id()?;
    let bep = std::env::temp_dir().join(format!("bep-{id}.json"));
    let (program, home) = bazelisk(&places);
    let started_at = crate::app_timing::now();
    let began = Moment::now();
    let mut command = std::process::Command::new(&program);
    command
        .args(words(invocation, &id, &bep))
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
    let finished = child
        .wait_with_output()
        .context(|| format!("waiting for {}", program.display()))?;
    let code = crate::fail::exit_code(finished.status);
    let took = began.elapsed();
    let events = match invocation.verb.executes() {
        true => read_events(&bep),
        false => Ok(Events::default()),
    };
    let _ = std::fs::remove_file(&bep);
    let events = events.unwrap_or_else(|why| {
        crate::output::note(format!("reading Bazel's events: {}", why.text()));
        Events::default()
    });
    if invocation.verb == Verb::Test {
        for line in report(&events) {
            crate::output::warn(line);
        }
    }
    let outcome = Outcome {
        code,
        failed_targets: events.failed_targets(),
    };
    let record = Record {
        invocation,
        id: &id,
        started_at,
        took,
        outcome: &outcome,
    };
    if let Err(why) = record_here(&places, &record) {
        crate::output::note(format!(
            "builds could not record the Bazel run: {}",
            why.text()
        ));
    }
    let kept = Kept {
        stdout: String::from_utf8_lossy(&finished.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&finished.stderr).into_owned(),
    };
    Ok((outcome, kept))
}

/// What one test target's results say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestTarget {
    pub label: String,
    /// The summary's status: PASSED, FLAKY, FAILED, TIMEOUT and so on.
    pub status: String,
    /// The time of its runs together.
    pub ms: u64,
    /// Its test.log, as a path under the output base.
    pub log: Option<PathBuf>,
    /// Its test.xml, as a path under the output base.
    pub xml: Option<PathBuf>,
}

/// What builds reads of a BEP file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Events {
    /// The test targets, in the order their summaries came.
    pub tests: Vec<TestTarget>,
    /// The targets whose build failed.
    pub failed_builds: Vec<String>,
}

impl Events {
    /// The labels of the targets that failed to build and of the test
    /// targets that did not pass, each once, in order.
    pub fn failed_targets(&self) -> Vec<String> {
        let mut failed: Vec<String> = Vec::new();
        let tests = self
            .tests
            .iter()
            .filter(|test| !matches!(test.status.as_str(), "PASSED" | "FLAKY"))
            .map(|test| &test.label);
        for label in self.failed_builds.iter().chain(tests) {
            if !failed.contains(label) {
                failed.push(label.clone());
            }
        }
        failed
    }
}

fn read_events(bep: &Path) -> Result<Events> {
    let text = std::fs::read_to_string(bep).context(|| format!("reading {}", bep.display()))?;
    parse_events(&text)
}

/// The path of a BEP file entry, from its `file://` URI; None for another
/// kind of URI, such as the `bytestream://` of an output that ran remotely.
fn file_path(file: &serde_json::Value) -> Option<PathBuf> {
    let uri = file.get("uri")?.as_str()?;
    let path = uri.strip_prefix("file://")?;
    Some(PathBuf::from(percent_decoded(path)))
}

/// Where Bazel puts the test report <name> of the test target <label> in
/// the configuration <mnemonic>, under <exec_root>: the path a remote test's
/// report is downloaded to. None for a label of another repository.
fn report_path(exec_root: &Path, mnemonic: &str, label: &str, name: &str) -> Option<PathBuf> {
    let (package, target) = label.strip_prefix("//")?.split_once(':')?;
    Some(
        exec_root
            .join("bazel-out")
            .join(mnemonic)
            .join("testlogs")
            .join(package)
            .join(target)
            .join(name),
    )
}

/// <text> with each `%XX` replaced by its byte.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A number BEP writes as a JSON string (an int64) or a number.
fn millis(value: Option<&serde_json::Value>) -> u64 {
    match value {
        Some(serde_json::Value::String(text)) => text.parse().unwrap_or(0),
        Some(value) => value.as_u64().unwrap_or(0),
        None => 0,
    }
}

/// A test target's last attempt, as its testResult event gives it.
struct Attempt {
    label: String,
    /// Its configuration's id.
    configuration: String,
    /// Its test.log and test.xml as `file://` URIs give them.
    log: Option<PathBuf>,
    xml: Option<PathBuf>,
}

/// The events of <text>, a BEP file of one JSON event a line. A test that
/// ran remotely names its reports by their place in the remote cache, so
/// their paths are where Bazel downloads them: under the exec root that the
/// workspace event names, in the folder of the test's configuration.
pub fn parse_events(text: &str) -> Result<Events> {
    let mut events = Events::default();
    let mut exec_root: Option<PathBuf> = None;
    let mut mnemonics: Vec<(String, String)> = Vec::new();
    let mut attempts: Vec<Attempt> = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let event: serde_json::Value = serde_json::from_str(line)
            .context(|| format!("line {} of the BEP file", number + 1))?;
        let id = &event["id"];
        if let Some(root) = event["workspaceInfo"]["localExecRoot"].as_str() {
            exec_root = Some(PathBuf::from(root));
        } else if let (Some(id), Some(mnemonic)) = (
            id["configuration"]["id"].as_str(),
            event["configuration"]["mnemonic"].as_str(),
        ) {
            mnemonics.push((id.to_string(), mnemonic.to_string()));
        } else if let Some(label) = id["testResult"]["label"].as_str() {
            let files = event["testResult"]["testActionOutput"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let named = |name: &str| {
                files
                    .iter()
                    .find(|file| file["name"].as_str() == Some(name))
                    .and_then(file_path)
            };
            let attempt = Attempt {
                label: label.to_string(),
                configuration: id["testResult"]["configuration"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                log: named("test.log"),
                xml: named("test.xml"),
            };
            attempts.retain(|known| known.label != attempt.label);
            attempts.push(attempt);
        } else if let Some(label) = id["testSummary"]["label"].as_str() {
            let summary = &event["testSummary"];
            events.tests.push(TestTarget {
                label: label.to_string(),
                status: summary["overallStatus"]
                    .as_str()
                    .unwrap_or("NO_STATUS")
                    .to_string(),
                ms: millis(summary.get("totalRunDurationMillis")),
                log: None,
                xml: None,
            });
        } else if let Some(label) = id["targetCompleted"]["label"].as_str()
            && event["completed"]["success"].as_bool() != Some(true)
            && !events.failed_builds.iter().any(|known| known == label)
        {
            events.failed_builds.push(label.to_string());
        }
    }
    for test in &mut events.tests {
        let Some(attempt) = attempts.iter().find(|attempt| attempt.label == test.label) else {
            continue;
        };
        let downloaded = |name: &str| {
            let mnemonic = mnemonics
                .iter()
                .find(|(id, _)| *id == attempt.configuration)
                .map(|(_, mnemonic)| mnemonic)?;
            report_path(exec_root.as_deref()?, mnemonic, &test.label, name)
        };
        test.log = attempt.log.clone().or_else(|| downloaded("test.log"));
        test.xml = attempt.xml.clone().or_else(|| downloaded("test.xml"));
    }
    Ok(events)
}

/// What builds prints after a test: `test log: <path>` for each failed or
/// flaky test target, then the `test times:` lines (`test_times`).
pub fn report(events: &Events) -> Vec<String> {
    let mut lines = Vec::new();
    for test in events.tests.iter().filter(|test| test.status != "PASSED") {
        match &test.log {
            Some(log) => lines.push(format!("test log: {} ({})", log.display(), test.label)),
            None => lines.push(format!(
                "test log: none on this Mac for {} ({})",
                test.label,
                test.status.to_lowercase()
            )),
        }
    }
    let cases = events
        .tests
        .iter()
        .filter_map(|test| Some((test, test.xml.as_ref()?)))
        .flat_map(|(test, xml)| cases_of(&test.label, xml))
        .collect::<Vec<_>>();
    lines.extend(test_times(&events.tests, cases));
    lines
}

/// The test cases that <xml>, the test.xml of <label>, lists with their
/// times. Bazel writes a test.xml of one case named for the target when the
/// test writes none, which says nothing the target's own time does not.
fn cases_of(label: &str, xml: &Path) -> Vec<crate::test_times::TestTime> {
    let Ok(text) = std::fs::read_to_string(xml) else {
        return Vec::new();
    };
    let target = label.trim_start_matches("//").replace(':', "/");
    match crate::test_times::junit_cases(&text) {
        Ok(cases) => cases
            .into_iter()
            .filter(|case| case.name != target && !case.name.ends_with(&format!(" {target}")))
            .collect(),
        Err(why) => {
            crate::output::note(format!("reading the test cases of {label}: {}", why.text()));
            Vec::new()
        }
    }
}

/// The `test times:` lines of <tests>: their count and total time, the
/// slowest targets, and the slowest of <cases> when there are any.
pub fn test_times(
    tests: &[TestTarget],
    mut cases: Vec<crate::test_times::TestTime>,
) -> Vec<String> {
    if tests.is_empty() {
        return Vec::new();
    }
    let seconds = |ms: u64| ms as f64 / 1000.0;
    let total: u64 = tests.iter().map(|test| test.ms).sum();
    let mut lines = vec![format!(
        "test times: {} in {:.1} s in all",
        crate::text::counted(tests.len(), "test target", "test targets"),
        seconds(total)
    )];
    let mut slowest: Vec<&TestTarget> = tests.iter().collect();
    slowest.sort_by_key(|test| std::cmp::Reverse(test.ms));
    for (rank, test) in slowest.iter().take(LISTED).enumerate() {
        lines.push(format!(
            "test times: slowest target {}: {:.1} s {}{}",
            rank + 1,
            seconds(test.ms),
            test.label,
            match test.status.as_str() {
                "PASSED" => String::new(),
                status => format!(" ({})", status.to_lowercase()),
            }
        ));
    }
    cases.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
    for (rank, case) in cases.iter().take(LISTED).enumerate() {
        lines.push(format!(
            "test times: slowest case {}: {:.1} s {}{}",
            rank + 1,
            case.seconds,
            case.name,
            if case.passed { "" } else { " (failed)" }
        ));
    }
    lines
}

/// What builds records of one invocation.
struct Record<'a> {
    invocation: &'a Invocation,
    id: &'a str,
    started_at: i64,
    took: Duration,
    outcome: &'a Outcome,
}

/// Records <record> in the database of the project of the invocation's
/// checkout; a folder in no checkout, or a repo in no project, records
/// nothing.
fn record_here(places: &Places, record: &Record) -> Result<()> {
    let Some(checkout) = Checkout::at_keeping_env(&record.invocation.checkout)? else {
        return Ok(());
    };
    let Some(database) = crate::lists::store::database_of(places, &checkout, None)? else {
        return Ok(());
    };
    let head = crate::git::text(&checkout.top, &["rev-parse", "HEAD"])
        .ok()
        .map(|head| head.trim().to_string());
    let row = crate::bazel_run::Row {
        repo: checkout.repo(),
        checkout: checkout.top.display().to_string(),
        branch: checkout.branch()?,
        head,
        verb: record.invocation.verb.word().to_string(),
        targets: targets(&record.invocation.args),
        priority: priority_number(record.invocation.priority),
        purpose: record.invocation.purpose.word().to_string(),
        invocation_id: record.id.to_string(),
        started_at: record.started_at,
        ms: record.took.as_millis() as i64,
        exit_code: record.outcome.code,
        failed_targets: record.outcome.failed_targets.clone(),
    };
    crate::bazel_run::insert(&database, &row)
}

/// The refusal of `builds <command>`, a command that built or tested before
/// builds ran everything through Bazel, with <more> after it.
pub fn no_longer_builds(command: &str, more: &str) -> Fail {
    Fail::Message(format!(
        "builds {command} no longer builds or tests: run `builds bazel test //<package>:<target> [--test_arg=<name>]` (`builds help`, BAZEL){more}"
    ))
}

/// `builds bazel [--person] [--download] <verb> [<args>...]`: runs the verb
/// in the working folder, at the person's priority with `--person`, else at
/// the priority of the checkout (reservations.rs `priority_of`), and exits
/// with Bazel's code.
pub fn cmd_bazel(args: &crate::args::Args) -> Result<()> {
    let Some((verb, rest)) = args.positional().split_first() else {
        fail!("{}", crate::command::Command::Bazel.usage_text());
    };
    let verb = Verb::of(verb)?;
    let dir = crate::args::current_dir()?;
    let person = args.switch("person");
    let priority = if person {
        Priority::Person
    } else {
        let checkout = Checkout::at_keeping_env(&dir)?;
        crate::reservations::priority_of(&Places::from_env()?, checkout.as_ref())?
    };
    let invocation = Invocation {
        checkout: dir,
        verb,
        args: rest.to_vec(),
        priority,
        purpose: if person {
            Purpose::Person
        } else {
            Purpose::Agent
        },
        download: if args.switch("download") {
            Download::TopLevel
        } else {
            Download::Reports
        },
    };
    match run(&invocation)?.code {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

#[cfg(test)]
#[path = "bazel_tests.rs"]
mod tests;
