//! Temp places for tests: a scratch volume, temporary folders and git
//! checkouts, all under one folder removed when the test ends.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::places::{Places, Rules};
use crate::tool::Tool;

// The integration tests, each a crate of its own, share this file. A unit test
// that makes a socket keeps its volume in a `test_dir`, since a scratch
// folder's path leaves a socket's too few bytes.
#[path = "../tests/test_dir/mod.rs"]
mod test_dir;
pub use test_dir::test_dir;
mod history_dir;
pub use history_dir::HistoryDir;

pub struct Scratch {
    pub dir: PathBuf,
    /// The folder of the token pool of `places` (`token_pool_dir`), named
    /// when the scratch folder is made, since a test may point TMPDIR at a
    /// folder it deletes before the scratch folder drops.
    token_pool: PathBuf,
    /// The token pool of `places`, once the test runs it (`run_token_pool`).
    pool: std::sync::OnceLock<TokenPool>,
}

/// The folder of the token pool of the scratch folder <dir>: a folder named
/// for it in the test run's temporary folder, since the pool's socket's path
/// must be short (`test_dir`), which the scratch folder's is not.
fn token_pool_dir(dir: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut hash);
    std::env::temp_dir()
        .canonicalize()
        .expect("the temp dir resolves")
        .join(format!("tp-{:08x}", hash.finish() as u32))
}

/// An lsof on a machine where no process holds a file the test made and none
/// listens on a port: a listing of every process's files prints none, and a
/// query of a port (`-i`) finds no process, which lsof says by exiting 1.
const QUIET_LSOF: &str = r#"case "$*" in *-i*) exit 1;; esac"#;

/// The folder every scratch folder is in, and the start of its name.
fn scratch_prefix() -> PathBuf {
    std::fs::canonicalize(std::env::temp_dir())
        .expect("the temp dir resolves")
        .join("builds-test-")
}

/// Whether <path> is in a test's scratch folder (`Scratch::new`).
pub fn in_scratch(path: &Path) -> bool {
    path.to_str()
        .zip(scratch_prefix().to_str())
        .is_some_and(|(path, prefix)| path.starts_with(prefix))
}

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        // `cargo test` runs the tests as threads of one process, which share
        // one descriptor table: a child that another test starts holds a copy
        // of every file this test has open, locks included, until it execs,
        // so a lock taken without waiting can read as held. nextest runs each
        // test in a process of its own and sets NEXTEST.
        assert!(
            std::env::var_os("NEXTEST").is_some(),
            "builds' tests run one process each: use `builds cargo nextest run --bin builds -E 'test(/^<module>::/)'`, not `cargo test`"
        );
        crate::db::learn_not_installed();
        let prefix = scratch_prefix().display().to_string();
        let dir = PathBuf::from(format!("{prefix}{name}-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).expect("an old scratch folder is removable");
        }
        std::fs::create_dir_all(&dir).expect("the scratch folder is creatable");
        Scratch {
            token_pool: token_pool_dir(&dir),
            dir,
            pool: std::sync::OnceLock::new(),
        }
    }

    /// Runs the token pool of `places`, with 4 tokens, until the scratch
    /// folder drops, so that the jobs the test runs here join it.
    pub fn run_token_pool(&self) {
        self.pool
            .get_or_init(|| TokenPool::start_at(self.token_pool(), 4));
    }

    /// Where the main checkout of repo <name> is in this scratch folder, where
    /// builds looks for it: `<home>/dev/<name>` of `places`.
    pub fn repo_path(&self, name: &str) -> PathBuf {
        self.dir.join("home").join(crate::host::clone_path(name))
    }

    /// Places that all point inside the scratch folder.
    pub fn places(&self) -> Places {
        let root = self.dir.join("volume");
        let private_tmp = self.dir.join("tmp");
        for dir in [&root, &private_tmp] {
            std::fs::create_dir_all(dir).expect("creatable");
        }
        // The test binary is no builds, so a test's builds program is a
        // script that runs the command after `token --`, taking no token.
        let builds = self.dir.join("token-builds");
        executable(
            &builds,
            "#!/bin/sh\n[ \"$1 $2\" = 'token --' ] || { echo \"wrong arguments: $*\" >&2; exit 2; }\nshift 2\nexec \"$@\"\n",
        );
        Places {
            root,
            home: self.dir.join("home"),
            cargo_home: self.dir.join("cargo"),
            rustup_home: self.dir.join("rustup"),
            cache_home: self.dir.join("cache"),
            private_tmp,
            user_temp: None,
            tmpdir: None,
            uid: unsafe { libc::getuid() },
            lists: self.dir.join("lists"),
            fonts: None,
            preparing: None,
            token_pool: self.token_pool(),
            builds,
        }
    }

    /// The folder of the token pool of this test's places
    /// (`token_pool_dir`). The scratch folder's drop removes it.
    fn token_pool(&self) -> PathBuf {
        self.token_pool.clone()
    }

    /// The test's stand-in system (system.rs): the folder `system` in the
    /// scratch folder, which holds the programs the test writes there with
    /// `stand_in`, and until the test writes its own, an lsof that finds no
    /// process holding a file (`QUIET_LSOF`).
    /// The ssh of the stand-in system (`system`), with its masters in the
    /// scratch folder.
    pub fn ssh(&self) -> crate::host::Ssh {
        self.system().ssh(&self.dir)
    }

    pub fn system(&self) -> crate::system::System {
        let folder = self.dir.join("system");
        if !folder.join("lsof").exists() {
            std::fs::create_dir_all(&folder).expect("the scratch folder is writable");
            self.script("system/lsof", QUIET_LSOF);
            self.script("system/top", AT_REST_TOP);
        }
        crate::system::System::StandIn(folder)
    }

    /// The stand-in system's program <name>, a shell script whose body is
    /// <body>.
    pub fn stand_in(&self, name: &str, body: &str) -> PathBuf {
        self.system();
        self.script(&format!("system/{name}"), body)
    }

    /// Stand-ins for an Xcode older than the first whose builds map paths:
    /// `xcodebuild -version` names it, and `xcrun` finds its clang in a
    /// toolchain folder in the scratch folder. A tree of an app's build then
    /// gets its Xcode settings file (xcode_cache.rs `settings_for`).
    pub fn stand_in_xcode(&self) {
        let clang = self.dir.join("toolchain/usr/bin/clang");
        std::fs::create_dir_all(clang.parent().unwrap()).expect("the scratch folder is writable");
        std::fs::write(&clang, "").expect("the scratch folder is writable");
        self.stand_in(
            "xcodebuild",
            "echo 'Xcode 16.0'\necho 'Build version 16A242d'",
        );
        self.stand_in(
            "xcrun",
            &format!(
                "echo {}",
                crate::host::sh_quote(&clang.display().to_string())
            ),
        );
    }

    /// The stand-in system with this Mac's lsof, for a test of what builds
    /// does with the files the processes it starts hold open: lsof only
    /// reads.
    pub fn with_lsof(&self) -> crate::system::System {
        self.stand_in("lsof", "exec /usr/sbin/lsof \"$@\"");
        self.system()
    }

    /// How the test reaches agent sessions: Claude Code's records in the
    /// scratch home, and the stand-in system's Codex CLI.
    pub fn sessions(&self) -> crate::inbox::Sessions {
        crate::inbox::Sessions::of(&self.places(), &self.system())
    }

    /// A `builds` program that says `builds test` with `builds version`, to
    /// install on a host.
    pub fn builds_program(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let builds = self.dir.join("builds");
        std::fs::write(
            &builds,
            "#!/bin/sh\nif [ \"$1\" = version ]; then echo 'builds test'; else exit 2; fi\n",
        )
        .expect("the scratch folder is writable");
        std::fs::set_permissions(&builds, std::fs::Permissions::from_mode(0o755))
            .expect("the scratch folder is writable");
        builds
    }

    /// A tool whose places are in the scratch folder, and whose reviewer
    /// (`empty_reviewer`) answers every call with an empty answer.
    pub fn tool(&self, floor_gib: u64) -> Tool {
        let mut tool = Tool::new(
            self.places(),
            Rules {
                floor_kib: floor_gib * 1024 * 1024,
                floor_margin_kib: 0,
                hard_floor_kib: 0,
                idle_claim_hours: 2,
            },
            // A builds whose `shots states` finds no component state a change
            // adds, and whose `shots draws` finds every board it is asked
            // about drawn differently.
            self.shots_script("states-shown", "differs"),
            crate::ack::agent::Session::Terminal,
            crate::roots::Changed::default(),
            self.system(),
        )
        .expect("the test's directory exists");
        tool.reviewer = self.empty_reviewer();
        tool
    }

    /// A builds program <name> in the scratch folder: its `shots states`
    /// finds no state, and its `shots draws` says each board and component it
    /// is asked about is <verdict>, `alike` or `differs`.
    pub fn shots_script(&self, name: &str, verdict: &str) -> PathBuf {
        self.script(
            name,
            &format!(
                r#"if [ "$2" = draws ]; then
  while [ $# -gt 0 ]; do
    case "$1" in
      --board) echo "{verdict} board $2"; shift;;
      --component) echo "{verdict} component $2"; shift;;
    esac
    shift
  done
fi
exit 0"#
            ),
        )
    }

    /// The shell script <name> in the scratch folder, whose body is <body>.
    /// It is written to another name and moved into place, so no test runs
    /// it while it is still open for writing.
    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let program = self.dir.join(name);
        let writing = self.dir.join(format!("{name}.writing"));
        std::fs::write(&writing, format!("#!/bin/sh\n{body}\n"))
            .expect("the scratch folder is writable");
        std::fs::set_permissions(&writing, std::fs::Permissions::from_mode(0o755))
            .expect("the scratch folder is writable");
        std::fs::rename(&writing, &program).expect("the scratch folder is writable");
        program
    }

    /// A reviewer stand-in that answers every call with an empty list of
    /// claims, over a rules checkout in the scratch folder that holds no group.
    pub fn empty_reviewer(&self) -> crate::review::Reviewer {
        let program = self.dir.join("empty-reviewer");
        if !program.exists() {
            self.script(
                "empty-reviewer",
                "cat > /dev/null\necho '{\"is_error\": false, \"usage\": {\"input_tokens\": 0, \"output_tokens\": 0}, \"structured_output\": {\"claims\": []}}'",
            );
        }
        // A rules checkout with no group: a review reads nothing in it, so
        // a landing finds the branch needs no review.
        let rules_root = self.dir.join("instructions");
        for folder in ["rules", "projects"] {
            std::fs::create_dir_all(rules_root.join(folder))
                .expect("the scratch folder is writable");
        }
        crate::review::Reviewer {
            program: crate::review::Program::new(program, self.dir.clone()),
            rules_root,
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(self.pool.take());
        for dir in [self.dir.clone(), self.token_pool()] {
            if dir.exists()
                && let Err(error) = crate::owned_tree::remove(&dir)
            {
                eprintln!("leaving {}: {error}", dir.display());
            }
        }
    }
}

/// A token pool that runs in a thread of the test, until the value drops,
/// with the lines it would log kept for the test to read.
pub struct TokenPool {
    /// The pool's folder (`Places::token_pool`).
    pub dir: PathBuf,
    total: u32,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<crate::fail::Result<()>>>,
    lines: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl TokenPool {
    /// A pool of <total> tokens in the folder <dir>, whose path is short
    /// (`test_dir`).
    pub fn start_at(dir: PathBuf, total: u32) -> TokenPool {
        std::fs::create_dir_all(crate::token_pool::jobs_dir(&dir)).unwrap();
        let mut pool = TokenPool {
            dir,
            total,
            stop: Default::default(),
            thread: None,
            lines: Default::default(),
        };
        pool.start();
        pool
    }

    /// Runs the pool's loop on a new listener in a thread of its own.
    fn start(&mut self) {
        let listener =
            crate::token_pool_serve::listen(&crate::token_pool::socket(&self.dir)).unwrap();
        self.stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (dir, total, stop, lines) = (
            self.dir.clone(),
            self.total,
            self.stop.clone(),
            self.lines.clone(),
        );
        self.thread = Some(std::thread::spawn(move || {
            crate::token_pool_serve::run(
                &listener,
                &dir,
                total,
                &mut |line| {
                    lines.lock().unwrap().push(line.to_string());
                    Ok(())
                },
                &|| Ok(crate::host_memory::Pressure::Normal),
                &stop,
            )
        }));
    }

    /// Stops the pool, as the service manager does, and returns once it
    /// ended and closed every connection.
    fn stop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap().unwrap();
        }
    }

    /// Stops the pool and starts a new one in the same folder, as `builds
    /// install` starts a pool of new code: the new pool logs into the same
    /// lines.
    pub fn restart(&mut self) {
        self.stop();
        self.start();
    }

    /// The lines the pool logged so far.
    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    /// The lines the pool logged once <done> holds of them, which the pool
    /// reaches within 10 seconds or the test fails: the pool logs a job's
    /// end once it reads that the job's connection closed, after the job's
    /// thread has ended.
    pub fn lines_once(&self, done: impl Fn(&[String]) -> bool) -> Vec<String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let lines = self.lines();
            if done(&lines) {
                return lines;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the pool logged {lines:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for TokenPool {
    fn drop(&mut self) {
        self.stop();
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// The pid of a process that has exited.
pub fn gone_pid() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

/// Makes a FIFO at <path>.
pub fn fifo(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0, "{path:?}");
}

pub fn git(dir: &Path, args: &[&str]) {
    git_out(dir, args);
}

/// Draws scratch board <name> (`scratch.<name>`) in the worktree <top>, with
/// the repo ignoring scratch boards as each design repo's .gitignore does, so
/// that git sees no change. Gives the file's path from the worktree's top.
pub fn scratch_board(top: &Path, name: &str) -> String {
    let common = git_out(
        top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let info = Path::new(&common).join("info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("exclude"), "design/mocks/scratch.*.dc.html\n").unwrap();
    let path = format!("design/mocks/scratch.{name}.dc.html");
    std::fs::create_dir_all(top.join("design/mocks")).unwrap();
    std::fs::write(top.join(&path), "<x-dc></x-dc>").unwrap();
    let status = git_out(top, &["status", "--porcelain", "-uall"]);
    assert!(
        !status.contains("scratch."),
        "git sees the scratch board: {status}"
    );
    path
}

/// What `git <args>` prints in <dir>, trimmed; fails the test when git fails.
pub fn git_out(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Writes a host's `builds` into <home>'s ~/.local/bin, where host setup
/// installs it: a shell script that says it keeps the host awake when a job's
/// script asks it to, taking no assertion, runs the command of a `token-pool
/// join` with a FIFO's name in `BUILDS_TOKENS`, joining no pool, and runs the
/// lines <body> for every other command.
pub fn host_builds(home: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let bin = crate::links::bin(home);
    std::fs::create_dir_all(&bin).expect("creatable");
    let program = bin.join("builds");
    let hold = format!(
        "[ \"$1\" != {} ] || {{ echo {}; exit 0; }}",
        crate::awake::HOLD_COMMAND,
        crate::held_connection::HELD
    );
    let join = format!(
        "[ \"$1 $2\" != 'token-pool join' ] || {{ while [ \"$1\" != -- ]; do shift; done; shift; {}=/pool/jobs/1.0 exec \"$@\"; }}",
        crate::token_pool_job::VARIABLE
    );
    std::fs::write(&program, format!("#!/bin/sh\n{hold}\n{join}\n{body}\n")).expect("writable");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("the fake builds can be made runnable");
}

/// A repo at <dir> with one commit holding <manifest> as its .build-dirs,
/// and a .gitignore listing its paths, as a repo's own does.
pub fn repo(dir: &Path, manifest: &str) {
    std::fs::create_dir_all(dir).expect("creatable");
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "test"]);
    std::fs::write(dir.join(".build-dirs"), manifest).expect("writable");
    let ignored: Vec<&str> = manifest
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    std::fs::write(dir.join(".gitignore"), ignored.join("\n") + "\n").expect("writable");
    git(dir, &["add", ".build-dirs", ".gitignore"]);
    git(dir, &["commit", "-q", "-m", "Start"]);
}

/// Writes <kib> KiB of incompressible bytes to <path>.
pub fn fill(path: &Path, kib: usize) {
    std::fs::create_dir_all(path.parent().expect("has a folder")).expect("creatable");
    let mut bytes = vec![0u8; kib * 1024];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ kib as u64;
    for byte in bytes.iter_mut() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = state as u8;
    }
    std::fs::write(path, bytes).expect("writable");
}

/// Sets <path>'s modification time <hours> back.
pub fn age(path: &Path, hours: u64) {
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(hours * 3600);
    let file = std::fs::File::open(path).expect("openable");
    file.set_modified(when).expect("settable");
}

/// Sets the time of <dir> and everything in it <hours> back.
pub fn age_all(dir: &Path, hours: u64) {
    for entry in std::fs::read_dir(dir).expect("listable") {
        let path = entry.expect("listable").path();
        if path.is_dir() && !path.is_symlink() {
            age_all(&path, hours);
        } else if !path.is_symlink() {
            age(&path, hours);
        }
    }
    age(dir, hours);
}

/// A socket file at <path> that nothing listens on, as a daemon leaves it
/// after it exits: connecting is refused. The socket is bound and never put
/// to listening. A listener dropped instead stays open in a child another
/// test forks before its exec, and the connection is then accepted.
pub fn stale_socket(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    unsafe {
        let mut address: libc::sockaddr_un = std::mem::zeroed();
        assert!(bytes.len() < address.sun_path.len(), "the socket path fits");
        address.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
            *slot = *byte as libc::c_char;
        }
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        assert!(fd >= 0, "a socket opens");
        let bound = libc::bind(
            fd,
            (&raw const address).cast(),
            std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
        );
        libc::close(fd);
        assert_eq!(bound, 0, "the socket binds");
    }
}

/// Records <session> as a running Claude Code session in <places>' home, as
/// Claude Code does: a record named for a live process, this test's own.
pub fn running_session(places: &crate::places::Places, session: &str) {
    session_started(
        places,
        session,
        (crate::job_claim::now_nanos() / 1_000_000) as i64,
    );
}

/// Like `running_session`, with the record's start time <started_at> in
/// milliseconds.
pub fn session_started(places: &crate::places::Places, session: &str, started_at: i64) {
    let sessions = places.claude_sessions();
    std::fs::create_dir_all(&sessions).expect("creatable");
    let me = std::process::id();
    std::fs::write(
        sessions.join(format!("{me}.json")),
        format!(r#"{{"pid":{me},"sessionId":"{session}","startedAt":{started_at}}}"#),
    )
    .expect("writable");
}

/// The Claude Code sessions that run in <places>' home now.
pub fn running_claude(places: &crate::places::Places) -> Vec<crate::claude_sessions::Running> {
    crate::claude_sessions::running_now(&places.claude_sessions()).expect("readable")
}

/// A session's inbox socket at <path> for a test, served by a thread: it takes
/// one connection, reads it to its end and keeps its lines. Never a real
/// session's socket.
pub struct FakeInbox {
    lines: std::thread::JoinHandle<Vec<String>>,
}

impl FakeInbox {
    pub fn listen(path: &Path) -> FakeInbox {
        let listener = std::os::unix::net::UnixListener::bind(path).expect("the socket binds");
        let lines = std::thread::spawn(move || {
            use std::io::BufRead;
            let (stream, _) = listener.accept().expect("a connection comes");
            std::io::BufReader::new(stream)
                .lines()
                .map(|line| line.expect("a line reads"))
                .collect()
        });
        FakeInbox { lines }
    }

    /// The lines the connection sent, once it has closed.
    pub fn received(self) -> Vec<String> {
        self.lines.join().expect("the inbox thread ends")
    }
}

/// A tokens.json whose stylesheet holds one property, `--tokens: <value>;`.
pub fn tokens_json(value: &str) -> String {
    serde_json::json!({
        "name": "test",
        "color": { "themes": [{ "id": "dark", "name": "Dark" }], "tokens": [] },
        "type": { "families": {}, "groups": [] },
        "spacing": { "tokens": [{ "name": "tokens", "value": value }] },
    })
    .to_string()
}

/// A design system in the worktree at <dir> as the bae repo holds one: its
/// sources (tokens.json, whose stylesheet holds `--tokens: <token>;`, and
/// components/src/bundle.css and bundle.js) and the build-bundle.py that
/// builds the bundles from them, with the bundles ignored by git.
/// design_system writes the bundles too, as a worktree that ran the script
/// has them. A commit of `design` holds the sources and the script only.
pub fn design_system(dir: &Path, token: &str, bundle_css: &str, bundle_js: &str) {
    let system = dir.join("design/system");
    let components = system.join("components");
    std::fs::create_dir_all(components.join("src")).expect("creatable");
    let write = |path: PathBuf, text: &str| std::fs::write(path, text).expect("writable");
    write(
        system.join(".gitignore"),
        "tokens.css\ncomponents/bundle.css\ncomponents/bundle.js\n",
    );
    write(system.join("tokens.json"), &tokens_json(token));
    write(components.join("src/bundle.css"), bundle_css);
    write(components.join("src/bundle.js"), bundle_js);
    write(
        system.join("build-bundle.py"),
        "import pathlib\n\
         components = pathlib.Path(__file__).with_name('components')\n\
         for name in ('bundle.css', 'bundle.js'):\n    \
         (components / name).write_text((components / 'src' / name).read_text())\n",
    );
    write(components.join("bundle.css"), bundle_css);
    write(components.join("bundle.js"), bundle_js);
}

/// Runs <expression> after one of the page's scripts, <script>, in
/// node and returns what it prints as JSON.
pub fn run_script(script: &str, expression: &str) -> serde_json::Value {
    let program = format!("{script}\nconsole.log(JSON.stringify({expression}));");
    let out = std::process::Command::new("node")
        .arg("-e")
        .arg(program)
        .output()
        .expect("these tests run the page's script in node, which must be installed");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The system of a test that runs none of its programs: its stand-in folder
/// holds nothing, so builds refuses each (system.rs).
pub fn no_system() -> crate::system::System {
    crate::system::System::StandIn(PathBuf::from("/nonexistent/builds-test-system"))
}

/// What the stand-in `top` prints: a Mac whose CPU sits 90% idle.
const AT_REST_TOP: &str = "echo 'CPU usage: 5.0% user, 5.0% sys, 90.0% idle'\necho 'CPU usage: 5.0% user, 5.0% sys, 90.0% idle'";

/// A stand-in `top` in the stand-in system folder <dir>, for a probe's CPU
/// reading (system.rs `Program::Top`).
pub fn stand_in_top(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let program = dir.join("top");
    std::fs::write(&program, format!("#!/bin/sh\n{AT_REST_TOP}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The ssh for a test that reaches no host: its store records none, so builds
/// never runs it, and a script it runs on this Mac runs none of the
/// machine's programs of the table (`no_system`).
pub fn no_ssh() -> crate::host::Ssh {
    no_system().ssh(Path::new("/nonexistent"))
}

/// The ssh of the stand-in system whose folder holds <program>, a stand-in
/// named `ssh` (system.rs).
pub fn ssh_at(program: &Path) -> crate::host::Ssh {
    assert_eq!(
        program.file_name(),
        Some(std::ffi::OsStr::new("ssh")),
        "a stand-in system names its ssh `ssh`"
    );
    crate::system::System::StandIn(
        program
            .parent()
            .expect("a program is in a folder")
            .to_path_buf(),
    )
    .ssh(program.parent().expect("a program is in a folder"))
}

/// Writes <text> to the file <path> and makes it runnable.
pub fn executable(path: &Path, text: impl AsRef<[u8]>) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).expect("the scratch folder is writable");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .expect("the scratch folder is writable");
}

/// The ssh of a stand-in system whose folder <dir> holds an `ssh` that runs
/// the shell script <body>.
pub fn ssh_program(dir: &Path, body: &str) -> crate::host::Ssh {
    std::fs::create_dir_all(dir).expect("the scratch folder is writable");
    let program = dir.join("ssh");
    executable(&program, format!("#!/bin/sh\n{body}"));
    ssh_at(&program)
}

/// What a host that is a Mac of one core, with the load <load>, prints for
/// a probe, as a `printf` command.
pub fn probe_answer(load: &str) -> String {
    format!(
        "printf 'os=Darwin\\narch=arm64\\ncores=1\\nload={load} 0 0\\ncpu_used_percent=10\\nfree_kib=900000000\\nmemory_free_percent=80\\nmemory_bytes=16000000000\\nswap_used_mib=0\\nmemory_pressure_level=1\\nprocs=300\\nmax_procs=8000\\n'"
    )
}

/// A program at <path> that prints <said> when it is run with `version`.
pub fn version_program(path: &Path, said: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().expect("a program is in a folder"))
        .expect("the scratch folder is writable");
    std::fs::write(
        path,
        format!("#!/bin/sh\n[ \"$1\" = version ] && echo '{said}'\n"),
    )
    .expect("the scratch folder is writable");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .expect("the scratch folder is writable");
}

/// The builds a build started from, in <dir>, which says `builds <version>`
/// (programs.rs).
pub fn started_builds(dir: &Path, version: &str) -> PathBuf {
    let builds = dir.join("builds");
    version_program(&builds, &format!("builds {version}"));
    builds
}

/// Writes at <program> a stand-in `builds` whose `programs hold -- COMMAND...`
/// runs the command, for a test of steps that run under the build's `builds`
/// (`LocalSteps`).
pub fn write_holding_builds(program: &Path) {
    std::fs::remove_file(program).ok();
    executable(
        program,
        "#!/bin/sh\n[ \"$1 $2 $3\" = \"programs hold --\" ] || { echo \"unexpected builds $*\" >&2; exit 99; }\nshift 3\nexec \"$@\"\n",
    );
}

/// The folder a pin holds.
pub fn pinned(pin: crate::programs::Pin) -> crate::programs::Pinned {
    match pin {
        crate::programs::Pin::Pinned(pinned) => pinned,
        crate::programs::Pin::Replaced(why) => panic!("expected the programs pinned: {why}"),
    }
}

/// The folder of this builds' version in <home>, which the value returned
/// holds, made from a builds in <bin> that says this builds' version.
pub fn pinned_programs(bin: &Path, home: &Path) -> crate::programs::Pinned {
    let version = env!("BUILDS_SOURCE");
    let builds = started_builds(bin, version);
    pinned(crate::programs::pin(home, &builds, version).expect("the scratch folder is writable"))
}

/// A repo `demo` pushed to a bare origin, with `side-1` claimed.
pub fn demo_with_a_side(scratch: &Scratch) -> (Tool, PathBuf) {
    let tool = scratch.tool(0);
    let main = scratch.dir.join("demo");
    repo(&main, "target 1G\n");
    let origin = scratch.dir.join("origin.git");
    let origin_path = origin.display().to_string();
    git(&scratch.dir, &["init", "-q", "--bare", &origin_path]);
    git(&main, &["remote", "add", "origin", &origin_path]);
    git(&main, &["push", "-q", "origin", "main"]);
    crate::worktree::cmd_new(
        &tool,
        &no_ssh(),
        &crate::args::Args::of(
            crate::command::Command::New,
            &[
                main.display().to_string(),
                "--for".to_string(),
                "agent".to_string(),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    let top = scratch.dir.join("demo-worktrees/side-1");
    (tool, top)
}

/// The live rule of <places>, which a test reads at its start and passes down.
pub fn live_rule(places: &Places) -> crate::reservations::Rule {
    crate::reservations::Rule::live(places).unwrap()
}
