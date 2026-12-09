//! Runs a command of an app build in a process group of its own, and ends it
//! on a stop signal or a time limit.
//!
//! The command runs in a process group of its own, and SIGTERM, SIGINT and
//! SIGHUP sent to this process are passed on to that whole group, so killing
//! the build stops its command.
//!
//! Those stop signals end the build's whole run, not only the command that
//! runs when one comes. The handler records the signal (`stop_signal`), and
//! every wait of a build ends on it, naming the signal
//! (`refuse_when_stopped`), and a command started after the signal gets it
//! as soon as its group exists. `builds build-app` and each app of an app
//! build install the handler before their first wait
//! (`end_on_stop_signals`), so a stop signal that comes between two steps, or
//! while the command waits, ends the command too.
//!
//! A group of its own is a background group of the terminal, which the kernel
//! stops (SIGTTOU, SIGTTIN) when it sets terminal modes or reads, as Gradle's
//! console does, leaving `wait` waiting for a build that never runs again. So
//! when this process is its terminal's foreground process, the build's group
//! takes the terminal for its run and this process takes it back when the
//! build ends, however it ends. Ctrl-C then reaches the build's group directly.
//! With no terminal on stdin nothing changes.
//!
//! A command run with a time limit (`run_in_group_within`) is stopped when the
//! limit passes: its whole group gets SIGTERM, and SIGKILL for what still runs
//! after `STOP_GRACE` (process.rs `stop_group`). It says `Within::TimedOut` and
//! the caller fails the build.

use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::process::{STOP_GRACE, stop_group};

/// The command's process group, for the signal handlers; 0 when none runs.
static GROUP: AtomicI32 = AtomicI32::new(0);
/// The stop signal this process got (`STOP_SIGNALS`); 0 before it got one.
static STOP_SIGNAL: AtomicI32 = AtomicI32::new(0);
/// Whether this process waits for a host's display to change now
/// (`wait_for_display`), a wait that an install's wake ends.
static DISPLAY_WAIT: AtomicBool = AtomicBool::new(false);
/// Whether an install that changes the format woke this app build
/// (`wake_for_install`) since its hold last read the app builds gate.
static INSTALL_WOKE: AtomicBool = AtomicBool::new(false);

/// The signals that end a build: whoever started it, a terminal or a
/// supervisor wants it to stop.
pub const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// Sends <signal> to the command's process group, when one runs.
extern "C" fn pass_on(signal: libc::c_int) {
    let group = GROUP.load(Ordering::SeqCst);
    if group > 0 {
        // kill is async-signal-safe.
        unsafe { libc::kill(-group, signal) };
    }
}

/// A stop signal: records it, then passes it on to the command's group.
extern "C" fn end_on(signal: libc::c_int) {
    STOP_SIGNAL.store(signal, Ordering::SeqCst);
    pass_on(signal);
}

/// Makes each of `STOP_SIGNALS` end this process's build: the handler records
/// the signal and passes it on to the group of the command that runs.
pub fn end_on_stop_signals() {
    unsafe {
        for signal in STOP_SIGNALS {
            libc::signal(signal, end_on as *const () as libc::sighandler_t);
        }
    }
}

/// The stop signal this process got since `end_on_stop_signals`, if any.
pub fn stop_signal() -> Option<libc::c_int> {
    match STOP_SIGNAL.load(Ordering::SeqCst) {
        0 => None,
        signal => Some(signal),
    }
}

/// The name of <signal>, one of `STOP_SIGNALS`: only the handlers of those
/// signals record one.
pub fn signal_name(signal: libc::c_int) -> &'static str {
    match signal {
        libc::SIGTERM => "SIGTERM",
        libc::SIGINT => "SIGINT",
        libc::SIGHUP => "SIGHUP",
        other => unreachable!("signal {other} is not one of the stop signals"),
    }
}

/// How long a hold waits between its tries (`pause_before_trying_again`).
const TRY_AGAIN_AFTER: &str = "60";

/// Waits a minute between two tries of a held build, as a `sleep` in a group
/// of its own, so that a stop signal fails the build, as for every command
/// `run_in_group` runs.
pub fn pause_before_trying_again() -> Result<()> {
    let mut sleep = Command::new("sleep");
    sleep.arg(TRY_AGAIN_AFTER);
    run_in_group(sleep, "waiting to try again")
}

/// Fails, naming the stop signal and <waiting> (what the build was doing),
/// once this process got a stop signal.
pub fn refuse_when_stopped(waiting: &str) -> Result<()> {
    if let Some(signal) = stop_signal() {
        fail!(
            "the build stopped on {} while it {waiting}",
            signal_name(signal)
        );
    }
    Ok(())
}

/// `install_gate::APPS_WAKE`, which the app build passes on to each of its
/// apps' processes: an install that moves a store or the format waits for the
/// app builds. An app's build that waits for a host's display ends that
/// wait, so its hold reads whether the install waits at once
/// (app_job.rs `AppJob::hold_display`); one that runs a step goes on, and
/// only records the wake.
extern "C" fn wake_for_install(_: libc::c_int) {
    INSTALL_WOKE.store(true, Ordering::SeqCst);
    if DISPLAY_WAIT.load(Ordering::SeqCst) {
        let group = GROUP.load(Ordering::SeqCst);
        if group > 0 {
            // kill is async-signal-safe.
            unsafe { libc::kill(-group, libc::SIGTERM) };
        }
    }
}

/// Makes `install_gate::APPS_WAKE` wake this app's build (`wake_for_install`).
pub fn wake_on_install() -> Result<()> {
    if unsafe {
        libc::signal(
            crate::install_gate::APPS_WAKE,
            wake_for_install as *const () as libc::sighandler_t,
        )
    } == libc::SIG_ERR
    {
        fail!(
            "installing the install wake's handler: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

/// Forgets an install's wake of this build, before the hold reads the app
/// builds gate again (`wake_for_install`).
pub fn clear_install_wake() {
    INSTALL_WOKE.store(false, Ordering::SeqCst);
}

/// Runs <start>, a wait for a host's display to change, in a group of its
/// own as `run_in_group` does, ending it when an install that changes the
/// format wakes this build (`wake_for_install`): the wait then ends as if it
/// had finished, and the hold reads the display and the app builds gate
/// again.
pub fn wait_for_display(start: Command, command: &str) -> Result<()> {
    DISPLAY_WAIT.store(true, Ordering::SeqCst);
    let ran = run_in_group(start, command);
    DISPLAY_WAIT.store(false, Ordering::SeqCst);
    match ran {
        Err(Fail::Exit(code))
            if code == 128 + libc::SIGTERM && INSTALL_WOKE.load(Ordering::SeqCst) =>
        {
            Ok(())
        }
        ran => ran,
    }
}

/// Records <signal>, which a wait's kqueue reported (lock_wake.rs), as its
/// handler does. The kqueue reports a signal once it is sent, which can be
/// before the handler has run on the thread the system picked, so the wait
/// that reads the report records the signal itself.
#[cfg(target_os = "macos")]
pub fn signal_reported(signal: libc::c_int) {
    if STOP_SIGNALS.contains(&signal) {
        STOP_SIGNAL.store(signal, Ordering::SeqCst);
    }
}

/// Whether stdin is a terminal this process is the foreground process of.
fn is_terminal_foreground() -> bool {
    unsafe { libc::isatty(0) == 1 && libc::tcgetpgrp(0) == libc::getpgrp() }
}

/// Makes <group> the terminal's foreground group. Called from a background
/// group, `tcsetpgrp` sends SIGTTOU unless it is blocked, so it is blocked
/// around the call.
fn give_terminal_to(group: libc::pid_t) {
    unsafe {
        let mut blocked = std::mem::zeroed::<libc::sigset_t>();
        let mut before = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut blocked);
        libc::sigaddset(&mut blocked, libc::SIGTTOU);
        libc::sigprocmask(libc::SIG_BLOCK, &blocked, &mut before);
        libc::tcsetpgrp(0, group);
        libc::sigprocmask(libc::SIG_SETMASK, &before, std::ptr::null_mut());
    }
}

/// Gives the terminal back to this process's group when dropped, if it was
/// handed to a build.
struct TerminalReturn(bool);

impl Drop for TerminalReturn {
    fn drop(&mut self) {
        if self.0 {
            give_terminal_to(unsafe { libc::getpgrp() });
        }
    }
}

/// How a command run by `run_in_group_within` ended, when it didn't fail.
#[derive(Debug, PartialEq, Eq)]
pub enum Within {
    Finished,
    /// It ran past its time limit and was killed.
    TimedOut,
}

/// Runs <start> in a process group of its own, passing SIGTERM, SIGINT and
/// SIGHUP on to the whole group and recording them (`stop_signal`), and fails
/// with its exit status.
pub fn run_in_group(start: Command, command: &str) -> Result<()> {
    match run_in_group_within(start, command, None)? {
        Within::Finished => Ok(()),
        Within::TimedOut => unreachable!("a command with no time limit cannot pass it"),
    }
}

/// `run_in_group`, killing the group once <limit> has passed (when there is
/// one) and saying `Within::TimedOut`. A command whose output the run reads
/// (`run_in_group_keeping`) gets <limit> from its last output, not from its
/// start: a command that prints is making progress, and only one that goes
/// quiet for <limit> is stuck.
pub fn run_in_group_within(
    start: Command,
    command: &str,
    limit: Option<Duration>,
) -> Result<Within> {
    run_group(start, command, limit, Keep::default())
}

/// What a command printed, kept as it arrived on both streams.
pub type Captured = Arc<Mutex<Vec<u8>>>;

/// The first line a command printed that holds one of the texts a run
/// watches for, once one has come.
pub type Found = Arc<Mutex<Option<String>>>;

/// A reader that a run gives each whole line of the command's output, from
/// either stream, without its newline.
pub type EachLine = Arc<dyn Fn(&str) + Send + Sync>;

/// What a run keeps of the command's output, which it passes on to this
/// process's own output either way. With nothing to keep, the command writes
/// to this process's output itself.
#[derive(Default)]
pub struct Keep<'a> {
    /// All of it.
    pub all: Option<&'a Captured>,
    /// The first line that holds one of the texts.
    pub line_with: Option<(&'static [&'static str], &'a Found)>,
    /// Each line, given to the reader.
    pub each_line: Option<&'a EachLine>,
    /// What stops the command while it still prints.
    pub overrun: Option<Arc<Overrun>>,
}

/// Why a run stopped its command, with the words of the sample it took first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The watch named an overrun: a test that began and has not ended within
    /// its limit.
    Overrun(String),
    /// The command printed nothing for its limit.
    Quiet(String),
}

/// What a run asks while its command prints, and what it records when it
/// stops the command. The caller keeps a clone to read `stopped` after the
/// run.
#[derive(Clone)]
pub struct OverrunWatch {
    /// Names the overrun once there is one; None for a command with no
    /// time of its work to check.
    pub check: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    stopped: Arc<Mutex<Option<Stopped>>>,
}

impl OverrunWatch {
    pub fn new(check: Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>) -> OverrunWatch {
        OverrunWatch {
            check,
            stopped: Arc::default(),
        }
    }

    /// Why the run stopped the command; None when it did not.
    pub fn stopped(&self) -> Option<Stopped> {
        self.stopped
            .lock()
            .expect("no thread panicked holding it")
            .clone()
    }

    fn stop(&self, why: Stopped) {
        *self.stopped.lock().expect("no thread panicked holding it") = Some(why);
    }
}

/// An `OverrunWatch` with what a run calls when it names an overrun: `sample`
/// keeps where the command's processes wait and says where, and the run then
/// stops the command's group as it does for a quiet one.
pub struct Overrun {
    watch: OverrunWatch,
    sample: Box<dyn Fn() -> String + Send + Sync>,
}

impl Overrun {
    pub fn new(
        watch: &OverrunWatch,
        sample: impl Fn() -> String + Send + Sync + 'static,
    ) -> Overrun {
        Overrun {
            watch: watch.clone(),
            sample: Box::new(sample),
        }
    }
}

/// How often a run asks its `Overrun` whether the command has run past its
/// time.
const OVERRUN_EVERY: Duration = Duration::from_secs(1);

impl Keep<'_> {
    fn anything(&self) -> bool {
        self.all.is_some() || self.line_with.is_some() || self.each_line.is_some()
    }

    /// What reads one stream's lines; None when nothing reads lines.
    fn lines(&self) -> Option<StreamLines> {
        (self.line_with.is_some() || self.each_line.is_some()).then(|| StreamLines {
            watch: self
                .line_with
                .map(|(needles, found)| (needles, found.clone())),
            each: self.each_line.cloned(),
            line: Vec::new(),
        })
    }
}

/// How long to wait, after the command ends, for the end of its output: it
/// may leave a process behind that holds the pipe open.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// How much of a line with no end yet a watch holds. A line this long is not
/// one a watch looks for, so the watch keeps only its last `LINE_TAIL` bytes.
const LINE_LIMIT: usize = 64 * 1024;
const LINE_TAIL: usize = 1024;

/// One stream's lines: a watch for the first line that holds one of its
/// texts, and a reader of each line.
struct StreamLines {
    watch: Option<(&'static [&'static str], Found)>,
    each: Option<EachLine>,
    /// The stream's line so far.
    line: Vec<u8>,
}

impl StreamLines {
    fn feed(&mut self, chunk: &[u8]) {
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                self.end_line();
            } else if self.line.len() > LINE_LIMIT {
                self.line.drain(..self.line.len() - LINE_TAIL);
            }
        }
    }

    /// Looks at the line so far as a whole line and starts the next. A
    /// stream that ended on a newline has no line left to look at.
    fn end_line(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        if let Some((needles, found)) = &self.watch
            && needles.iter().any(|needle| text.contains(needle))
        {
            let mut found = found.lock().expect("no thread panicked holding it");
            if found.is_none() {
                *found = Some(text.trim_end().to_string());
            }
        }
        if let Some(each) = &self.each {
            each(text.trim_end_matches(['\n', '\r']));
        }
        self.line.clear();
    }
}

/// Copies <from> to <to>, keeping what <all> and <watch> ask for; sends on
/// <done> at the end.
fn copy_and_keep(
    mut from: impl std::io::Read,
    mut to: impl std::io::Write,
    all: Option<Captured>,
    mut watch: Option<StreamLines>,
    last_output: Arc<Mutex<Instant>>,
    done: std::sync::mpsc::Sender<()>,
) {
    let mut chunk = [0u8; 8192];
    while let Ok(read) = from.read(&mut chunk) {
        if read == 0 {
            break;
        }
        let _ = to.write_all(&chunk[..read]);
        *last_output.lock().expect("no thread panicked holding it") = Instant::now();
        if let Some(all) = &all {
            all.lock()
                .expect("no thread panicked holding it")
                .extend_from_slice(&chunk[..read]);
        }
        if let Some(watch) = &mut watch {
            watch.feed(&chunk[..read]);
        }
    }
    if let Some(watch) = &mut watch
        && !watch.line.is_empty()
    {
        watch.end_line();
    }
    let _ = done.send(());
}

/// `run_in_group_within`, passing what the command prints on to this
/// process's own output as it arrives and keeping what <keep> asks for.
pub fn run_in_group_keeping(
    start: Command,
    command: &str,
    limit: Option<Duration>,
    keep: Keep,
) -> Result<Within> {
    run_group(start, command, limit, keep)
}

fn run_group(
    mut start: Command,
    command: &str,
    limit: Option<Duration>,
    keep: Keep,
) -> Result<Within> {
    if keep.anything() {
        start.stdout(std::process::Stdio::piped());
        start.stderr(std::process::Stdio::piped());
    }
    // The signals stay blocked until the group is known, so one sent while
    // the command starts is passed on rather than lost; the command starts
    // with them unblocked.
    let mut passed = unsafe { std::mem::zeroed::<libc::sigset_t>() };
    unsafe {
        libc::sigemptyset(&mut passed);
        for signal in STOP_SIGNALS {
            libc::sigaddset(&mut passed, signal);
        }
        libc::sigprocmask(libc::SIG_BLOCK, &passed, std::ptr::null_mut());
    }
    end_on_stop_signals();
    let foreground = is_terminal_foreground();
    start.process_group(0);
    unsafe {
        start.pre_exec(move || {
            // The group exists by now (std makes it before this runs). The
            // terminal goes to it with SIGTTOU blocked, which a background
            // process needs for tcsetpgrp not to stop it.
            if foreground {
                give_terminal_to(libc::getpgrp());
            }
            libc::sigprocmask(libc::SIG_UNBLOCK, &passed, std::ptr::null_mut());
            Ok(())
        });
    }
    // Taken back on every way out of here, a failed spawn included.
    let _terminal = TerminalReturn(foreground);
    let mut child = start.spawn().context(|| format!("running {command}"))?;
    let group = child.id() as i32;
    GROUP.store(group, Ordering::SeqCst);
    let (output_done, output_ended) = channel::<()>();
    let last_output = Arc::new(Mutex::new(Instant::now()));
    let mut copies = 0;
    let all = || keep.all.cloned();
    let watch = || keep.lines();
    if let Some(stdout) = child.stdout.take() {
        let (all, watch, done) = (all(), watch(), output_done.clone());
        let last_output = last_output.clone();
        std::thread::spawn(move || {
            copy_and_keep(
                stdout,
                crate::output::child_stdout(),
                all,
                watch,
                last_output,
                done,
            )
        });
        copies += 1;
    }
    if let Some(stderr) = child.stderr.take() {
        let (all, watch, done) = (all(), watch(), output_done.clone());
        let last_output = last_output.clone();
        std::thread::spawn(move || {
            copy_and_keep(
                stderr,
                crate::output::child_stderr(),
                all,
                watch,
                last_output,
                done,
            )
        });
        copies += 1;
    }
    drop(output_done);
    // An install's wake of a wait for a host's display that came before
    // the group was known stops the wait now.
    if DISPLAY_WAIT.load(Ordering::SeqCst) && INSTALL_WOKE.load(Ordering::SeqCst) {
        unsafe { libc::kill(-group, libc::SIGTERM) };
    }
    if let Some(signal) = stop_signal() {
        unsafe { libc::kill(-group, signal) };
    }
    // Dropping `ended` tells the watcher the command is over. A watcher that
    // stops the group returns once the group is empty or has had SIGKILL:
    // what the leader left behind gets the grace too, since a git among it
    // removes its lock files on SIGTERM, and SIGKILL before it has done so
    // leaves an index.lock that fails every later build in the checkout.
    let (ended, over) = channel::<()>();
    let timed_out = Arc::new(AtomicBool::new(false));
    let overrun = keep.overrun.clone();
    let watcher = limit.map(|limit| {
        let timed_out = timed_out.clone();
        let last_output = last_output.clone();
        std::thread::spawn(move || {
            // Each output moves the end of the wait on, so the command stops
            // only once it has been quiet for <limit>.
            loop {
                let last = *last_output.lock().expect("no thread panicked holding it");
                let quiet = last.elapsed();
                let Some(left) = limit.checked_sub(quiet).filter(|left| !left.is_zero()) else {
                    if let Some(overrun) = &overrun {
                        overrun.watch.stop(Stopped::Quiet((overrun.sample)()));
                    }
                    break;
                };
                let wait = match &overrun {
                    Some(overrun) if overrun.watch.check.is_some() => left.min(OVERRUN_EVERY),
                    _ => left,
                };
                if over.recv_timeout(wait) != Err(RecvTimeoutError::Timeout) {
                    return Ok(());
                }
                if let Some(overrun) = &overrun
                    && let Some(check) = &overrun.watch.check
                    && let Some(what) = check()
                {
                    let sampled = (overrun.sample)();
                    overrun
                        .watch
                        .stop(Stopped::Overrun(format!("{what}; {sampled}")));
                    break;
                }
            }
            timed_out.store(true, Ordering::SeqCst);
            stop_group(group, STOP_GRACE)
        })
    });
    unsafe { libc::sigprocmask(libc::SIG_UNBLOCK, &passed, std::ptr::null_mut()) };
    let waited = child.wait();
    drop(ended);
    for _ in 0..copies {
        if output_ended.recv_timeout(OUTPUT_GRACE).is_err() {
            break;
        }
    }
    let stopped = match watcher {
        Some(watcher) => watcher.join().expect("the watcher does not panic"),
        None => Ok(()),
    };
    let status = waited.context(|| format!("waiting for {command}"))?;
    // The group is gone with its leader's pid free to be reused: no later
    // signal may go to it.
    GROUP.store(0, Ordering::SeqCst);
    stopped?;
    match crate::fail::exit_code(status) {
        _ if timed_out.load(Ordering::SeqCst) => Ok(Within::TimedOut),
        0 => Ok(Within::Finished),
        code => Err(Fail::Exit(code)),
    }
}

/// The script that prints the pid of each Gradle and Kotlin daemon that a
/// job of builds started, which carry the job's reservation id in their
/// environment: the person's own daemons carry none. The brackets keep the
/// script's own command line out of its match.
fn daemons_script() -> String {
    format!(
        "list=$(ps axeww -o pid=,command=) || exit 1\nprintf '%s\\n' \"$list\" | awk '/[G]radleDaemon|[K]otlinCompileDaemon/ && /{}=/ {{print $1}}'",
        crate::reservations::ID_VARIABLE
    )
}

/// The script that stops the daemons `daemons_script` prints.
fn stop_daemons_script() -> String {
    format!(
        "pids=$({}) || exit 1\n[ -z \"$pids\" ] || kill $pids",
        daemons_script()
    )
}

/// Whether a Gradle or Kotlin daemon of builds runs, asked with <run>.
pub fn gradle_daemons_run(run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<bool> {
    run(
        &daemons_script(),
        "looking for the Gradle daemons of builds",
    )
    .map(|pids| !pids.trim().is_empty())
}

/// Stops the Gradle and Kotlin daemons of builds with <run>, on a host where
/// the caller holds their lock exclusively, so no step uses them.
pub fn stop_gradle_daemons(run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<()> {
    run(&stop_daemons_script(), "stopping the unused Gradle daemons").map(|_| ())
}

#[cfg(test)]
#[path = "group_run_tests.rs"]
mod tests;
