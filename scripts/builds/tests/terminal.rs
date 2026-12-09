//! `builds run` on a terminal: the command changes terminal modes, which
//! stops a background process group, so the command's group has to hold the
//! terminal while it runs (group_run.rs). A pseudo-terminal is the command's
//! stdin and controlling terminal, with `builds` as its foreground process,
//! as in a shell. The job takes its tokens from a FIFO of its own
//! (`BUILDS_TOKENS`), so it joins no host's token pool.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::time::{Duration, Instant};

mod common;
mod test_dir;
use test_dir::test_dir;

const PATIENCE: Duration = Duration::from_secs(20);

#[test]
fn a_build_that_sets_terminal_modes_finishes_when_builds_runs_on_a_terminal() {
    let dir = test_dir("bt");
    std::fs::create_dir_all(&dir).unwrap();
    let fifo = dir.join("tokens");
    let c_fifo = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) }, 0);
    let tokens = unsafe {
        OwnedFd::from_raw_fd(libc::open(c_fifo.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK))
    };
    assert_eq!(
        unsafe { libc::write(tokens.as_raw_fd(), [1u8, 2].as_ptr().cast(), 2) },
        2
    );

    let (mut master, mut slave) = (0, 0);
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        },
        0
    );

    let mut command = common::builds(&dir);
    command
        .current_dir(&dir)
        .env("BUILDS_TOKENS", &fifo)
        .env("BUILDS_LISTS", dir.join("lists"))
        .args([
            "run",
            "--",
            "sh",
            "-c",
            "echo $$ > \"$0/pid\"; stty -echo; stty echo",
            dir.to_str().unwrap(),
        ])
        .stdin(unsafe { Stdio::from(std::os::fd::OwnedFd::from_raw_fd(libc::dup(slave))) })
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(dir.join("stderr")).unwrap());
    unsafe {
        command.pre_exec(move || {
            // Its own session, the terminal its controlling one: it is then
            // the terminal's foreground process, as a shell's job is.
            libc::setsid();
            libc::ioctl(0, libc::TIOCSCTTY as _, 0);
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let deadline = Instant::now() + PATIENCE;
    let finished = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if finished.is_none() {
        // Stopped processes ignore SIGTERM.
        unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
        let _ = child.wait();
        let pid = std::fs::read_to_string(dir.join("pid")).unwrap_or_default();
        if let Ok(pid) = pid.trim().parse::<i32>() {
            unsafe { libc::killpg(pid, libc::SIGKILL) };
        }
    }
    unsafe {
        libc::close(master);
        libc::close(slave);
    }
    drop(tokens);
    let said = std::fs::read_to_string(dir.join("stderr")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    let status = finished.unwrap_or_else(|| {
        panic!("the run never finished: its group was stopped on the terminal: {said}")
    });
    assert!(status.success(), "{status}: {said}");
}
