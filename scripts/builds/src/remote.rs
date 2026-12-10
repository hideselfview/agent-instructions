//! Running a script on a host over ssh: the transport (`Transport`), the
//! lines that set a script's build root (`root_script`), and the job
//! worktrees that `builds remote run` claimed there (`JOB_WORKTREE_PREFIX`),
//! which checkout.rs still tells from the other worktrees (`Checkout::is_job`). `builds remote run` itself is gone:
//! Bazel's actions run on NativeLink's workers.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::{self, Host, LINUX_ROOT, REMOTE_ROOT, Ssh, VOLUME, sh_quote};
use crate::places::Places;
use crate::process::{STOP_GRACE, stop_group};

/// The prefix of the name of every worktree a job runs in (`pinned_name`).
pub const JOB_WORKTREE_PREFIX: &str = "remote-";

/// The file in a worktree's claim folder (`<worktree>.job`) where the run
/// script records the command that runs there: `<group> <run>`, the id of
/// the command's process group and the run's id (`job_id`). The script
/// removes it once the command has ended and nothing is left in its group,
/// and each host's scan (host_scan.rs) reads it to list the commands that
/// jobs run there.
pub const RUN_FILE: &str = "run";

/// The exit status of ssh when its connection fails, which is also ssh's
/// status when the command it ran exits 255.
pub const SSH_FAILED: i32 = 255;

/// How long a copy may go with no byte moving before `pipe` fails it.
const COPY_STALL: Duration = Duration::from_secs(180);

/// Runs <sender> with its stdout copied into <receiver>'s stdin, and fails,
/// naming <what> and the side that failed with what it printed, unless both
/// succeed. The copy fails when no byte moves for `COPY_STALL`, and when the
/// receiver ends before the sender does; either way it stops both programs.
pub fn pipe(sender: Command, receiver: Command, what: &str) -> Result<()> {
    pipe_within(sender, receiver, what, COPY_STALL)
}

/// What a program that `pipe_within` runs printed on stderr, once it ended,
/// decoded as far as it is text; a failure to read it is said in its place.
fn drain(mut stream: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = std::io::Read::read_to_end(&mut stream, &mut bytes);
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if let Err(error) = read {
            text.push_str(&format!(" [reading its output failed: {error}]"));
        }
        text
    })
}

/// What `pipe_within` hears from the threads that watch the copy.
enum Event {
    /// The carrier ended: the copy is complete, or one end failed.
    Carried,
    Sender(std::io::Result<std::process::ExitStatus>),
    Receiver(std::io::Result<std::process::ExitStatus>),
}

/// Waits on a thread for <child> to end and sends how it ended as <event>.
fn watch(
    mut child: std::process::Child,
    events: std::sync::mpsc::Sender<Event>,
    event: fn(std::io::Result<std::process::ExitStatus>) -> Event,
) {
    std::thread::spawn(move || {
        let _ = events.send(event(child.wait()));
    });
}

/// Stops the process group that the end <pid> of a copy leads.
fn stop(pid: u32) -> Result<()> {
    stop_group(pid as i32, STOP_GRACE)
        .map_err(|error| Fail::Message(format!("stopping the copy: {}", error.text())))
}

/// `pipe` with a stall limit of <stall>. This process carries the bytes
/// itself, so that it sees when none move and holds no copy of the pipe that
/// would keep the sender writing after the receiver is gone.
fn pipe_within(
    mut sender: Command,
    mut receiver: Command,
    what: &str,
    stall: Duration,
) -> Result<()> {
    use std::os::unix::process::CommandExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    // Each program leads its own process group, so stopping it stops what it
    // started too.
    let mut send = sender
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .context(|| format!("starting the copy of {what}"))?;
    let send_pid = send.id();
    let mut receive = match receiver
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
    {
        Ok(receive) => receive,
        Err(error) => {
            stop(send_pid)?;
            let _ = send.wait();
            fail!("starting to receive {what}: {error}");
        }
    };
    let receive_pid = receive.id();
    let send_errors = drain(send.stderr.take().expect("stderr was piped"));
    let receive_errors = drain(receive.stderr.take().expect("stderr was piped"));
    let mut from = send.stdout.take().expect("stdout was piped");
    let mut into = receive.stdin.take().expect("stdin was piped");
    let started = std::time::Instant::now();
    let moved_at = std::sync::Arc::new(AtomicU64::new(0));
    let (events, heard) = std::sync::mpsc::channel();
    watch(send, events.clone(), Event::Sender);
    watch(receive, events.clone(), Event::Receiver);
    let carrier = {
        let moved_at = moved_at.clone();
        std::thread::spawn(move || {
            let mut buffer = vec![0u8; 256 * 1024];
            // A receiver that ended successfully (tar stops at the archive's
            // end marker) takes no more bytes; the sender still ends by
            // itself once its output is read to the end.
            let mut receiver_done = false;
            let outcome = loop {
                let read = match std::io::Read::read(&mut from, &mut buffer) {
                    Ok(0) => break Ok(()),
                    Ok(read) => read,
                    Err(error) => break Err(error),
                };
                if !receiver_done
                    && let Err(error) = std::io::Write::write_all(&mut into, &buffer[..read])
                {
                    if error.kind() != std::io::ErrorKind::BrokenPipe {
                        break Err(error);
                    }
                    receiver_done = true;
                }
                moved_at.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
            };
            // Told before the receiver's stdin closes, since the close is what
            // lets the receiver end.
            let _ = events.send(Event::Carried);
            drop(into);
            outcome
        })
    };
    let (mut carried_done, mut sent, mut received) = (false, None, None);
    let (mut stalled, mut receiver_ended_early) = (false, false);
    let ended = |which: &str, status: std::io::Result<std::process::ExitStatus>| {
        status.map_err(|error| {
            // Stops what is left of the copy; a failure to stop it is said
            // beside the failed wait.
            let stopped: Vec<String> = [send_pid, receive_pid]
                .into_iter()
                .filter_map(|pid| stop(pid).err().map(Fail::text))
                .collect();
            let mut message = format!("waiting for the {which} of {what}: {error}");
            if !stopped.is_empty() {
                message.push_str(&format!(" ({})", stopped.join("; ")));
            }
            Fail::Message(message)
        })
    };
    while !(carried_done && sent.is_some() && received.is_some()) {
        let idle = |at: std::time::Instant| {
            Duration::from_millis(
                at.elapsed().as_millis() as u64 - moved_at.load(Ordering::Relaxed),
            )
        };
        // Once both ends are stopped, only their exits are left to hear.
        let next = if stalled {
            heard
                .recv()
                .map_err(|_| std::sync::mpsc::RecvTimeoutError::Disconnected)
        } else {
            heard.recv_timeout(stall.saturating_sub(idle(started)))
        };
        match next {
            Ok(Event::Carried) => carried_done = true,
            Ok(Event::Sender(status)) => sent = Some(ended("sender", status)?),
            Ok(Event::Receiver(status)) => {
                let status = ended("receiver", status)?;
                received = Some(status);
                if !carried_done && !status.success() {
                    receiver_ended_early = true;
                    stop(send_pid)?;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // The carrier moves bytes without waking this loop, so the
                // limit counts from the last byte it moved.
                if idle(started) >= stall {
                    stalled = true;
                    stop(send_pid)?;
                    stop(receive_pid)?;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                stop(send_pid)?;
                stop(receive_pid)?;
                fail!(
                    "the threads that watch the copy of {what} ended without saying how it ended"
                );
            }
        }
    }
    let carried = carrier.join().expect("the carrier thread does not panic");
    let send_errors = send_errors.join().expect("a drain thread does not panic");
    let receive_errors = receive_errors
        .join()
        .expect("a drain thread does not panic");
    let (sent, received) = (
        sent.expect("sender ended"),
        received.expect("receiver ended"),
    );
    if stalled {
        fail!(
            "copying {what} stopped moving for {}s, so builds stopped both ends (sender {sent}: {}; receiver {received}: {})",
            stall.as_secs(),
            send_errors.trim(),
            receive_errors.trim()
        );
    }
    if receiver_ended_early || (!received.success() && sent.success()) {
        fail!(
            "receiving {what} failed ({received}): {}",
            receive_errors.trim()
        );
    }
    if !sent.success() {
        fail!("copying {what} failed ({sent}): {}", send_errors.trim());
    }
    carried.map_err(|error| Fail::Message(format!("copying {what}: {error}")))
}

/// Unpacks the tar archive <sender> writes on its stdout into <into> on this
/// Mac (`pipe`).
pub fn unpack(sender: Command, into: &Path, what: &str) -> Result<()> {
    let mut tar = Command::new("tar");
    tar.args(["-xf", "-", "-C"]).arg(into);
    pipe(sender, tar, what)
}

/// Where a job's commands run: this Mac, or a host over ssh.
pub struct Transport<'a> {
    pub places: &'a Places,
    pub ssh: &'a Ssh,
    pub host: &'a Host,
}

impl Transport<'_> {
    /// A command that runs <script> with `sh` on the host.
    pub fn command(&self, script: &str) -> Result<Command> {
        let mut command = host::command_at(self.ssh, self.host, script, host::Terminal::None)?;
        if self.host.target.is_none() {
            command.env("HOME", &self.places.home);
            // The claim script's git commands name their own worktrees; a
            // GIT_DIR from the hook this runs in would send them to the
            // hook's repository instead.
            crate::checkout::without_git_variables(&mut command)?;
        }
        Ok(command)
    }

    /// Runs <script> to its end and returns its stdout; a failure names the
    /// host and what the script printed.
    pub fn capture(&self, script: &str, what: &str) -> Result<String> {
        self.capture_command(self.command(script)?, what)
    }

    /// Captures a prepared command, after the caller has configured its launch.
    pub fn capture_command(&self, command: Command, what: &str) -> Result<String> {
        self.ask_command(command, what)?.map_err(Fail::Message)
    }

    /// Runs <script> to its end. The outer error is this Mac's (the command
    /// would not start); the inner one is the host's: the script failed
    /// there, and the text names the host and what the script printed.
    pub fn ask(&self, script: &str, what: &str) -> Result<std::result::Result<String, String>> {
        self.ask_command(self.command(script)?, what)
    }

    fn ask_command(
        &self,
        mut command: Command,
        what: &str,
    ) -> Result<std::result::Result<String, String>> {
        let output = command
            .stdin(Stdio::null())
            .output()
            .context(|| format!("running {what} on host {}", self.host.name))?;
        if !output.status.success() {
            return Ok(Err(format!(
                "{what} failed on host {} ({}): {}",
                self.host.name,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(Ok(String::from_utf8_lossy(&output.stdout).into_owned()))
    }
}

/// The lines that set what every command builds runs on a host needs, so the
/// host's shell needs no setup: the builds root, and a PATH holding cargo,
/// `builds` itself (`~/.local/bin`), Homebrew and the tools there. A Mac with
/// a build volume uses it as its root, as this Mac does; a Mac without one
/// keeps the root in its home, in a folder Spotlight skips; a Linux host
/// keeps it in its home (`LINUX_ROOT`), where the person can mount a disk of
/// its own. They also keep rustup from installing a toolchain, which builds
/// does itself (rust_toolchain.rs). `BUILDS_VOLUME` stands in for `/Volumes/Builds` so tests can name
/// a volume that is there or is not. On this Mac builds already runs with its
/// root and PATH.
pub fn root_script(host: &Host) -> String {
    match host.target {
        Some(_) => format!(
            r#"case "$(uname -s)" in
Darwin) if [ -d "${{BUILDS_VOLUME:-{VOLUME}}}" ]; then BUILDS_ROOT="${{BUILDS_VOLUME:-{VOLUME}}}"; else BUILDS_ROOT="$HOME/{REMOTE_ROOT}"; fi ;;
*) BUILDS_ROOT="$HOME/{LINUX_ROOT}" ;;
esac
export BUILDS_ROOT
export {auto_install}=0
PATH="$HOME/.cargo/bin:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
export PATH
"#,
            auto_install = crate::rust_toolchain::AUTO_INSTALL_VARIABLE,
        ),
        None => String::new(),
    }
}

/// The lines that set `BUILDS_ROOT` to <host>'s builds root: the root
/// `root_script` picks there, or <places>' root on this Mac.
pub fn builds_root_lines(places: &Places, host: &Host) -> String {
    match host.target {
        Some(_) => root_script(host),
        None => local_root_lines(&places.root),
    }
}

/// The line that sets `BUILDS_ROOT` to <root>, this Mac's builds root.
pub fn local_root_lines(root: &Path) -> String {
    format!("BUILDS_ROOT={}\n", sh_quote(&root.display().to_string()))
}

/// A name for one job's ref on a host, unique among the jobs of all processes.
pub fn job_id() -> String {
    format!("{}-{}", std::process::id(), crate::job_claim::now_nanos())
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
