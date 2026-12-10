use super::*;
use crate::testing::Scratch;

#[test]
fn a_command_in_a_group_finishes_or_fails_with_its_exit_status() {
    assert!(run_in_group(Command::new("true"), "true").is_ok());
    assert!(matches!(
        run_in_group(Command::new("false"), "false"),
        Err(Fail::Exit(1))
    ));
}

/// A watch joins a line that arrives in two reads before it looks for the
/// text in it.
#[test]
fn a_watch_joins_a_line_split_across_two_reads() {
    let found = Found::default();
    let mut watch = StreamLines {
        watch: Some((&["plugin failed"], found.clone())),
        each: None,
        line: Vec::new(),
    };
    watch.feed(b"one\nA required plu");
    assert_eq!(*found.lock().unwrap(), None);
    watch.feed(b"gin failed to load\nmore\n");
    assert_eq!(
        *found.lock().unwrap(),
        Some("A required plugin failed to load".to_string())
    );
}

#[test]
fn a_command_that_passes_its_limit_leaves_no_git_lock_when_its_git_gets_time_to_remove_it() {
    let scratch = Scratch::new("group-limit-git");
    let index_lock = scratch.dir.join("index.lock");
    // The step's leader ends on SIGTERM at once. Its child, which holds the
    // lock as git does, removes the lock on SIGTERM after a moment.
    let mut step = Command::new("sh");
    step.args([
        "-c",
        r#"touch "$1"
(trap 'sleep 1; rm -f "$1"; exit 1' TERM; while :; do sleep 0.1; done) &
wait"#,
        "step",
    ])
    .arg(&index_lock);
    let within = run_in_group_within(step, "step", Some(Duration::from_millis(500))).unwrap();
    assert_eq!(within, Within::TimedOut);
    assert!(
        !index_lock.exists(),
        "the lock stayed: git was killed before it removed it"
    );
}

/// Sends <signal>, ignored so that no handler runs for it, to this process
/// once a wait's kqueue counts it, and reads the wait's report of it.
#[cfg(target_os = "macos")]
fn report_with_no_handler(signal: libc::c_int) {
    unsafe { libc::signal(signal, libc::SIG_IGN) };
    let wake = crate::lock_wake::Wake::new().unwrap();
    assert_eq!(unsafe { libc::kill(libc::getpid(), signal) }, 0);
    wake.wait().unwrap();
}

/// The kqueue of a wait reports a signal as soon as it is sent, which can be
/// before the signal's handler runs on the thread the system picked for it.
/// The wait that reads the report records the stop signal.
#[cfg(target_os = "macos")]
#[test]
fn a_wait_records_a_stop_signal_before_its_handler_runs() {
    assert_eq!(stop_signal(), None);
    report_with_no_handler(libc::SIGTERM);
    assert_eq!(stop_signal(), Some(libc::SIGTERM));
}
