//! An app build on another host, end to end: real `builds app-build`
//! processes on a scratch build volume, with a fake ssh (a program that runs
//! the command on this Mac with a second folder as the host's home) and a
//! scratch repo `demo` with a clone in each home. A build of the checkout
//! `demo` runs on the host in that host's job worktree of it,
//! `remote-demo` (remote.rs `claim_on`). Never a real host.

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod common;
mod programs;
mod stand_in;

mod test_dir;
use test_dir::test_dir;

const BUILDS: &str = env!("CARGO_BIN_EXE_builds");

/// The hang step's limit counts from before the host's builds starts, so it
/// covers that start on a loaded Mac too: the step has to be running when the
/// limit passes.
const APP_BUILD: &str = "step mac xcode ./xcode.sh\nstep mac quick ./hello.sh\nstep mac sleepy ./t.sh Sleepy\nstep android hello ./hello.sh\nstep android hang ./hang.sh\nstep android signed ./hello.sh\nhere signed\nlimit hang 10s\ntest android ./t.sh {class}\ntest mac ./t.sh {class}\nopens-windows mac\nresults android out\nmac build ./t.sh Sleepy\nmac app out.app\nmac bundle demo.test\n";

struct World {
    dir: PathBuf,
    source: PathBuf,
    /// The token pools of this Mac and of the hosts, which every step joins.
    pools: Vec<std::process::Child>,
}

fn run(dir: &Path, args: &[&str]) -> Output {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// A host's `builds`: the builds under test, with the host's build volume
/// (`HOST_VOLUME`) as its builds root, as on a host whose build volume is
/// mounted. It first writes each run's arguments to `builds-calls` in the
/// host's home, so a test sees what this Mac had the host do and in what
/// order.
fn host_builds() -> String {
    format!(
        "#!/bin/sh\necho \"$*\" >> \"$HOME/builds-calls\"\nBUILDS_ROOT=\"$BUILDS_VOLUME\" exec '{BUILDS}' \"$@\"\n"
    )
}

/// The host's build volume, a folder of the test's own: short, since the
/// host's token pool listens on a socket in it, whose path has room for about
/// 100 bytes.
const HOST_VOLUME: &str = "hv";

fn script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

impl World {
    fn new(name: &str) -> World {
        // Short: the dashboard's socket path may not pass 104 bytes.
        let dir = test_dir(&format!("br-{name}"));
        // This Mac's clone of demo, in which `builds` claims this Mac's job
        // worktrees (remote.rs `claim_here`).
        let source = dir.join("home/dev/demo");
        let origin = dir.join("origin.git");
        let remote_home = dir.join("remote-home");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(remote_home.join("dev")).unwrap();
        std::fs::create_dir_all(remote_home.join("Library/Android/sdk")).unwrap();
        // This Mac's installed `builds`, which sets up its job worktrees.
        std::fs::create_dir_all(dir.join("home/.local/bin")).unwrap();
        script(
            &dir.join("home/.local/bin/builds"),
            &format!("#!/bin/sh\nexec '{BUILDS}' \"$@\"\n"),
        );
        // The host's `builds`, which sets up its job worktrees.
        std::fs::create_dir_all(remote_home.join(".local/bin")).unwrap();
        std::fs::create_dir_all(dir.join(HOST_VOLUME)).unwrap();
        script(&remote_home.join(".local/bin/builds"), &host_builds());
        std::fs::create_dir_all(dir.join("home")).unwrap();
        programs::programs_folder(&dir.join("home"));
        let system = common::system(&dir);
        stand_in::xcode(&system);
        // Each step runs under `builds programs hold`, which makes the
        // Xcode's toolchain that the build's compiles take tokens in from
        // the toolchain xcrun finds: here an empty one of the test's own.
        let clang = dir.join("toolchain/usr/bin/clang");
        std::fs::create_dir_all(clang.parent().unwrap()).unwrap();
        std::fs::write(&clang, "").unwrap();
        stand_in::stand_in(&system, "xcrun", &format!("echo '{}'", clang.display()));
        std::fs::create_dir_all(dir.join("volume/demo")).unwrap();
        run(&source, &["init", "-q", "-b", "main"]);
        run(&source, &["config", "user.email", "test@example.com"]);
        run(&source, &["config", "user.name", "test"]);
        std::fs::write(source.join(".build-dirs"), "target 1G\n").unwrap();
        std::fs::write(source.join(".gitignore"), "target\nout\n").unwrap();
        std::fs::write(source.join(".app-build"), APP_BUILD).unwrap();
        script(
            &source.join("hello.sh"),
            "#!/bin/sh\necho \"step hello\" >> \"$HOME/builds-calls\"\necho \"hello from $(basename \"$PWD\")\"\necho oops >&2\n",
        );
        script(
            &source.join("hang.sh"),
            "#!/bin/sh\necho $$ > \"$HOME/hang.pid\"\nexec sleep 300\n",
        );
        script(
            &source.join("xcode.sh"),
            "#!/bin/sh\nif [ -e \"$HOME/xcode-broken\" ]; then echo \"A required plugin failed to load. Please ensure system content is up-to-date, try running 'xcodebuild -runFirstLaunch'.\" >&2; exit 70; fi\necho \"built in $(basename \"$HOME\")\"\n",
        );
        script(
            &source.join("t.sh"),
            "#!/bin/sh\nif [ \"$1\" = Sleepy ]; then echo $$ > \"$HOME/sleepy.pid\"; exec sleep 300; fi\nmkdir -p out\necho \"report of $1\" > out/report\necho \"ran $1\"\n[ \"$1\" != Bad ] || exit 4\n",
        );
        run(&source, &["add", "-A"]);
        run(&source, &["commit", "-q", "-m", "Start"]);
        run(
            &dir,
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "main",
                origin.to_str().unwrap(),
            ],
        );
        run(
            &source,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        run(&source, &["push", "-q", "origin", "main"]);
        run(
            &dir,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                remote_home.join("dev/demo").to_str().unwrap(),
            ],
        );
        // The host runs on this Mac, so it reads its display from the
        // stand-in system's ioreg and lsappinfo: whether this Mac's screen is
        // locked never holds a window step. BUILDS_VOLUME names the host's own
        // build volume, not this Mac's.
        script(
            &system.join("ioreg"),
            "#!/bin/sh\necho '\"IOConsoleLocked\" = No'\n",
        );
        stand_in::stand_in(
            &system,
            "lsappinfo",
            r#"echo '"LSDisplayName"="Terminal" "pid"=1'"#,
        );
        // No loginwindow dialog or system alert is on screen, and Automation
        // Mode turns on without a password.
        stand_in::stand_in(&system, "osascript", "exit 0");
        stand_in::stand_in(
            &system,
            "automationmodetool",
            "echo 'This device DOES NOT REQUIRE user authentication to enable Automation Mode.'",
        );
        stand_in::stand_in(&system, "pgrep", "exit 1");
        // A step that opens windows runs under caffeinate, which here only
        // runs the step.
        stand_in::stand_in(
            &system,
            "caffeinate",
            r#"while [ "${1#-}" != "$1" ]; do shift; done; exec "$@""#,
        );
        script(
            &system.join("ssh"),
            &format!(
                r#"#!/bin/sh
while [ $# -gt 0 ]; do
  case "$1" in
    -o|-p|-i|-l) shift 2;;
    -*) shift;;
    *) break;;
  esac
done
shift
home='{home}'
cd "$home" && HOME="$home" BUILDS_VOLUME='{volume}' exec sh -c "$*"
"#,
                home = remote_home.display(),
                volume = dir.join(HOST_VOLUME).display()
            ),
        );
        std::fs::write(dir.join("hosts"), "m1 user@m1 10\n").unwrap();
        let pools = vec![
            pool(&dir, &dir.join("home"), &dir.join("volume")),
            pool(&dir, &remote_home, &dir.join(HOST_VOLUME)),
        ];
        World { dir, source, pools }
    }

    /// A `builds` command with <args>, run in the repo with the world's
    /// volume, home, store and ssh.
    fn builds(&self, args: &[&str]) -> Command {
        let mut command = common::builds(&self.dir);
        command
            .args(args)
            .current_dir(&self.source)
            .env("BUILDS_LISTS", self.dir.join("lists"));
        command
    }

    fn app_build(&self, args: &[&str]) -> Output {
        self.builds(&[&["app-build", "demo"], args].concat())
            .output()
            .unwrap()
    }

    /// Starts `builds <args>`, reading its stderr line by line.
    fn start(&self, args: &[&str]) -> Running {
        let mut child = self
            .builds(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let stderr = child.stderr.take().unwrap();
        let said = Arc::new(Mutex::new(String::new()));
        let (line_sent, lines) = channel();
        let heard = said.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                heard.lock().unwrap().push_str(&format!("{line}\n"));
                if line_sent.send(line).is_err() {
                    break;
                }
            }
        });
        let (status_sent, ended) = channel();
        std::thread::spawn(move || {
            let _ = status_sent.send(child.wait().unwrap());
        });
        Running {
            pid,
            lines,
            said,
            ended,
            status: None,
        }
    }

    /// Makes the project store that records demo's app builds.
    fn with_store(&self) {
        let made = self
            .builds(&["lists", "init", "demo", "--repos", "demo", "--by", "person"])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    /// The job worktree of `demo` on host m1.
    fn host_worktree(&self) -> PathBuf {
        self.dir.join("remote-home/dev/demo-worktrees/remote-demo")
    }

    /// What host m1's `builds` was run with, and the steps that ran there,
    /// one line each, in order.
    fn host_calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("remote-home/builds-calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The outcome of each recorded app build run, and the result of each of
    /// its steps, oldest first.
    fn recorded_runs(&self) -> Vec<(String, Vec<(String, String)>)> {
        let conn = rusqlite::Connection::open(self.dir.join("lists/demo/builds.sqlite")).unwrap();
        let runs: Vec<(i64, String)> = conn
            .prepare("SELECT id, outcome FROM app_build_runs ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        runs.into_iter()
            .map(|(id, outcome)| {
                let steps = conn
                    .prepare(
                        "SELECT name, result FROM app_build_steps WHERE run_id = ?1 ORDER BY position",
                    )
                    .unwrap()
                    .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                (outcome, steps)
            })
            .collect()
    }
}

/// How long a test waits for what a build prints or does before it fails:
/// less than the 30 seconds after which nextest ends a test
/// (.config/nextest.toml), so that the failure says what the test saw.
const PATIENCE: Duration = Duration::from_secs(20);

/// A builds command the test started, stopped when the test ends however it
/// ends.
struct Running {
    pid: i32,
    /// Each line of its stderr, as it prints it.
    lines: Receiver<String>,
    /// All of its stderr so far.
    said: Arc<Mutex<String>>,
    /// Its exit status, once it has ended.
    ended: Receiver<ExitStatus>,
    status: Option<ExitStatus>,
}

impl Running {
    fn signal(&self, signal: i32) {
        assert_eq!(unsafe { libc::kill(self.pid, signal) }, 0);
    }

    /// What it has printed on stderr so far.
    fn said(&self) -> String {
        self.said.lock().unwrap().clone()
    }

    /// Waits until it prints a line on stderr that holds <text>.
    fn until_said(&self, text: &str) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(text) => return,
                Ok(_) => {}
                Err(_) => panic!("never saw {text:?} in:\n{}", self.said()),
            }
        }
    }

    /// Its exit status once it has ended, or None when it still runs after
    /// <patience>.
    fn ended_within(&mut self, patience: Duration) -> Option<ExitStatus> {
        self.status = self.ended.recv_timeout(patience).ok();
        self.status
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.status.is_none() {
            // SIGTERM: builds passes it to the step it runs, which SIGKILL
            // would leave running.
            unsafe { libc::kill(self.pid, libc::SIGTERM) };
            let _ = self.ended.recv();
        }
    }
}

/// What a step of <build> writes to the FIFO <path>, read as soon as the
/// step writes it; the test fails, with what <build> printed, when no step
/// writes it within `PATIENCE`.
fn read_fifo(path: &Path, build: &Running) -> String {
    let (sent, read) = channel();
    let path = path.to_path_buf();
    std::thread::spawn(move || {
        let _ = sent.send(std::fs::read_to_string(&path).unwrap());
    });
    read.recv_timeout(PATIENCE)
        .unwrap_or_else(|_| panic!("no step wrote to the FIFO:\n{}", build.said()))
}

/// Opens the lock file <path>, taking its lock, or None while a process
/// holds it. The lock lasts as long as the file stays open.
fn try_lock(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .unwrap();
    let taken = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    taken.then_some(file)
}

/// Starts the token pool of the Mac whose home is <home> and builds root is
/// <root>, and waits until it listens.
fn pool(dir: &Path, home: &Path, root: &Path) -> std::process::Child {
    let said = root.join("pool.err");
    let mut child = common::builds(dir)
        .env("HOME", home)
        .env("BUILDS_ROOT", root)
        .args(["token-pool", "serve"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&said).unwrap())
        .spawn()
        .unwrap();
    let socket = root.join(".token-pool/pool.sock");
    let deadline = Instant::now() + PATIENCE;
    while std::os::unix::net::UnixStream::connect(&socket).is_err() {
        let ended = child.try_wait().unwrap();
        assert!(
            ended.is_none() && Instant::now() < deadline,
            "no token pool listens on {} ({ended:?}): {}",
            socket.display(),
            std::fs::read_to_string(&said).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}

impl Drop for World {
    fn drop(&mut self) {
        for pool in &mut self.pools {
            unsafe { libc::kill(pool.id() as i32, libc::SIGTERM) };
            let _ = pool.wait();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_step_runs_in_the_hosts_job_worktree_and_its_output_comes_back_behind_its_name() {
    let world = World::new("step");
    let output = world.app_build(&["main", "hello", "--host", "m1"]);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{out}\n{err}");
    assert!(
        out.contains("[android m1:remote-demo] hello from remote-demo"),
        "{out}"
    );
    assert!(err.contains("[android m1:remote-demo] oops"), "{err}");
    assert!(world.host_worktree().join("hello.sh").exists());
    assert!(
        world
            .dir
            .join("volume/demo/m1:remote-demo/.last-app-build-android")
            .exists(),
        "the build is recorded on this Mac under the tree's name"
    );
}

/// A host whose job worktree of the checkout does not exist yet makes it, and
/// its `builds setup` makes the worktree's build folders, before the build
/// holds the worktree's build guard there and before any step runs: the
/// host's builds holds no guard of a worktree with no build root.
#[test]
fn a_new_job_worktree_on_a_host_has_its_build_folders_before_the_guard_and_the_steps() {
    let world = World::new("setup");
    assert!(!world.host_worktree().exists());
    let output = world.app_build(&["main", "hello", "--host", "m1"]);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{out}\n{err}");
    assert!(!err.contains("has no build root"), "{err}");
    let calls = world.host_calls();
    let first = |prefix: &str| {
        calls
            .iter()
            .position(|call| call.starts_with(prefix) && call.contains("remote-demo"))
            .unwrap_or_else(|| panic!("no `{prefix}` call in {calls:?}"))
    };
    let setup = first("setup");
    let guard = first("__hold-guard");
    let step = calls
        .iter()
        .position(|call| call == "step hello")
        .unwrap_or_else(|| panic!("the step never ran: {calls:?}"));
    assert!(setup < guard && guard < step, "{calls:?}");
    assert!(
        world
            .dir
            .join(HOST_VOLUME)
            .join("demo/remote-demo")
            .is_dir()
    );
}

/// An app build whose step runs on a host keeps both Macs awake: this one
/// from the build's start to its end, answering the host's connection while
/// the build uses the host, and the host while the step runs there.
#[test]
fn a_step_on_a_host_keeps_this_mac_and_the_host_awake() {
    let world = World::new("awake");
    let output = world.app_build(&["main", "hello", "--host", "m1"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let record = std::fs::read_to_string(common::system(&world.dir).join("power")).unwrap();
    let lines: Vec<&str> = record.lines().collect();
    let found = |start: &str, parts: &[&str]| {
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with(start) && parts.iter().all(|part| line.contains(part))),
            "no `{start}` line holding {parts:?} in:\n{record}"
        );
    };
    for end in ["take", "release"] {
        found(
            &format!("{end} PreventUserIdleSystemSleep "),
            &["builds: app-build demo main hello"],
        );
        found(
            &format!("{end} NetworkClientActive "),
            &["the android app build of demo on host m1"],
        );
    }
    // The host holds its own assertions for the step, naming its worktree.
    for kind in ["PreventUserIdleSystemSleep", "PreventSystemSleep"] {
        found(&format!("take {kind} "), &["remote-demo"]);
    }
}

/// A host's builds keeps the host awake from before it says so until the
/// process it watches, the script of another Mac's command, ends.
#[test]
fn a_hosts_hold_ends_with_the_process_it_watches() {
    let world = World::new("hold");
    let mut script = Command::new("cat").stdin(Stdio::piped()).spawn().unwrap();
    let mut hold = world
        .builds(&["__hold-awake", &script.id().to_string(), "a command"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    BufReader::new(hold.stdout.take().unwrap())
        .read_line(&mut said)
        .unwrap();
    assert_eq!(said, "held\n");
    let taken = ["PreventUserIdleSystemSleep", "PreventSystemSleep"]
        .map(|kind| format!("{kind} {} builds: a command\n", hold.id()));
    let (took, released) = (
        taken
            .iter()
            .map(|line| format!("take {line}"))
            .collect::<String>(),
        taken
            .iter()
            .map(|line| format!("release {line}"))
            .collect::<String>(),
    );
    let record = || std::fs::read_to_string(common::system(&world.dir).join("power")).unwrap();
    assert_eq!(record(), took);
    // Its stdin closed, cat ends.
    drop(script.stdin.take());
    script.wait().unwrap();
    assert!(hold.wait().unwrap().success());
    assert_eq!(record(), format!("{took}{released}"));
}

#[test]
fn a_run_of_tests_copies_the_results_back_whether_it_passes_or_fails() {
    let world = World::new("pick");
    let output = world.app_build(&["main", "hello", "--test", "android", "Good", "--host", "m1"]);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{out}\n{err}");
    let report = world.dir.join("volume/demo/m1:remote-demo/out/report");
    assert_eq!(
        std::fs::read_to_string(&report).unwrap(),
        "report of Good\n"
    );
    let output = world.app_build(&[
        "--lane",
        "android",
        "main",
        "--built-ref",
        "main",
        "--test",
        "android",
        "Bad",
        "--host",
        "m1",
    ]);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert!(!output.status.success(), "{out}\n{err}");
    assert!(err.contains("exit 4"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&report).unwrap(),
        "report of Bad\n",
        "the failing run's report came back too"
    );
}

#[test]
fn a_step_past_its_limit_is_stopped_on_the_host() {
    let world = World::new("limit");
    let output = world.app_build(&["main", "hang", "--host", "m1"]);
    let err = text(&output.stderr);
    assert!(!output.status.success(), "{err}");
    assert!(
        err.contains("printed nothing for its limit of 10s"),
        "{err}"
    );
    let pid = std::fs::read_to_string(world.dir.join("remote-home/hang.pid"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert!(!alive(pid), "the step's process on the host is gone");
}

/// Whether process <pid> exists.
fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

#[test]
fn a_step_the_repo_keeps_on_this_mac_never_goes_to_a_host() {
    let world = World::new("here");
    let output = world.app_build(&["main", "signed", "--host", "m1"]);
    let err = text(&output.stderr);
    assert!(!output.status.success(), "{err}");
    assert!(err.contains("stay on this Mac"), "{err}");
    assert!(
        !world.host_worktree().exists(),
        "nothing was sent to the host"
    );
}

/// A mac step that fails because the host's Xcode cannot start fails there
/// for the host, not the code: builds records the host, and the next mac
/// build passes it over from the start.
#[test]
fn a_build_records_and_then_passes_over_a_host_whose_xcode_cannot_start() {
    let world = World::new("xcode");
    std::fs::write(world.dir.join("remote-home/xcode-broken"), "").unwrap();
    let output = world.app_build(&["main", "xcode", "--host", "m1"]);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert!(!output.status.success(), "{out}\n{err}");
    assert!(
        err.contains("[mac m1:remote-demo] A required plugin failed"),
        "{err}"
    );
    assert!(err.contains("on host m1, its Xcode cannot start"), "{err}");
    let record = world.dir.join("host-xcode-failures/m1");
    assert!(
        std::fs::read_to_string(&record)
            .unwrap()
            .contains("xcodebuild -runFirstLaunch"),
        "the record keeps what xcodebuild said"
    );
    let calls = world.host_calls().len();
    let output = world.app_build(&["main", "xcode", "--host", "m1"]);
    let err = text(&output.stderr);
    assert!(!output.status.success(), "{err}");
    assert_eq!(
        world.host_calls().len(),
        calls,
        "nothing ran on m1 again: {err}"
    );
}

/// A stop signal reaches an app build while it waits between steps for its
/// host's display, which another run holds. The build ends, and builds
/// records the run as stopped.
#[test]
fn a_stop_signal_ends_an_app_build_that_waits_for_its_hosts_display() {
    let world = World::new("sw");
    world.with_store();
    let display = try_lock(&world.dir.join("volume/.app-windows/m1")).unwrap();
    let mut build = world.start(&[
        "app-build",
        "demo",
        "main",
        "quick",
        "--test",
        "mac",
        "Good",
        "--host",
        "m1",
    ]);
    build.until_said("no host has the windows alone free");
    build.signal(libc::SIGTERM);
    let status = build
        .ended_within(Duration::from_secs(20))
        .unwrap_or_else(|| panic!("the build ignored SIGTERM: {}", build.said()));
    assert!(!status.success(), "{}", build.said());
    drop(display);
    assert_eq!(
        world.recorded_runs(),
        vec![(
            "stopped".to_string(),
            vec![("quick".to_string(), "passed".to_string())]
        )]
    );
}

/// A stop signal reaches an app build while a step that opens windows runs
/// on the host. The step's process on the host ends, the host's display lock
/// is free, and builds records the run and the step as stopped.
#[test]
fn a_stop_signal_ends_an_app_builds_step_on_the_host_and_frees_its_locks() {
    let world = World::new("ss");
    world.with_store();
    let pid_fifo = world.dir.join("remote-home/sleepy.pid");
    make_fifo(&pid_fifo);
    let mut build = world.start(&[
        "app-build",
        "demo",
        "main",
        "quick",
        "--test",
        "mac",
        "Sleepy",
        "--host",
        "m1",
    ]);
    let pid = read_fifo(&pid_fifo, &build).trim().parse::<i32>().unwrap();
    build.signal(libc::SIGTERM);
    let status = build
        .ended_within(Duration::from_secs(20))
        .unwrap_or_else(|| panic!("the build ignored SIGTERM: {}", build.said()));
    assert!(!status.success(), "{}", build.said());
    assert!(!alive(pid), "the step's process on the host is gone");
    assert!(
        try_lock(&world.dir.join("volume/.app-windows/m1")).is_some(),
        "the host's display lock is free"
    );
    assert_eq!(
        world.recorded_runs(),
        vec![(
            "stopped".to_string(),
            vec![
                ("quick".to_string(), "passed".to_string()),
                ("test Sleepy".to_string(), "stopped".to_string())
            ]
        )]
    );
}

/// Makes the FIFO <path>, which a step writes its pid to.
fn make_fifo(path: &Path) {
    let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
}

/// A stop signal reaches a build-app while its build runs. The build's
/// process ends, and build-app says the signal stopped it.
#[test]
fn a_stop_signal_ends_a_build_apps_build() {
    let world = World::new("sba");
    world.with_store();
    // The build goes to this Mac on a tie, and runs in its job worktree there
    // with the test's home.
    let pid_fifo = world.dir.join("home/sleepy.pid");
    make_fifo(&pid_fifo);
    let mut build = world.start(&["build-app", "demo", "mac", "main"]);
    let pid = read_fifo(&pid_fifo, &build).trim().parse::<i32>().unwrap();
    build.signal(libc::SIGTERM);
    let status = build
        .ended_within(Duration::from_secs(20))
        .unwrap_or_else(|| panic!("build-app ignored SIGTERM: {}", build.said()));
    // The exit status a shell gives a program that SIGTERM ended.
    assert_eq!(status.code(), Some(128 + libc::SIGTERM), "{}", build.said());
    assert!(
        build.said().contains("stopped on SIGTERM"),
        "{}",
        build.said()
    );
    assert!(!alive(pid), "the build's process is gone");
}
