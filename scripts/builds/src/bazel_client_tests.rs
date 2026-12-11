use super::*;
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The handlers and the client's pid are the process's: one test at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn client() -> Child {
    Command::new("sleep")
        .arg("60")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// A client that exits on its own ends the wait with no signal and no cancel.
#[test]
fn a_client_that_exits_ends_the_wait_with_nothing_to_say() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let child = Command::new("true")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (output, ended) = wait(child, Duration::from_secs(60), || None).unwrap();
    assert!(output.status.success());
    assert_eq!(
        ended,
        Ended {
            signal: None,
            cancelled: None
        }
    );
}

/// A reason from the watch ends the client with SIGINT and comes back as the
/// cancel's reason.
#[test]
fn a_reason_from_the_watch_interrupts_the_client() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let (output, ended) = wait(client(), Duration::from_millis(50), || {
        Some("no worker offers it".to_string())
    })
    .unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(output.status.signal(), Some(libc::SIGINT));
    assert_eq!(ended.cancelled.as_deref(), Some("no worker offers it"));
    assert_eq!(ended.signal, None);
}

/// A stop signal that this process gets while it waits ends the client with
/// SIGINT, so Bazel cancels its server's command, and the wait says which
/// signal came. The handlers that were in place are back afterwards.
#[test]
fn a_stop_signal_interrupts_the_client_and_is_reported() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
    // The watch runs once the wait has installed its handler and knows the
    // client, so the signal cannot come earlier.
    let sent = std::sync::atomic::AtomicBool::new(false);
    let (output, ended) = wait(client(), Duration::from_millis(50), || {
        if !sent.swap(true, Ordering::SeqCst) {
            // SAFETY: the wait's handler takes SIGHUP.
            unsafe { libc::kill(libc::getpid(), libc::SIGHUP) };
        }
        None
    })
    .unwrap();
    let after = unsafe { libc::signal(libc::SIGHUP, before) };
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(output.status.signal(), Some(libc::SIGINT));
    assert_eq!(ended.signal, Some(libc::SIGHUP));
    assert_eq!(after, libc::SIG_IGN, "the handler that was there is back");
}
