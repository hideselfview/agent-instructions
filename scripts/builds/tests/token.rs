//! `builds token` in a job of a real token pool: the test starts
//! `builds token-pool serve` on a build volume of its own with a size file,
//! runs a job under `builds token-pool join`, whose shell script runs
//! `builds token`, and reads the tokens the job holds from
//! `builds token-pool jobs`. The script and the test meet through FIFOs in
//! the test's folder: each side waits in a read until the other writes.

use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

mod common;
mod test_dir;
use test_dir::test_dir;

/// How long a test waits for the pool to count a job's tokens before it
/// fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// A token pool of the test's own, which stops when the value drops.
struct Pool {
    dir: PathBuf,
    child: Child,
}

impl Pool {
    /// Starts a pool of <tokens> tokens for the test whose folder is
    /// <name>, with a FIFO in the folder for each of <fifos>. A job that
    /// joins waits until the pool listens.
    fn start(name: &str, tokens: u32, fifos: &[&str]) -> Pool {
        let dir = test_dir(name);
        let pool_dir = dir.join("volume/.token-pool");
        std::fs::create_dir_all(&pool_dir).unwrap();
        std::fs::write(pool_dir.join("size"), format!("{tokens}\n")).unwrap();
        for fifo in fifos {
            make_fifo(&dir.join(fifo));
        }
        let child = common::builds(&dir)
            .args(["token-pool", "serve"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Pool { dir, child }
    }

    /// A file of the test's folder.
    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Waits until the job's script writes a line to the FIFO <name>, and
    /// returns the line, trimmed.
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.file(name))
            .unwrap()
            .trim()
            .to_string()
    }

    /// Writes a line to the FIFO <name>, once the job's script reads it.
    fn tell(&self, name: &str) {
        std::fs::write(self.file(name), "\n").unwrap();
    }

    /// Starts a job of the pool that runs the shell <script>, which finds
    /// `builds` in `$B` and the test's folder in `$D`.
    fn job(&self, script: &str) -> Child {
        common::builds(&self.dir)
            .args([
                "token-pool",
                "join",
                "--started",
                "1000",
                "--what",
                "job",
                "--",
                "sh",
                "-c",
                script,
            ])
            .env(
                "B",
                std::env::var("CARGO_BIN_EXE_builds").expect("the test run sets it"),
            )
            .env("D", &self.dir)
            .stdin(Stdio::null())
            .spawn()
            .unwrap()
    }

    /// The tokens the pool's jobs hold now.
    fn held(&self) -> u32 {
        let out = common::builds(&self.dir)
            .args(["token-pool", "jobs"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let now: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        now["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|job| job["tokens"].as_u64().unwrap() as u32)
            .sum()
    }

    /// Waits until the pool's jobs hold <tokens>. The pool takes a token
    /// back at its next look after the process that held it ends, and says
    /// so to no one, so the test asks it again until it counts them.
    fn wait_held(&self, tokens: u32) {
        let until = Instant::now() + PATIENCE;
        while self.held() != tokens {
            assert!(
                Instant::now() < until,
                "timed out waiting for the job to hold {tokens} tokens"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Makes a FIFO at <path>.
fn make_fifo(path: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    assert_eq!(
        unsafe { libc::mkfifo(name.as_ptr(), 0o600) },
        0,
        "making {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
}

/// A script line that waits until the test writes to the FIFO <name> in
/// `$D`.
fn await_line(name: &str) -> String {
    format!("read line < \"$D/{name}\"")
}

#[test]
fn a_command_runs_on_one_token_that_comes_back_with_its_exit_code() {
    let pool = Pool::start("token-exit", 4, &["started", "go", "code", "end"]);
    let command = format!("echo > \"$D/started\"; {}; exit 7", await_line("go"));
    let mut job = pool.job(&format!(
        "\"$B\" token -- sh -c '{command}'; echo $? > \"$D/code\"; {}",
        await_line("end")
    ));
    pool.read("started");
    assert_eq!(pool.held(), 1);
    pool.tell("go");
    assert_eq!(pool.read("code"), "7");
    pool.wait_held(0);
    pool.tell("end");
    assert!(job.wait().unwrap().success());
}

#[test]
fn a_count_takes_that_many_tokens_at_once() {
    let pool = Pool::start("token-count", 4, &["started", "go", "code", "end"]);
    let command = format!("echo > \"$D/started\"; {}", await_line("go"));
    let mut job = pool.job(&format!(
        "\"$B\" token --count 3 -- sh -c '{command}'; echo $? > \"$D/code\"; {}",
        await_line("end")
    ));
    pool.read("started");
    assert_eq!(pool.held(), 3);
    pool.tell("go");
    assert_eq!(pool.read("code"), "0");
    pool.wait_held(0);
    pool.tell("end");
    assert!(job.wait().unwrap().success());
}

#[test]
fn a_killed_command_returns_its_token_and_gives_128_plus_the_signal() {
    let pool = Pool::start("token-killed", 2, &["code", "end"]);
    let mut job = pool.job(&format!(
        "\"$B\" token -- sh -c 'kill -9 $$'; echo $? > \"$D/code\"; {}",
        await_line("end")
    ));
    assert_eq!(pool.read("code"), "137");
    pool.wait_held(0);
    pool.tell("end");
    assert!(job.wait().unwrap().success());
}

#[test]
fn a_command_that_does_not_start_returns_its_token() {
    let pool = Pool::start("token-missing", 2, &["code", "end"]);
    let mut job = pool.job(&format!(
        "\"$B\" token -- /no/such/program 2>/dev/null; echo $? > \"$D/code\"; {}",
        await_line("end")
    ));
    assert_eq!(pool.read("code"), "127");
    pool.wait_held(0);
    pool.tell("end");
    assert!(job.wait().unwrap().success());
}

#[test]
fn sigterm_reaches_the_command_first_and_the_token_comes_back() {
    let pool = Pool::start("token-term", 2, &["started", "pid", "code", "end"]);
    // The command waits for a sleep that outlasts the test, which the
    // shell's `wait` leaves at once when SIGTERM comes.
    let command = "sleep 600 & s=$!; trap \"kill $s 2>/dev/null; touch \\\"$D/ended\\\"; exit 0\" TERM; echo > \"$D/started\"; wait $s";
    let mut job = pool.job(&format!(
        "\"$B\" token -- sh -c '{command}' & echo $! > \"$D/pid\"; wait $!; echo $? > \"$D/code\"; {}",
        await_line("end")
    ));
    pool.read("started");
    let pid: i32 = pool.read("pid").parse().unwrap();
    assert_eq!(pool.held(), 1);
    unsafe { libc::kill(pid, libc::SIGTERM) };
    assert_eq!(
        pool.read("code"),
        "0",
        "builds token exits with the command's code"
    );
    assert!(
        pool.file("ended").exists(),
        "the command did not get SIGTERM"
    );
    pool.wait_held(0);
    pool.tell("end");
    assert!(job.wait().unwrap().success());
}

/// The FIFOs of `one_holds_and_one_waits`.
const ONE_HOLDS_AND_ONE_WAITS: [&str; 4] = ["held", "end", "waiter", "waited"];

/// The script of a job in a pool of one token: a first `builds token` holds
/// it until the test writes to `end`, and a second waits for it to run
/// `touch ran`, and writes its process id to `waiter` and its exit code to
/// `waited`.
fn one_holds_and_one_waits() -> String {
    let holder = format!("echo > \"$D/held\"; {}", await_line("end"));
    format!(
        "\"$B\" token -- sh -c '{holder}' & read line < \"$D/held\"; \"$B\" token -- touch \"$D/ran\" & echo $! > \"$D/waiter\"; wait $!; echo $? > \"$D/waited\"; wait"
    )
}

#[test]
fn sigterm_while_waiting_runs_nothing_and_holds_no_token() {
    let pool = Pool::start("token-wait", 1, &ONE_HOLDS_AND_ONE_WAITS);
    let mut job = pool.job(&one_holds_and_one_waits());
    let waiter: i32 = pool.read("waiter").parse().unwrap();
    assert_eq!(pool.held(), 1);
    unsafe { libc::kill(waiter, libc::SIGTERM) };
    assert_eq!(pool.read("waited"), "143");
    assert!(!pool.file("ran").exists());
    assert_eq!(pool.held(), 1, "the holder's token only");
    pool.tell("end");
    assert!(job.wait().unwrap().success());
    assert!(!pool.file("ran").exists());
}

#[test]
fn a_command_waits_for_a_token_and_runs_once_one_comes_back() {
    let pool = Pool::start("token-arrive", 1, &ONE_HOLDS_AND_ONE_WAITS);
    let mut job = pool.job(&one_holds_and_one_waits());
    pool.read("waiter");
    assert!(!pool.file("ran").exists());
    pool.tell("end");
    assert_eq!(pool.read("waited"), "0");
    assert!(pool.file("ran").exists());
    assert!(job.wait().unwrap().success());
}

/// Runs `builds token -- sh -c 'exit 5'` for the test whose folder is
/// <name>, with BUILDS_TOKENS set to <variable>, and checks that the
/// command ran and gave its exit code.
fn runs_with_no_token(name: &str, variable: Option<&str>) {
    let dir = test_dir(name);
    let mut command = common::builds(&dir);
    command
        .args(["token", "--", "sh", "-c", "exit 5"])
        .stderr(Stdio::null());
    if let Some(value) = variable {
        command.env("BUILDS_TOKENS", value);
    }
    assert_eq!(command.status().unwrap().code(), Some(5));
}

#[test]
fn outside_a_job_the_command_runs_with_no_token() {
    runs_with_no_token("token-no-job", None);
}

#[test]
fn with_an_empty_job_fifo_the_command_runs_with_no_token() {
    runs_with_no_token("token-empty-job", Some(""));
}

#[test]
fn with_no_pool_beside_the_job_fifo_the_command_runs_with_no_token() {
    runs_with_no_token("token-no-pool", Some("/no/pool/jobs/1.0"));
}

/// Checks that `builds token <words>` is refused as a bad command line, for
/// the test whose folder is <name>.
fn refused(name: &str, words: &[&str]) {
    let dir = test_dir(name);
    let status = common::builds(&dir)
        .arg("token")
        .args(words)
        .env("BUILDS_TOKENS", "/no/pool/jobs/1.0")
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
}

#[test]
fn no_command_is_refused() {
    refused("token-usage-none", &["--"]);
}

#[test]
fn a_count_of_zero_is_refused() {
    refused("token-usage-zero", &["--count", "0", "--", "true"]);
}

#[test]
fn a_command_with_no_separator_is_refused() {
    refused("token-usage-separator", &["true"]);
}

#[test]
fn a_count_with_no_number_is_refused() {
    refused("token-usage-count", &["--count"]);
}

/// In a pool of one token, a `builds token` that another one's command
/// runs, as a `builds run` inside a job runs its command, runs at once on
/// the outer one's token.
#[test]
fn a_builds_token_inside_another_runs_on_its_token_in_a_full_pool() {
    let pool = Pool::start("token-nested", 1, &["code", "end"]);
    let mut job = pool.job(&format!(
        "\"$B\" token -- \"$B\" token -- touch \"$D/ran\"; echo $? > \"$D/code\"; {}",
        await_line("end")
    ));
    assert_eq!(pool.read("code"), "0");
    assert!(pool.file("ran").exists());
    pool.wait_held(0);
    pool.tell("end");
    assert!(job.wait().unwrap().success());
}
