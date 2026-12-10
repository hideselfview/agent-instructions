//! `builds remote run`: runs a command in a worktree of a host's clone of a
//! repo, on a commit sent there, and streams its output back.
//!
//! A job sends the commit to the host's clone as the ref
//! `refs/builds/jobs/<id>` (`git push <target>:dev/<repo>`, never to GitHub),
//! claims the worktree on the host that belongs to the checkout the job comes
//! from (`~/dev/<repo>-worktrees/remote-<checkout's folder name>`, or
//! `remote-<name>.<n>` while another job from that checkout holds it),
//! checks the commit out there and runs the command. builds keeps the
//! worktree between jobs, so its files and build output stay as that
//! checkout's last job left them, until the checkout is gone or no job used
//! it for `BUILDS_UNUSED_DAYS` and `builds prune` removes it
//! (remote_worktrees.rs). When the job ends, however it
//! ends, builds deletes the ref and the claim; when the `builds` process
//! itself is killed first, the next job takes the claim over (job_claim.rs).
//! A stopped `builds remote run` (SIGTERM, SIGINT, SIGHUP) stops the command
//! on the host, and a `builds` process that ends any other way, SIGKILL
//! included, stops it too: the command lives only while its caller holds the
//! command's stdin open (`run_script`). The command's run ends when the
//! command does, even when it leaves processes behind.
//!
//! On this Mac (host `local`) the clone is `~/dev/<repo>`, which already holds
//! the commit, so nothing is pushed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

use crate::awake::KeepAwake;
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::{self, Host, LINUX_ROOT, REMOTE_ROOT, Ssh, VOLUME, clone_path, sh_quote};
use crate::host_platform::Os;
use crate::job_claim::Holders;
use crate::output::note;
use crate::places::Places;
use crate::process::{STOP_GRACE, stop_group};
use crate::rust_toolchain::OnHost;
use crate::setup::Prepare;
use crate::tool::Tool;
use boards::{git, git_text};

/// The refs a job's commit is sent as, in the host's clone.
pub const JOBS_REF: &str = "refs/builds/jobs";

/// The prefix of the name of every worktree a job runs in (`pinned_name`).
pub const JOB_WORKTREE_PREFIX: &str = "remote-";

/// The file in a worktree's claim folder (`<worktree>.job`) where the run
/// script records the command that runs there: `<group> <run>`, the id of
/// the command's process group and the run's id (`job_id`). The script
/// removes it once the command has ended and nothing is left in its group,
/// and each host's scan (host_scan.rs) reads it to list the commands that
/// jobs run there.
pub const RUN_FILE: &str = "run";

/// The exit status builds gives a job a signal stopped.
const STOPPED_EXIT: i32 = 130;

/// The exit status of ssh when its connection fails, which is also ssh's
/// status when the command it ran exits 255.
pub const SSH_FAILED: i32 = 255;

/// Set by the signal handler `stop_on_signals` installs: the person or a
/// parent stopped this command.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// How many commands one process can run on hosts at once (`LIFELINES`).
const LIFELINE_SLOTS: usize = 16;

/// A slot of `LIFELINES` that no `run_command` holds.
const FREE: i32 = -1;

/// A slot of `LIFELINES` that a `run_command` holds with no open descriptor in
/// it: before the command starts, or once its lifeline is cut.
const CLAIMED: i32 = -2;

/// The write ends of the stdin pipes of the commands `run_command` runs: each
/// command's lifeline (`run_script`), one per slot, else `FREE` or `CLAIMED`.
/// A fixed array of atomics, so the signal handler can cut every lifeline.
/// Whoever swaps a descriptor out of its slot closes it (`cut`), so each is
/// closed once.
static LIFELINES: [AtomicI32; LIFELINE_SLOTS] = [const { AtomicI32::new(FREE) }; LIFELINE_SLOTS];

/// Closes the lifeline <slot> holds open, if it holds one, which stops that
/// command on its host. The signal handler calls it, so it makes only
/// async-signal-safe calls.
fn cut(slot: &AtomicI32) {
    let fd = slot.load(Ordering::SeqCst);
    if fd >= 0
        && slot
            .compare_exchange(fd, CLAIMED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    {
        // SAFETY: the exchange made this the only owner of the descriptor.
        unsafe { libc::close(fd) };
    }
}

/// One `run_command`'s slot in `LIFELINES`, from before its command starts
/// until the call ends. Dropping it cuts the lifeline and frees the slot.
struct Lifeline(&'static AtomicI32);

impl Lifeline {
    /// Claims a free slot, or fails when every slot is held.
    fn claim() -> Result<Lifeline> {
        for slot in &LIFELINES {
            if slot
                .compare_exchange(FREE, CLAIMED, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                return Ok(Lifeline(slot));
            }
        }
        fail!(
            "this process already runs {LIFELINE_SLOTS} commands on hosts, the most builds can stop at once"
        )
    }

    /// Puts the command's open lifeline <fd> in the slot. A stop that came
    /// before found nothing here to cut, so this cuts it.
    fn hold(&self, fd: std::os::unix::io::RawFd) {
        self.0.store(fd, Ordering::SeqCst);
        if STOPPED.load(Ordering::SeqCst) {
            cut(self.0);
        }
    }
}

impl Drop for Lifeline {
    fn drop(&mut self) {
        cut(self.0);
        self.0.store(FREE, Ordering::SeqCst);
    }
}

extern "C" fn note_stop(_: libc::c_int) {
    STOPPED.store(true, Ordering::SeqCst);
    for slot in &LIFELINES {
        cut(slot);
    }
}

/// Makes SIGTERM, SIGINT and SIGHUP set `STOPPED` and cut the lifeline of
/// every command `run_command` runs. A caller that does work on the host before the
/// command starts (the send, the claim) calls it first, so a stop during
/// that work stops the command as soon as it starts.
pub fn stop_on_signals() {
    unsafe {
        for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(signal, note_stop as *const () as libc::sighandler_t);
        }
    }
}

/// What a job runs.
#[derive(Debug, PartialEq, Eq)]
pub enum What {
    Ref(String),
    /// HEAD plus the staged files.
    Staged,
    /// HEAD plus every change in the working tree: staged and unstaged edits,
    /// deletions, and the files git does not track and does not ignore. This
    /// is what a build in the checkout compiles, so `builds cargo` sends it.
    Working,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub repo: String,
    pub what: What,
    pub host: Option<String>,
    pub command: Vec<String>,
    /// Whether the host's setup of the worktree prepares it (the repo's
    /// `prepare` programs and tools, setup.rs): `Prepare::No` for a job a
    /// pre-commit hook check started.
    pub prepare: Prepare,
}

pub fn parse(args: &crate::args::Args) -> Result<Request> {
    let refused = || {
        crate::fail::Fail::Message(
            crate::command::Command::Remote(crate::command::remote::Run).usage_text(),
        )
    };
    let words = args.positional();
    let dashes = words
        .iter()
        .position(|arg| arg == "--")
        .ok_or_else(refused)?;
    let (before, command) = (&words[..dashes], &words[dashes + 1..]);
    let (repo, what) = match (before, args.switch("staged"), args.switch("working")) {
        ([repo, reference], false, false) => (repo, What::Ref(reference.clone())),
        ([repo], true, false) => (repo, What::Staged),
        ([repo], false, true) => (repo, What::Working),
        _ => return Err(refused()),
    };
    Ok(Request {
        repo: repo.clone(),
        what,
        host: args.value("host")?.map(str::to_string),
        command: command.to_vec(),
        prepare: Prepare::Yes,
    })
}

/// `git -C <dir>` without the variables a git hook exports for its own
/// repository (`GIT_DIR`, `GIT_INDEX_FILE`, ...): `builds cargo` runs inside
/// the pre-commit hook, and those variables would point git at the hook's
/// index instead of the checkout's files.
fn source_git(dir: &Path) -> Command {
    let mut command = git(dir);
    without_git_variables(&mut command);
    command
}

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
    unpack_with(sender, (into, Links::Refuse), what, pipe)
}

/// Whether tar unpacks through a link in the folder it unpacks into.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Links {
    /// tar's default: a path through a link fails.
    Refuse,
    /// `-P`, for an archive of a worktree's own relative paths unpacked in a
    /// worktree whose build folders are links to the build volume (`builds
    /// setup`), such as `BaeKit/Frameworks`.
    Follow,
}

impl Links {
    /// tar's flags that unpack an archive from stdin this way.
    pub fn extract_flags(self) -> &'static [&'static str] {
        match self {
            Links::Refuse => &["-xf", "-"],
            Links::Follow => &["-xPf", "-"],
        }
    }
}

pub fn unpack_with(
    sender: Command,
    (into, links): (&Path, Links),
    what: &str,
    copy: impl FnOnce(Command, Command, &str) -> Result<()>,
) -> Result<()> {
    let mut tar = Command::new("tar");
    tar.args(links.extract_flags()).arg("-C").arg(into);
    copy(sender, tar, what)
}

/// Removes from <command>'s environment the variables a git hook exports for
/// its own repository (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, ...).
fn without_git_variables(command: &mut Command) {
    static LOCAL: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let names = LOCAL.get_or_init(|| crate::checkout::git_local_env_vars().unwrap_or_default());
    for name in names {
        command.env_remove(name);
    }
}

/// The checkout the job's commit comes from: the one the command runs in when
/// it is a checkout of <repo>, else `~/dev/<repo>`.
fn source_of(places: &Places, repo: &str, what: &What) -> Result<PathBuf> {
    let here = std::env::current_dir().context(|| "reading the working directory".to_string())?;
    if let Some(checkout) = Checkout::at(&here)?
        && checkout.repo() == repo
    {
        return Ok(checkout.top);
    }
    if *what == What::Staged || *what == What::Working {
        fail!(
            "--staged and --working send the files of the checkout the command runs in, and this is not a checkout of {repo}"
        );
    }
    let main = places.home.join(clone_path(repo));
    if !main.join(".git").exists() {
        fail!("{} is no clone of {repo}", main.display());
    }
    Ok(main)
}

/// The commit the job runs: <rev>'s, or a new commit holding the staged
/// files or the whole working tree. The temporary commit moves no ref and
/// nothing in the checkout changes: the working tree's files go into an index
/// file of their own, which is deleted afterwards.
fn commit_of(source: &Path, what: &What) -> Result<String> {
    let text = match what {
        What::Working => {
            let git_dir = git_text(
                source_git(source).args(["rev-parse", "--absolute-git-dir"]),
                "find the checkout's git folder",
            )?;
            let index =
                PathBuf::from(git_dir.trim()).join(format!("builds-job-index-{}", job_id()));
            let tree = working_tree(source, &index);
            let _ = std::fs::remove_file(&index);
            commit_tree(source, &tree?, "builds job: the working tree")?
        }
        What::Ref(rev) => git_text(
            source_git(source).args(["rev-parse", "--verify", &format!("{rev}^{{commit}}")]),
            &format!("resolve {rev}"),
        )?,
        What::Staged => {
            let tree = git_text(
                source_git(source).arg("write-tree"),
                "write the staged files' tree",
            )?;
            commit_tree(source, tree.trim(), "builds job: the staged files")?
        }
    };
    Ok(text.trim().to_string())
}

/// A commit of <tree> on top of HEAD that no ref names.
fn commit_tree(source: &Path, tree: &str, message: &str) -> Result<String> {
    Ok(git_text(
        source_git(source).args([
            "-c",
            "user.name=builds",
            "-c",
            "user.email=builds@localhost",
            "commit-tree",
            tree,
            "-p",
            "HEAD",
            "-m",
            message,
        ]),
        "commit the files to send",
    )?)
}

/// The id of a tree holding what is in the working tree of <source>: HEAD's
/// files, with every tracked file as it is on disk (a deleted one gone) and
/// every untracked file git does not ignore. It is built in <index>, a
/// scratch index file in the checkout's git folder (never in the working
/// tree, where it would count as an untracked file), so the real index, which
/// holds what the person staged, is not touched.
fn working_tree(source: &Path, index: &Path) -> Result<String> {
    let in_index = |args: &[&str], what: &str| {
        git_text(
            source_git(source).env("GIT_INDEX_FILE", index).args(args),
            what,
        )
    };
    in_index(&["read-tree", "HEAD"], "read HEAD into a scratch index")?;
    in_index(&["add", "--all", "--", "."], "add the working tree's files")?;
    Ok(in_index(&["write-tree"], "write the working tree's tree")?
        .trim()
        .to_string())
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
            without_git_variables(&mut command);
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

    /// Sends <sha> to the host's clone as the ref of job <id>; a failure
    /// names the host and what git printed.
    pub fn send(&self, source: &Path, repo: &str, sha: &str, id: &str) -> Result<()> {
        self.push(source, repo, sha, id)?.map_err(Fail::Message)
    }

    /// Sends <sha> to the host's clone as the ref of job <id>. The outer error
    /// is this Mac's; the inner one is the push's, which failed on the way to
    /// the host or there. One send to a host's clone of <repo> runs at a time:
    /// two lanes of one build send the same commit together, and git on the
    /// host fails one of two pushes that receive the same pack at once
    /// ("unable to migrate objects to permanent storage").
    fn push(
        &self,
        source: &Path,
        repo: &str,
        sha: &str,
        id: &str,
    ) -> Result<std::result::Result<(), String>> {
        let Some(target) = &self.host.target else {
            return Ok(Ok(()));
        };
        let folder = self.places.root.join(repo);
        std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
        let _one_at_a_time = crate::flock::lock_creating(
            &folder.join(format!(".send-{}.lock", self.host.name)),
            libc::LOCK_EX,
        )?;
        let output = source_git(source)
            .args(["push", "-q", &format!("{target}:{}", clone_path(repo))])
            .arg(format!("{sha}:{JOBS_REF}/{id}"))
            .env("GIT_SSH_COMMAND", self.ssh.git_command()?)
            .stdin(Stdio::null())
            .output()
            .context(|| "running git push".to_string())?;
        if !output.status.success() {
            return Ok(Err(format!(
                "sending the commit to host {} ({target}) failed: {}",
                self.host.name,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(Ok(()))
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

/// The name of the worktree on a host that jobs from the checkout <source>
/// use: `remote-<the checkout's folder name>`, so each checkout here builds
/// in its own worktree there, whose files and build folders stay as its last
/// job left them. A second job from the same checkout while the first runs
/// takes `remote-<name>.2`, and so on.
pub fn pinned_name(source: &Path) -> Result<String> {
    match source.file_name().and_then(|name| name.to_str()) {
        Some(name) if !name.is_empty() => Ok(format!("{JOB_WORKTREE_PREFIX}{name}")),
        _ => fail!(
            "{} has no folder name to name its worktree on a host",
            source.display()
        ),
    }
}

/// Finds the repo's clone and claims worktree <pinned> for job <id>, or the
/// first free `<pinned>.<n>` while another job holds it, with <sha> checked
/// out in it. A claim whose process <holders> found gone holds nothing: the
/// script removes it and claims that worktree (job_claim.rs). The script
/// then sets the worktree up as `builds new` sets up a side worktree: the
/// host's `builds setup` links the build folders into the host's builds
/// root, and then the repo's `scripts/hooks/post-checkout` runs in it as git
/// runs it for a new worktree (shared files linked from the main
/// checkout). Both run for every job, so a worktree that an earlier job left
/// without its links gets them. builds runs setup itself because a repo with
/// no post-checkout, such as coven, would otherwise build into a real
/// `target` folder in the worktree, outside the build volume and every cap.
/// Prints `worktree=<path>`.
fn claim_script(
    host: &Host,
    repo: &str,
    pinned: &str,
    sha: &str,
    id: &str,
    holders: &Holders,
    prepare: Prepare,
) -> String {
    format!(
        r#"{root}{claims}set -e
clone="$HOME/{clone}"
if [ ! -e "$clone/.git" ]; then echo "no clone of {repo} at $clone" >&2; exit 90; fi
wts="$HOME/dev/{repo}-worktrees"
mkdir -p "$wts"
pinned="$wts"/{pinned}
wt="$pinned"
n=1
until mkdir "$wt.job" 2>/dev/null; do
  gone=$(claim_gone "$wt.job") && release_gone "$wt.job" "$gone" && continue
  n=$((n+1))
  wt="$pinned.$n"
done
echo {id} > "$wt.job/id"
if [ -e "$wt/.git" ]; then
  git -C "$wt" checkout -q --force --detach {sha} && git -C "$wt" clean -fdq
else
  git -C "$clone" worktree add -q --detach "$wt" {sha}
fi || {{ rm -rf "$wt.job"; exit 91; }}
if ! said=$("$HOME/.local/bin/builds" setup {setup_flags}"$wt" 2>&1); then
  echo "builds setup failed in $wt: $said" >&2
  rm -rf "$wt.job"
  exit 94
fi
if [ -x "$wt/scripts/hooks/post-checkout" ]; then
  if ! said=$(cd "$wt" && "$wt/scripts/hooks/post-checkout" 0000000000000000000000000000000000000000 {sha} 1 2>&1); then
    echo "post-checkout failed in $wt: $said" >&2
    rm -rf "$wt.job"
    exit 93
  fi
fi
echo "worktree=$wt""#,
        root = root_script(host),
        claims = holders.script(),
        clone = clone_path(repo),
        repo = repo,
        pinned = sh_quote(pinned),
        sha = sh_quote(sha),
        id = sh_quote(id),
        setup_flags = match prepare {
            Prepare::Yes => "",
            Prepare::No => "--no-prepare ",
        },
    )
}

/// Claims the job worktree <pinned> of this Mac's clone of <repo>, or the
/// first free `<pinned>.<n>`, for a new job, with <sha> checked out and its
/// build folders linked, with the repo's preparing as <prepare> says
/// (`claim_script`), and returns the worktree and the job's id, which
/// `release_here` takes. The clone holds every commit of this Mac's
/// checkouts, so nothing is sent.
pub fn claim_here(
    places: &Places,
    ssh: &Ssh,
    (repo, pinned): (&str, &str),
    sha: &str,
    prepare: Prepare,
) -> Result<(String, String)> {
    let host = Host::local();
    let id = job_id();
    let claimed = Transport {
        places,
        ssh,
        host: &host,
    }
    .capture(
        &claim_script(&host, repo, pinned, sha, &id, &Holders::read()?, prepare),
        "claiming a worktree",
    )?;
    Ok((worktree_in(&claimed)?, id))
}

/// Releases the claim on this Mac's job worktree <worktree> of <repo> that
/// `claim_here` made for job <id>.
pub fn release_here(
    places: &Places,
    ssh: &Ssh,
    repo: &str,
    worktree: &str,
    id: &str,
) -> Result<()> {
    let host = Host::local();
    Transport {
        places,
        ssh,
        host: &host,
    }
    .capture(
        &release_script(repo, Some(worktree), id),
        "releasing the worktree",
    )
    .map(|_| ())
}

/// Who keeps a host that is a Mac awake while a command runs there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// The command's script, which starts a builds on the host that holds
    /// the assertions until the script ends (`awake_script`): a job of
    /// `builds remote run` or `builds cargo`, which has no build around it.
    Script,
    /// The caller, which keeps one connection to the host open for the whole
    /// build that runs the command (awake.rs `keep_host_awake`): a step of an app
    /// build, which `builds remote step` runs.
    Caller,
}

/// Runs <command> in <worktree> as a process group of its own, and exits with
/// the command's exit status as soon as the command ends.
///
/// ssh returns only once nothing on the host holds its output open, and a
/// command can leave processes behind that do (a build daemon, a simulator's
/// helper), some of them in process groups of their own. So the command
/// writes to two FIFOs in the claim folder, never to ssh's output, and a relay
/// for each passes what comes through on to ssh's stdout or stderr. When the
/// command ends, the script stops what is left in its process group and
/// writes a line that marks the end of run <run> to each FIFO, after
/// everything the command wrote. Each relay passes on what came before the
/// marker and exits. A process the command left behind may still hold a
/// FIFO, but nothing holds ssh's output. When the script cannot stop what is
/// left in the group, it says so and fails a command that passed.
///
/// The command lives no longer than its caller wants it to. The script's
/// stdin is the pipe `run_command` holds the only write end of (through ssh on
/// a host), and nothing ever writes to it, so stdin reaches its end only when
/// the caller closes it on a stop signal, when the caller's `builds` process
/// ends, however it ends, SIGKILL included, or when the connection to the
/// host closes. A watcher reads stdin to its end, then stops the command's
/// process group. Once the command has ended, the script stops the watcher.
///
/// On a host reached over ssh, the script makes a temporary folder for the
/// command on the host's build volume, sets TMPDIR to it, and deletes it when
/// the command ends (`run_tmp::remote_setup`).
///
/// While the command runs, the script records its process group and <run>
/// in the claim folder's `RUN_FILE`. It writes the record whole, through a
/// file it then renames, so a reader never sees half of it.
pub fn run_script(
    host: &Host,
    worktree: &str,
    command: &[String],
    run: &str,
    hold: Hold,
) -> String {
    let words: Vec<String> = command.iter().map(|word| sh_quote(word)).collect();
    format!(
        r#"{root}{tmp_setup}# ssh's shell starts with macOS's default of 256 open files, which cargo's
# tests (many stores open at once) exceed; a login shell here has more.
ulimit -n 10240 2>/dev/null || ulimit -n "$(ulimit -Hn)" 2>/dev/null
# The caller's pipe, kept on 5: a shell may give a background job /dev/null
# as its stdin.
exec 5<&0 </dev/null
cd {wt} || exit 92
job={wt}.job
{awake}# The command and the watcher each run in a process group of their own, whose
# id is the pid of its first process. Linux has setsid, which gives one;
# macOS has no setsid, and its sh gives each background job a group of its own
# under job control (set -m). Linux's sh (dash) turns job control off with no
# terminal, which ssh gives none. The script turns job control off once it
# has started the watcher. dash's kill takes no `--`, so each kill below
# names the group as `-<pid>` alone.
if command -v setsid >/dev/null 2>&1; then own_group=setsid; else set -m; own_group=; fi
rm -f "$job/out" "$job/err"
mkfifo "$job/out" "$job/err" || exit 95
end={end}
relay='{{ at = index($0, end); if (at) {{ if (at > 1) print substr($0, 1, at - 1); fflush(); exit }} print; fflush() }}'
LC_ALL=C awk -v end="$end" "$relay" < "$job/out" &
out=$!
LC_ALL=C awk -v end="$end" "$relay" < "$job/err" >&2 &
err=$!
exec 3>"$job/out" 4>"$job/err"
( exec $own_group {words} < /dev/null >&3 2>&4 3>&- 4>&- 5<&- ) &
pid=$!
( exec $own_group sh -c 'cat >/dev/null; kill -TERM "-$1"' sh "$pid" ) <&5 >/dev/null 2>&1 3>&- 4>&- 5<&- &
watcher=$!
# Job control is off again: the groups are made, and sh prints a status line on
# stderr for each background job that ends while it is on.
[ -n "$own_group" ] || set +m
exec 5<&-
if ! said=$( {{ echo "$pid" {run} > "$job/{run_file}.new" && mv "$job/{run_file}.new" "$job/{run_file}"; }} 2>&1 ); then
  echo "builds could not record the command's process group $pid in $job on host {host}, so builds cannot tell that it runs: $said" >&2
fi
wait $pid 2>/dev/null
status=$?
kill -TERM "-$watcher" 2>/dev/null
# Waiting for it here, with stderr silenced, is where sh reports its signal.
wait $watcher 2>/dev/null
# The last process of the group may end at any time, so a SIGTERM that fails
# is a failure only while the group still has one.
if kill -0 "-$pid" 2>/dev/null; then
  if ! said=$(kill -TERM "-$pid" 2>&1) && kill -0 "-$pid" 2>/dev/null; then
    echo "builds could not stop the processes the command left in its process group $pid on host {host}: $said" >&2
    [ $status -eq 0 ] && status=96
  fi
fi
rm -f "$job/{run_file}" "$job/{run_file}.new"
echo "$end" >&3
echo "$end" >&4
exec 3>&- 4>&-
wait $out $err
rm -f "$job/out" "$job/err"
{tmp_cleanup}exit $status"#,
        root = root_script(host),
        awake = match hold {
            Hold::Script => awake_script(host, worktree, command),
            Hold::Caller => String::new(),
        },
        tmp_setup = crate::run_tmp::remote_setup(host, run),
        tmp_cleanup = crate::run_tmp::remote_cleanup(host),
        wt = sh_quote(worktree),
        words = words.join(" "),
        end = sh_quote(&format!("builds-end-of-run-{run}")),
        run = sh_quote(run),
        run_file = RUN_FILE,
        host = host.name,
    )
}

/// The part of `run_script` that keeps a host that is a Mac awake while the
/// script runs <command> in <worktree> for this Mac: a builds there holds the
/// assertion until the script's process ends (awake.rs `hold_while`), and the
/// script goes on only once that builds says it holds it. It comes before the
/// script turns job control on, so the shell reports nothing about that
/// builds. This Mac's own command needs no other: the builds that runs the
/// script holds one.
fn awake_script(host: &Host, worktree: &str, command: &[String]) -> String {
    if host.target.is_none() {
        return String::new();
    }
    let what = format!("`{}` in {worktree}, for another Mac", command.join(" "));
    format!(
        r#"if [ "$(uname -s)" = Darwin ]; then
  rm -f "$job/awake"
  mkfifo "$job/awake" || exit 95
  "$HOME/.local/bin/builds" {hold} "$$" {what} </dev/null >"$job/awake" 2>"$job/awake.err" 5<&- &
  if ! IFS= read -r held <"$job/awake" || [ "$held" != {held} ]; then
    echo "builds could not keep host {host} awake, so it did not run the command: $(cat "$job/awake.err")" >&2
    {tmp_cleanup}exit 98
  fi
  rm -f "$job/awake" "$job/awake.err"
fi
"#,
        hold = crate::awake::HOLD_COMMAND,
        what = sh_quote(&what),
        held = crate::held_connection::HELD,
        host = host.name,
        tmp_cleanup = crate::run_tmp::remote_cleanup(host),
    )
}

/// Releases the worktree's claim and deletes the job's ref. It first sets the
/// worktree folder's modified time to now, which records when the worktree's
/// last job ended for prune (remote_worktrees.rs).
pub fn release_script(repo: &str, worktree: Option<&str>, id: &str) -> String {
    let claim = match worktree {
        Some(worktree) => {
            let worktree = sh_quote(worktree);
            format!("touch {worktree}\nrm -rf {worktree}.job\n")
        }
        None => String::new(),
    };
    format!(
        "{claim}git -C \"$HOME/{clone}\" update-ref -d {JOBS_REF}/{id}",
        clone = clone_path(repo),
        id = id,
    )
}

/// Runs the job's command on the host, passing its output through, and
/// returns its exit status. A stop signal stops the command on the host, and
/// so does the end of this process, by any signal: both close the command's
/// stdin (`run_script`). When <cargo> is given (the command is cargo), builds
/// reads the command's stdout and stderr as they pass through, gives each
/// line to that watch, and also returns how long cargo waited for its file
/// locks (lock_wait.rs). When ssh to a host exits 255, builds says on stderr
/// which sleeps this Mac's power log and the host's record while the command
/// ran (sleeps.rs).
pub fn run_command(
    transport: &Transport,
    worktree: &str,
    command: &[String],
    cargo: Option<&crate::cargo_run_outcome::Watch>,
) -> Result<(i32, Option<Duration>)> {
    run_command_holding(transport, worktree, command, cargo, Hold::Script)
}

/// `run_command`, with <hold> saying who keeps the host awake.
pub fn run_command_holding(
    transport: &Transport,
    worktree: &str,
    command: &[String],
    cargo: Option<&crate::cargo_run_outcome::Watch>,
    hold: Hold,
) -> Result<(i32, Option<Duration>)> {
    let (code, waited, dropped) = run_command_said(transport, worktree, command, cargo, hold)?;
    if let Some(dropped) = dropped {
        note(dropped);
    }
    Ok((code, waited))
}

/// `run_command_holding`, which also returns what builds says about an exit
/// of ssh with status 255 (`sleeps::why_dropped`) instead of saying it.
fn run_command_said(
    transport: &Transport,
    worktree: &str,
    command: &[String],
    cargo: Option<&crate::cargo_run_outcome::Watch>,
    hold: Hold,
) -> Result<(i32, Option<Duration>, Option<String>)> {
    use std::os::unix::io::IntoRawFd;
    use std::os::unix::process::CommandExt;
    stop_on_signals();
    let lifeline = Lifeline::claim()?;
    let run = job_id();
    let started = crate::app_timing::now();
    let cache_port = match crate::shared_cache::read(transport.places)? {
        Some(record) if transport.host.target.is_some() => {
            crate::shared_cache::Role::of(Some(&record), &transport.host.name, Os::Mac)
                .map(|role| role.probe_script())
                .unwrap_or_default()
        }
        _ => String::new(),
    };
    let mut child = transport
        .command(&format!(
            "{cache_port}{}",
            run_script(transport.host, worktree, command, &run, hold)
        ))?
        // The command's lifeline (`run_script`): this process holds the
        // pipe's only write end until the command has ended or a stop signal
        // cuts it (`Lifeline`), and the kernel closes it when this process
        // ends.
        .stdin(Stdio::piped())
        .stdout(if cargo.is_some() {
            Stdio::piped()
        } else {
            crate::output::inherit()
        })
        // ssh's own messages pass through `host::Tail`.
        .stderr(Stdio::piped())
        // Its own process group: a Ctrl-C reaches builds, which stops the
        // command on the host itself.
        .process_group(0)
        .spawn()
        .context(|| format!("running the command on host {}", transport.host.name))?;
    lifeline.hold(child.stdin.take().expect("stdin was piped").into_raw_fd());
    let tail = host::Tail::default();
    let stderr = child.stderr.take().expect("stderr was piped");
    let (timing, copy) = match cargo {
        Some(watch) => (
            Some(crate::lock_wait::relay(
                stderr,
                // The tail sits inside the `Tee`, which keeps the usage line
                // away from the caller and so from the report.
                crate::cargo_run_outcome::Tee::new(
                    tail.wrap(crate::output::child_stderr()),
                    watch.clone(),
                ),
            )),
            None,
        ),
        None => (
            None,
            Some(std::thread::spawn({
                let to = tail.wrap(crate::output::child_stderr());
                move || crate::output::copy_lines(stderr, to, |_| {})
            })),
        ),
    };
    let out = child
        .stdout
        .take()
        .zip(cargo)
        .map(|(stdout, watch)| relay_stdout(stdout, watch.clone()));
    let waited = || {
        if let Some(out) = out {
            out.join().expect("the relay does not panic");
        }
        if let Some(copy) = copy {
            copy.join().expect("the copy does not panic");
        }
        timing.map(|relay| relay.join().expect("the relay does not panic"))
    };
    let status = child.wait();
    let ended = crate::app_timing::now();
    drop(lifeline);
    let status = status.context(|| "waiting for the command".to_string())?;
    let waited = waited();
    if STOPPED.load(Ordering::SeqCst) {
        return Ok((STOPPED_EXIT, waited, None));
    }
    let code = crate::fail::exit_code(status);
    let dropped = (code == SSH_FAILED && transport.host.target.is_some()).then(|| {
        crate::sleeps::why_dropped(transport.ssh, transport.host, started, ended, &tail.said())
    });
    Ok((code, waited, dropped))
}

/// Passes the host's stdout <from> on to this process's stdout, giving each
/// line to <watch>, until the host closes it. A read that fails ends the
/// relay, and a write that fails leaves the rest unprinted while <watch>
/// still reads it; the relay says each.
fn relay_stdout(
    mut from: impl std::io::Read + Send + 'static,
    watch: crate::cargo_run_outcome::Watch,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut to = crate::cargo_run_outcome::Tee::new(crate::output::child_stdout(), watch);
        let mut printing = true;
        let mut chunk = [0u8; 8192];
        loop {
            let read = match from.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    note(format!("reading the command's output stopped: {error}"));
                    break;
                }
            };
            if let Err(error) = to.write_all_watched(&chunk[..read], printing) {
                note(format!("printing the command's output stopped: {error}"));
                printing = false;
            }
        }
    })
}

/// The worktree path the claim script printed.
pub fn worktree_in(output: &str) -> Result<String> {
    match output
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("worktree="))
    {
        Some(path) if !path.is_empty() => Ok(path.to_string()),
        _ => fail!("the host did not say which worktree it claimed: {output:?}"),
    }
}

/// A name for one job's ref on a host, unique among the jobs of all processes.
pub fn job_id() -> String {
    format!("{}-{}", std::process::id(), crate::job_claim::now_nanos())
}

/// A job whose commit is on its host and whose worktree there is claimed:
/// what is left is to run its command (`Job::run`).
pub struct Job<'a> {
    places: &'a Places,
    ssh: &'a Ssh,
    host: Host,
    repo: String,
    command: Vec<String>,
    worktree: String,
    id: String,
    /// Keeps this Mac awake from the job's send until its command has run
    /// and its claim is released (awake.rs).
    _awake: KeepAwake,
}

/// How the start of a job went.
pub enum Start<'a> {
    Started(Box<Job<'a>>),
    /// The host would not take the job: sending its commit or claiming a
    /// worktree failed there, before its command ran. Holds what the host
    /// said; `start_job` has recorded the host as refusing jobs.
    Refused(String),
}

/// A job worktree that `claim_on` claimed on a host: its folder there and
/// the id of the job whose claim and ref hold it.
pub struct Claimed {
    pub worktree: String,
    pub id: String,
}

/// Installs on <host> the toolchain <sha> pins when it lacks it
/// (`rust_toolchain::ensure_on`), copies there this Mac's builds of the
/// checkout <source>'s tools for a job of its working tree that prepares its
/// worktree (<working>), sends <sha> and claims the job worktree of <source>
/// there (`pinned_name`, `claim_script`), and returns the claim. The outer
/// error is this Mac's (making the commit, starting git or ssh, a failed
/// install on the host); the inner one says what the host refused. Whatever
/// the job left on the host when it did not start is removed. A movable
/// cargo run (`start_job`) and an app build on a host (app_remote.rs) both
/// reach a host this way.
pub fn claim_on(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    source: &Path,
    (repo, sha): (&str, &str),
    (prepare, working): (Prepare, bool),
) -> Result<std::result::Result<Claimed, String>> {
    let pinned = pinned_name(source)?;
    let id = job_id();
    let transport = Transport { places, ssh, host };
    let started = (|| -> Result<std::result::Result<String, String>> {
        if let Some(toolchain) = crate::rust_toolchain::at_commit(source, sha)?
            && let OnHost::Unreachable(said) =
                crate::rust_toolchain::ensure_on(&transport, &toolchain)?
        {
            return Ok(Err(said));
        }
        // A hook check copies no tool: `builds setup` copies this Mac's
        // builds to every host. Only the checkout's own files have this
        // Mac's key.
        if prepare == Prepare::Yes && working && !crate::manifest::built_tools(source)?.is_empty() {
            // Each tool's key runs the checkout's toolchain on this Mac.
            crate::rust_toolchain::ensure_in(places, ssh.system(), source, source)?;
            crate::built_tools::send_to(places, ssh, host, source);
        }
        if let Err(said) = transport.push(source, repo, sha, &id)? {
            return Ok(Err(said));
        }
        let claimed = match transport.ask(
            &claim_script(host, repo, &pinned, sha, &id, &Holders::read()?, prepare),
            "claiming a worktree",
        )? {
            Ok(claimed) => claimed,
            Err(said) => return Ok(Err(said)),
        };
        Ok(worktree_in(&claimed).map_err(|error| format!("host {}: {}", host.name, error.text())))
    })();
    let release = || {
        if let Err(release) = transport.capture(
            &release_script(repo, None, &id),
            "removing the job's ref and claim",
        ) {
            note(release.text());
        }
    };
    match started {
        Ok(Ok(worktree)) => Ok(Ok(Claimed { worktree, id })),
        Ok(Err(said)) => {
            release();
            Ok(Err(said))
        }
        Err(error) => {
            release();
            Err(error)
        }
    }
}

/// Claims a worktree for <request> on <host> (`claim_on`). A failure of the
/// host is `Start::Refused`, recorded as refusing jobs, except on this Mac,
/// which never refuses its own jobs.
pub fn start_job<'a>(
    places: &'a Places,
    ssh: &'a Ssh,
    host: &Host,
    source: &Path,
    request: &Request,
) -> Result<Start<'a>> {
    let awake = KeepAwake::for_host(
        &ssh.system().power(),
        host,
        &format!("a job of {}", request.repo),
    )?;
    let sha = commit_of(source, &request.what)?;
    let said = match claim_on(
        places,
        ssh,
        host,
        source,
        (&request.repo, &sha),
        (request.prepare, request.what == What::Working),
    )? {
        Ok(Claimed { worktree, id }) => {
            return Ok(Start::Started(Box::new(Job {
                places,
                ssh,
                host: host.clone(),
                repo: request.repo.clone(),
                command: request.command.clone(),
                worktree,
                id,
                _awake: awake,
            })));
        }
        Err(said) => said,
    };
    if host.target.is_none() {
        fail!("{said}");
    }
    if let Err(error) = host::record_refusal(places, host::Refused::Jobs, &host.name, &said) {
        note(error.text());
    }
    Ok(Start::Refused(said))
}

/// What runs on this Mac once a job's command passes on its host, before the
/// job's worktree goes back: it gets the way to run a shell script there.
pub type AfterPass<'a> = &'a dyn Fn(&dyn Fn(&str) -> Result<Command>) -> Result<()>;

impl Job<'_> {
    /// The name of the host the job runs on.
    pub fn host_name(&self) -> &str {
        &self.host.name
    }

    /// Runs the job's command on its host, passing its output through,
    /// removes the job's ref and claim, and returns the command's exit status.
    pub fn run(self) -> Result<i32> {
        Ok(self.run_with(None, None)?.0)
    }

    /// Runs a cargo command like `run` and also returns how long cargo waited
    /// for its file locks on the host, which builds reads from cargo's
    /// messages as they pass through.
    /// When the command passes, <then> runs before the job's worktree goes
    /// back to the host, with the command that runs a shell script there.
    pub fn run_timing_locks(
        self,
        watch: &crate::cargo_run_outcome::Watch,
        then: AfterPass,
    ) -> Result<(i32, Duration)> {
        let (code, waited) = self.run_with(Some(watch), Some(then))?;
        Ok((
            code,
            waited.expect("run_command relays the command's stderr when it times locks"),
        ))
    }

    /// Removes the job's ref and claim on its host.
    fn release(&self) -> Result<String> {
        Transport {
            places: self.places,
            ssh: self.ssh,
            host: &self.host,
        }
        .capture(
            &release_script(&self.repo, Some(&self.worktree), &self.id),
            "removing the job's ref and claim",
        )
    }

    fn run_with(
        self,
        cargo: Option<&crate::cargo_run_outcome::Watch>,
        then: Option<AfterPass>,
    ) -> Result<(i32, Option<Duration>)> {
        let transport = Transport {
            places: self.places,
            ssh: self.ssh,
            host: &self.host,
        };
        let ran = run_command(&transport, &self.worktree, &self.command, cargo).and_then(|ran| {
            if let (0, Some(then)) = (ran.0, then) {
                then(&|script| transport.command(script))?;
            }
            Ok(ran)
        });
        let released = self.release();
        let ran = match ran {
            Ok(ran) => ran,
            Err(error) => {
                if let Err(release) = released {
                    note(release.text());
                }
                return Err(error);
            }
        };
        if let Err(error) = released {
            if ran.0 == 0 {
                return Err(error);
            }
            note(error.text());
        }
        Ok(ran)
    }
}

/// The host a job runs on, the line that says why `pick_host` picked it, the
/// windows the job reserved there, which it keeps until the value drops, and
/// when and as what it started, by which it joins the host's token pool
/// (`run_picked`).
pub struct Picked {
    pub host: Host,
    pub why: String,
    pub reservation: crate::reservations::Reservation,
    pub started_ms: i64,
    pub what: String,
}

/// Picks the host and reserves the job's place there (reservations.rs): the
/// one named, or of the hosts of this machine's OS above the free-disk floor,
/// the first by room (cargo_place.rs `room_order`) whose windows are free.
/// A job that gets no host waits in line, as <standing> says; <what> names it
/// for the lines that name the jobs. Only one process at a time opens windows
/// on a Mac, and builds cannot tell whether a command opens any, so a job on
/// a Mac also holds the host's windows alone (window_lock.rs) until it ends,
/// and waits for them while an app build's step or another job holds them. A
/// Linux host has no display, so a job there holds none. <job> is the kind of
/// job, for the lines that name the jobs that wait.
pub fn pick_host(
    places: &Places,
    ssh: &Ssh,
    floor_kib: u64,
    named: Option<&str>,
    standing: crate::reservations::Standing,
    (what, worktree): (&str, Option<&str>),
    job: crate::reservations::Job,
) -> Result<Picked> {
    let started_ms = crate::token_pool_job::now_ms();
    let hosts = host::all(places)?;
    let mut skipped = Vec::new();
    let mut candidates: Vec<(Host, host::Probe)> = Vec::new();
    match named {
        Some(name) => {
            let Some(found) = hosts.into_iter().find(|host| host.name == name) else {
                fail!("no host named {name} (`builds host list`)");
            };
            // A named host that does not answer fails the job; nothing falls
            // back to another.
            match host::probe(places, ssh, &found) {
                Ok(probe) => candidates.push((found, probe)),
                Err(error) => fail!("host {name} is not reachable: {error}"),
            }
        }
        None => {
            let here = Os::here();
            for (host, probe) in host::probe_all(places, ssh, hosts) {
                if let Some(why) = host::passed_over(&host, &probe, floor_kib) {
                    skipped.push(why.to_string());
                } else if let Ok(probe) = probe {
                    if probe.platform.os == here {
                        candidates.push((host, probe));
                    } else {
                        skipped.push(format!(
                            "{} runs {}, not {}",
                            host.name,
                            probe.platform.os.word(),
                            here.word()
                        ));
                    }
                }
            }
        }
    }
    if candidates.is_empty() {
        fail!("no host can take the job: {}", skipped.join("; "));
    }
    // A stable sort keeps the order of the hosts on a tie.
    candidates.sort_by_key(|(host, probe)| crate::cargo_place::room_order(host, Some(probe)));
    let hosts: Vec<(Host, u32)> = candidates
        .iter()
        .map(|(host, probe)| (host.clone(), probe.cores))
        .collect();
    // The candidates all run one OS: the named host's, or this machine's.
    let window = candidates
        .iter()
        .all(|(_, probe)| probe.platform.os == Os::Mac)
        .then_some(crate::host_lock::Access::Exclusive);
    let reservation = crate::cargo_place::reserve_among(
        places,
        &hosts,
        (standing, what, worktree),
        (
            job,
            crate::reservations::Things {
                window,
                ..Default::default()
            },
            crate::reservations::Rule::live(places)?,
        ),
        &|words| note(words),
    )?;
    let (host, probe) = candidates
        .into_iter()
        .find(|(host, _)| host.name == reservation.host)
        .expect("the reservation is on a host that was asked");
    let mut why = match named {
        Some(name) => format!("host {name}, named with --host"),
        None => format!(
            "host {}, whose {} cores were {} in use",
            host.name,
            probe.cores,
            probe.cpu_used_percent.map_or(
                "a share it could not measure".to_string(),
                |percent| format!("{percent}%")
            )
        ),
    };
    for skipped in skipped {
        why.push_str(&format!("; {skipped}"));
    }
    Ok(Picked {
        host,
        why,
        reservation,
        started_ms,
        what: what.to_string(),
    })
}

/// Sends the commit to the host <picked> reserved, runs <request>'s command
/// there and cleans up, and returns the command's exit status, inside the
/// reservation as a `builds cargo` run's command runs in its own
/// (cargo_place.rs `host_command`): the command starts once the send and the
/// claim are done; it runs under `nice` unless it is the person's
/// (reservations.rs `Reservation::niced`), carries the reservation's
/// variables (`Reservation::variables`), by which the host counts its
/// processes, and the Gradle daemons they start, as builds' own, and runs
/// joined to the host's token pool (token_pool_job.rs `joined_there`).
pub fn run_picked(
    places: &Places,
    ssh: &Ssh,
    picked: &Picked,
    source: &Path,
    request: Request,
) -> Result<i32> {
    let reservation = &picked.reservation;
    let command = reservation.niced(crate::app_build::with_variables(
        crate::token_pool_job::joined_there(picked.started_ms, &picked.what, None, request.command),
        &reservation.variables(),
    ));
    // A stop during the send or the claim stops the command once it starts.
    stop_on_signals();
    let request = Request { command, ..request };
    match start_job(places, ssh, &picked.host, source, &request)? {
        Start::Started(job) => job.run(),
        // A host that refuses the job fails it, saying what the host said.
        Start::Refused(said) => fail!("{said}"),
    }
}

/// `builds remote step <host> <worktree> -- <command>...`: runs the command in
/// <worktree> on the host, which is a folder there that already holds the
/// files to run on (a job worktree that `app_remote` claimed), and passes its
/// output back. A stop signal stops the command on the host. `builds
/// app-build` runs each step of an app on a host through this, so its time
/// limit stops the step on the host the way it stops one here.
pub fn cmd_step(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let [name, worktree, _dashes, command @ ..] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Remote(crate::command::remote::Step).usage_text()
        );
    };
    let host = host::named(&tool.places, name)?;
    let transport = Transport {
        places: &tool.places,
        ssh,
        host: &host,
    };
    // The app build that runs the step keeps the host awake (`Hold::Caller`).
    match run_command_holding(&transport, worktree, command, None, Hold::Caller)?.0 {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

/// `builds remote run`.
pub fn cmd_run(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let request = parse(args)?;
    let source = source_of(&tool.places, &request.repo, &request.what)?;
    let standing = crate::reservations::Standing::waits(crate::reservations::priority_of(
        &tool.places,
        Checkout::at(&source)?.as_ref(),
    )?);
    let what = format!("builds remote run {}", request.command.join(" "));
    if request.command.is_empty() {
        fail!(
            "{}",
            crate::command::Command::Remote(crate::command::remote::Run).usage_text()
        );
    }
    let picked = pick_host(
        &tool.places,
        ssh,
        tool.rules.passed_over_kib(),
        request.host.as_deref(),
        standing,
        (&what, source.to_str()),
        crate::reservations::Job::Run,
    )?;
    note(picked.why.clone());
    match run_picked(&tool.places, ssh, &picked, &source, request)? {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
