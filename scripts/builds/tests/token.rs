//! `builds token` against a plain FIFO, as the token contract's test harness
//! makes one: `mkfifo`, held open for reading and writing here, N bytes
//! written, `BUILDS_TOKENS` set, and the bytes counted after the run.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

mod test_dir;
use test_dir::test_dir;

struct Pool {
    path: PathBuf,
    fd: OwnedFd,
}

impl Pool {
    /// A FIFO in <dir> that holds the bytes 1..=<tokens>.
    fn new(dir: &Path, tokens: u8) -> Pool {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join("tokens");
        let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
        assert!(fd >= 0);
        let pool = Pool {
            path,
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
        };
        let bytes: Vec<u8> = (1..=tokens).collect();
        if !bytes.is_empty() {
            let wrote =
                unsafe { libc::write(pool.fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            assert_eq!(wrote as usize, bytes.len());
        }
        pool
    }

    /// The bytes in the pipe now, sorted; reads them out and writes them back.
    fn bytes(&self) -> Vec<u8> {
        let mut found = Vec::new();
        loop {
            let mut byte = 0u8;
            let read = unsafe { libc::read(self.fd.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) };
            if read != 1 {
                break;
            }
            found.push(byte);
        }
        if !found.is_empty() {
            unsafe { libc::write(self.fd.as_raw_fd(), found.as_ptr().cast(), found.len()) };
        }
        found.sort();
        found
    }

    fn token(&self, words: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_builds"));
        command
            .arg("token")
            .args(words)
            .env("BUILDS_TOKENS", &self.path);
        command
    }
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn signal(child: &Child, signal: i32) {
    unsafe { libc::kill(child.id() as i32, signal) };
}

#[test]
fn a_command_runs_on_one_token_that_comes_back_with_its_exit_code() {
    let dir = test_dir("token-exit");
    let pool = Pool::new(&dir, 4);
    let marker = dir.join("started");
    let mut child = pool
        .token(&[
            "--",
            "sh",
            "-c",
            "touch \"$0\"; sleep 0.3; exit 7",
            marker.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    wait_for("the command to start", || marker.exists());
    assert_eq!(pool.bytes().len(), 3);
    assert_eq!(child.wait().unwrap().code(), Some(7));
    assert_eq!(pool.bytes(), [1, 2, 3, 4]);
}

#[test]
fn a_count_takes_that_many_tokens_and_returns_the_same_bytes() {
    let dir = test_dir("token-count");
    let pool = Pool::new(&dir, 4);
    let marker = dir.join("started");
    let mut child = pool
        .token(&[
            "--count",
            "3",
            "--",
            "sh",
            "-c",
            "touch \"$0\"; sleep 0.3",
            marker.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    wait_for("the command to start", || marker.exists());
    assert_eq!(pool.bytes().len(), 1);
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert_eq!(pool.bytes(), [1, 2, 3, 4]);
}

#[test]
fn a_killed_command_returns_its_token_and_gives_128_plus_the_signal() {
    let dir = test_dir("token-killed");
    let pool = Pool::new(&dir, 2);
    let status = pool
        .token(&["--", "sh", "-c", "kill -9 $$"])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(137));
    assert_eq!(pool.bytes(), [1, 2]);
}

#[test]
fn a_command_that_does_not_start_returns_its_token() {
    let dir = test_dir("token-missing");
    let pool = Pool::new(&dir, 2);
    let status = pool
        .token(&["--", "/no/such/program"])
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(127));
    assert_eq!(pool.bytes(), [1, 2]);
}

#[test]
fn sigterm_reaches_the_command_first_and_the_token_comes_back() {
    let dir = test_dir("token-term");
    let pool = Pool::new(&dir, 2);
    let (marker, ended) = (dir.join("started"), dir.join("ended"));
    let script = "trap 'touch \"$1\"; exit 0' TERM; touch \"$0\"; while :; do sleep 0.05; done";
    let mut child = pool
        .token(&[
            "--",
            "sh",
            "-c",
            script,
            marker.to_str().unwrap(),
            ended.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    wait_for("the command to start", || marker.exists());
    assert_eq!(pool.bytes().len(), 1);
    signal(&child, libc::SIGTERM);
    let code = child.wait().unwrap().code();
    assert!(ended.exists(), "the command did not get SIGTERM");
    assert_eq!(code, Some(0), "builds token exits with the command's code");
    assert_eq!(pool.bytes(), [1, 2]);
}

#[test]
fn sigterm_while_waiting_returns_the_tokens_taken_so_far() {
    let dir = test_dir("token-wait");
    let pool = Pool::new(&dir, 1);
    let marker = dir.join("started");
    let mut child = pool
        .token(&["--count", "2", "--", "touch", marker.to_str().unwrap()])
        .spawn()
        .unwrap();
    // It took the one token and waits for a second.
    wait_for("builds token to take the token", || pool.bytes().is_empty());
    std::thread::sleep(Duration::from_millis(200));
    assert!(!marker.exists());
    signal(&child, libc::SIGTERM);
    assert_eq!(child.wait().unwrap().code(), Some(143));
    assert!(!marker.exists());
    assert_eq!(pool.bytes(), [1]);
}

#[test]
fn a_command_waits_for_a_token_and_runs_once_one_arrives() {
    let dir = test_dir("token-arrive");
    let pool = Pool::new(&dir, 0);
    let marker = dir.join("started");
    let mut child = pool
        .token(&["--", "touch", marker.to_str().unwrap()])
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!marker.exists());
    unsafe { libc::write(pool.fd.as_raw_fd(), [9u8].as_ptr().cast(), 1) };
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert!(marker.exists());
    assert_eq!(pool.bytes(), [9]);
}

#[test]
fn without_a_pool_the_command_runs_with_no_token() {
    let dir = test_dir("token-none");
    let pool = Pool::new(&dir, 1);
    for variable in [None, Some("")] {
        let mut command = pool.token(&["--", "sh", "-c", "exit 5"]);
        match variable {
            None => command.env_remove("BUILDS_TOKENS"),
            Some(value) => command.env("BUILDS_TOKENS", value),
        };
        assert_eq!(command.status().unwrap().code(), Some(5));
        assert_eq!(pool.bytes(), [1]);
    }
}

#[test]
fn a_bad_command_line_is_refused() {
    let dir = test_dir("token-usage");
    let pool = Pool::new(&dir, 1);
    for words in [
        &["--"][..],
        &["--count", "0", "--", "true"],
        &["true"],
        &["--count"],
    ] {
        let status = pool.token(words).stderr(Stdio::null()).status().unwrap();
        assert_eq!(status.code(), Some(2), "{words:?}");
    }
    assert_eq!(pool.bytes(), [1]);
}
