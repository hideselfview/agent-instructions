//! `builds token` in a job of a real token pool: the test starts
//! `builds token-pool serve` on a build volume of its own with a size file,
//! runs a job under `builds token-pool join`, whose shell script runs
//! `builds token`, and reads the tokens the job holds from
//! `builds token-pool jobs`. The script and the test meet through files in
//! the test's folder.

use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

mod common;
mod test_dir;
use test_dir::test_dir;

/// How long a test waits for a file or a count before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// A token pool of the test's own, which stops when the value drops.
struct Pool {
    dir: PathBuf,
    child: Child,
}

impl Pool {
    /// Starts a pool of <tokens> tokens for the test whose folder is
    /// <name>, and waits until it listens.
    fn start(name: &str, tokens: u32) -> Pool {
        let dir = test_dir(name);
        let pool_dir = dir.join("volume/.token-pool");
        std::fs::create_dir_all(&pool_dir).unwrap();
        std::fs::write(pool_dir.join("size"), format!("{tokens}\n")).unwrap();
        let said = dir.join("pool.err");
        let mut child = common::builds(&dir)
            .args(["token-pool", "serve"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said).unwrap())
            .spawn()
            .unwrap();
        let socket = pool_dir.join("pool.sock");
        let deadline = Instant::now() + PATIENCE;
        while std::os::unix::net::UnixStream::connect(&socket).is_err() {
            let ended = child.try_wait().unwrap();
            assert!(
                ended.is_none() && Instant::now() < deadline,
                "no token pool listens on {} ({ended:?}): {}",
                socket.display(),
                std::fs::read_to_string(&said).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        Pool { dir, child }
    }

    /// A file of the test's folder, where the job's script and the test meet.
    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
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
            .env("B", env!("CARGO_BIN_EXE_builds"))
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

    /// Waits until the pool's jobs hold <tokens>.
    fn wait_held(&self, tokens: u32) {
        wait_for(&format!("the job to hold {tokens} tokens"), || {
            self.held() == tokens
        });
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let until = Instant::now() + PATIENCE;
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits for the file <path>.
fn wait_there(path: &Path) {
    wait_for(&path.display().to_string(), || path.exists());
}

/// Waits for a line in the file <path>, and returns it, trimmed.
fn read_when_there(path: &Path) -> String {
    wait_for(&format!("a line in {}", path.display()), || {
        std::fs::read_to_string(path).is_ok_and(|text| text.ends_with('\n'))
    });
    std::fs::read_to_string(path).unwrap().trim().to_string()
}

/// A script line that waits for the file <name> in `$D`.
fn await_file(name: &str) -> String {
    format!("while [ ! -e \"$D/{name}\" ]; do sleep 0.01; done")
}

#[test]
fn a_command_runs_on_one_token_that_comes_back_with_its_exit_code() {
    let pool = Pool::start("token-exit", 4);
    let command = format!("touch \"$D/started\"; {}; exit 7", await_file("go"));
    let mut job = pool.job(&format!(
        "\"$B\" token -- sh -c '{command}'; echo $? > \"$D/code\"; {}",
        await_file("end")
    ));
    wait_there(&pool.file("started"));
    assert_eq!(pool.held(), 1);
    std::fs::write(pool.file("go"), "").unwrap();
    assert_eq!(read_when_there(&pool.file("code")), "7");
    pool.wait_held(0);
    std::fs::write(pool.file("end"), "").unwrap();
    assert!(job.wait().unwrap().success());
}

#[test]
fn a_count_takes_that_many_tokens_at_once() {
    let pool = Pool::start("token-count", 4);
    let command = format!("touch \"$D/started\"; {}", await_file("go"));
    let mut job = pool.job(&format!(
        "\"$B\" token --count 3 -- sh -c '{command}'; echo $? > \"$D/code\"; {}",
        await_file("end")
    ));
    wait_there(&pool.file("started"));
    assert_eq!(pool.held(), 3);
    std::fs::write(pool.file("go"), "").unwrap();
    assert_eq!(read_when_there(&pool.file("code")), "0");
    pool.wait_held(0);
    std::fs::write(pool.file("end"), "").unwrap();
    assert!(job.wait().unwrap().success());
}

#[test]
fn a_killed_command_returns_its_token_and_gives_128_plus_the_signal() {
    let pool = Pool::start("token-killed", 2);
    let mut job = pool.job(&format!(
        "\"$B\" token -- sh -c 'kill -9 $$'; echo $? > \"$D/code\"; {}",
        await_file("end")
    ));
    assert_eq!(read_when_there(&pool.file("code")), "137");
    pool.wait_held(0);
    std::fs::write(pool.file("end"), "").unwrap();
    assert!(job.wait().unwrap().success());
}

#[test]
fn a_command_that_does_not_start_returns_its_token() {
    let pool = Pool::start("token-missing", 2);
    let mut job = pool.job(&format!(
        "\"$B\" token -- /no/such/program 2>/dev/null; echo $? > \"$D/code\"; {}",
        await_file("end")
    ));
    assert_eq!(read_when_there(&pool.file("code")), "127");
    pool.wait_held(0);
    std::fs::write(pool.file("end"), "").unwrap();
    assert!(job.wait().unwrap().success());
}

#[test]
fn sigterm_reaches_the_command_first_and_the_token_comes_back() {
    let pool = Pool::start("token-term", 2);
    let command = "trap \"touch \\\"$D/ended\\\"; exit 0\" TERM; touch \"$D/started\"; while :; do sleep 0.05; done";
    let mut job = pool.job(&format!(
        "\"$B\" token -- sh -c '{command}' & echo $! > \"$D/pid\"; wait $!; echo $? > \"$D/code\"; {}",
        await_file("end")
    ));
    wait_there(&pool.file("started"));
    assert_eq!(pool.held(), 1);
    let pid: i32 = read_when_there(&pool.file("pid")).parse().unwrap();
    unsafe { libc::kill(pid, libc::SIGTERM) };
    assert_eq!(
        read_when_there(&pool.file("code")),
        "0",
        "builds token exits with the command's code"
    );
    assert!(
        pool.file("ended").exists(),
        "the command did not get SIGTERM"
    );
    pool.wait_held(0);
    std::fs::write(pool.file("end"), "").unwrap();
    assert!(job.wait().unwrap().success());
}

/// The script of a job in a pool of one token: a first `builds token` holds
/// it until the file `end`, and a second waits for it to run `touch ran`,
/// whose process id goes to the file `waiter` and whose exit code to the
/// file `waited`.
fn one_holds_and_one_waits() -> String {
    let holder = format!("touch \"$D/held\"; {}", await_file("end"));
    format!(
        "\"$B\" token -- sh -c '{holder}' & {}; \"$B\" token -- touch \"$D/ran\" & echo $! > \"$D/waiter\"; wait $!; echo $? > \"$D/waited\"; wait",
        await_file("held")
    )
}

#[test]
fn sigterm_while_waiting_runs_nothing_and_holds_no_token() {
    let pool = Pool::start("token-wait", 1);
    let mut job = pool.job(&one_holds_and_one_waits());
    let waiter: i32 = read_when_there(&pool.file("waiter")).parse().unwrap();
    assert_eq!(pool.held(), 1);
    unsafe { libc::kill(waiter, libc::SIGTERM) };
    assert_eq!(read_when_there(&pool.file("waited")), "143");
    assert!(!pool.file("ran").exists());
    assert_eq!(pool.held(), 1, "the holder's token only");
    std::fs::write(pool.file("end"), "").unwrap();
    assert!(job.wait().unwrap().success());
    assert!(!pool.file("ran").exists());
}

#[test]
fn a_command_waits_for_a_token_and_runs_once_one_comes_back() {
    let pool = Pool::start("token-arrive", 1);
    let mut job = pool.job(&one_holds_and_one_waits());
    read_when_there(&pool.file("waiter"));
    assert!(!pool.file("ran").exists());
    std::fs::write(pool.file("end"), "").unwrap();
    assert_eq!(read_when_there(&pool.file("waited")), "0");
    assert!(pool.file("ran").exists());
    assert!(job.wait().unwrap().success());
}

#[test]
fn without_a_pool_the_command_runs_with_no_token() {
    let dir = test_dir("token-none");
    for variable in [None, Some(""), Some("/no/pool/jobs/1.0")] {
        let mut command = common::builds(&dir);
        command
            .args(["token", "--", "sh", "-c", "exit 5"])
            .stderr(Stdio::null());
        if let Some(value) = variable {
            command.env("BUILDS_TOKENS", value);
        }
        assert_eq!(command.status().unwrap().code(), Some(5), "{variable:?}");
    }
}

#[test]
fn a_bad_command_line_is_refused() {
    let dir = test_dir("token-usage");
    for words in [
        &["--"][..],
        &["--count", "0", "--", "true"],
        &["true"],
        &["--count"],
    ] {
        let status = common::builds(&dir)
            .arg("token")
            .args(words)
            .env("BUILDS_TOKENS", "/no/pool/jobs/1.0")
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(2), "{words:?}");
    }
}

/// In a pool of one token, a `builds token` that another one's command
/// runs, as a `builds run` inside a job runs its command, runs at once on
/// the outer one's token.
#[test]
fn a_builds_token_inside_another_runs_on_its_token_in_a_full_pool() {
    let pool = Pool::start("token-nested", 1);
    let mut job = pool.job(&format!(
        "\"$B\" token -- \"$B\" token -- touch \"$D/ran\"; echo $? > \"$D/code\"; {}",
        await_file("end")
    ));
    assert_eq!(read_when_there(&pool.file("code")), "0");
    assert!(pool.file("ran").exists());
    pool.wait_held(0);
    std::fs::write(pool.file("end"), "").unwrap();
    assert!(job.wait().unwrap().success());
}
