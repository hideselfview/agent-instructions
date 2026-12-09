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

#[test]
fn a_capturing_run_keeps_what_the_command_printed_on_both_streams() {
    let mut start = Command::new("sh");
    start.args(["-c", "echo out; echo err >&2; exit 4"]);
    let kept = Captured::default();
    assert!(matches!(
        run_in_group_keeping(
            start,
            "sh",
            None,
            Keep {
                all: Some(&kept),
                line_with: None,
                each_line: None,
                overrun: None,
            }
        ),
        Err(Fail::Exit(4))
    ));
    let text = String::from_utf8(kept.lock().unwrap().clone()).unwrap();
    assert!(text.contains("out\n") && text.contains("err\n"), "{text:?}");
}

/// A watch keeps the first whole line that holds its text, from either
/// stream, and a last line with no newline counts.
#[test]
fn a_watching_run_keeps_the_first_line_that_holds_the_text() {
    let run = |script: &str| {
        let mut start = Command::new("sh");
        start.args(["-c", script]);
        let found = Found::default();
        let _ = run_in_group_keeping(
            start,
            "sh",
            None,
            Keep {
                all: None,
                line_with: Some((&["plugin failed"], &found)),
                each_line: None,
                overrun: None,
            },
        );
        found.lock().unwrap().clone()
    };
    assert_eq!(
        run(
            "echo one; echo 'A required plugin failed to load' >&2; echo 'plugin failed again' >&2; exit 1"
        ),
        Some("A required plugin failed to load".to_string())
    );
    assert_eq!(
        run("printf 'the plugin failed'"),
        Some("the plugin failed".to_string())
    );
    assert_eq!(run("echo fine"), None);
}

/// A run gives each line of both streams to its reader, a last line with no
/// newline included.
#[test]
fn a_reading_run_gives_each_line_to_its_reader() {
    let mut start = Command::new("sh");
    start.args(["-c", "echo one; echo two >&2; printf three"]);
    let read: Arc<Mutex<Vec<String>>> = Arc::default();
    let each: EachLine = {
        let read = read.clone();
        Arc::new(move |line: &str| read.lock().unwrap().push(line.to_string()))
    };
    run_in_group_keeping(
        start,
        "sh",
        None,
        Keep {
            all: None,
            line_with: None,
            each_line: Some(&each),
            overrun: None,
        },
    )
    .unwrap();
    let mut read = read.lock().unwrap().clone();
    read.sort();
    assert_eq!(read, ["one", "three", "two"]);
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

#[test]
fn a_command_that_keeps_printing_runs_past_its_limit_and_one_gone_quiet_does_not() {
    let each: EachLine = Arc::new(|_| {});
    let keep = || Keep {
        all: None,
        line_with: None,
        each_line: Some(&each),
        overrun: None,
    };
    let mut printing = Command::new("sh");
    printing.args([
        "-c",
        "for i in 1 2 3 4 5 6 7 8; do echo $i; sleep 0.2; done",
    ]);
    let within = run_in_group_keeping(
        printing,
        "printing",
        Some(Duration::from_millis(600)),
        keep(),
    )
    .unwrap();
    assert_eq!(within, Within::Finished);

    let mut quiet = Command::new("sh");
    quiet.args(["-c", "echo started; sleep 30"]);
    let within =
        run_in_group_keeping(quiet, "quiet", Some(Duration::from_millis(600)), keep()).unwrap();
    assert_eq!(within, Within::TimedOut);
}

/// Sends <signal>, ignored so that no handler runs for it, to this process
/// once a wait's kqueue counts it, and reads the wait's report of it.
fn report_with_no_handler(signal: libc::c_int) {
    unsafe { libc::signal(signal, libc::SIG_IGN) };
    let wake = crate::lock_wake::Wake::new().unwrap();
    assert_eq!(unsafe { libc::kill(libc::getpid(), signal) }, 0);
    wake.wait().unwrap();
}

/// The kqueue of a wait reports a signal as soon as it is sent, which can be
/// before the signal's handler runs on the thread the system picked for it.
/// The wait that reads the report records the stop signal.
#[test]
fn a_wait_records_a_stop_signal_before_its_handler_runs() {
    assert_eq!(stop_signal(), None);
    report_with_no_handler(libc::SIGTERM);
    assert_eq!(stop_signal(), Some(libc::SIGTERM));
}

/// The stop script kills the daemons that carry a job's reservation id, not
/// the person's, and fails when `ps` fails.
#[test]
fn the_stop_script_kills_the_daemons_of_builds_and_fails_when_ps_fails() {
    let scratch = Scratch::new("simulator-lock-script");
    let run = |listing: &str, code: i32| {
        std::fs::create_dir_all(scratch.dir.join("bin")).unwrap();
        scratch.script("bin/ps", &format!("echo '{listing}'\nexit {code}"));
        std::process::Command::new("sh")
            .args(["-c", &stop_daemons_script()])
            .env(
                "PATH",
                format!("{}:/bin:/usr/bin", scratch.dir.join("bin").display()),
            )
            .status()
            .unwrap()
            .success()
    };
    let sleeper = || {
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap()
    };
    let (mut ours, mut theirs) = (sleeper(), sleeper());
    let listing = format!(
        "{} java GradleDaemon BUILDS_RESERVATION=7.1\n{} java GradleDaemon HOME=/x",
        ours.id(),
        theirs.id()
    );
    assert!(run(&listing, 0));
    assert!(ours.wait().unwrap().code().is_none());
    assert!(theirs.try_wait().unwrap().is_none());
    theirs.kill().unwrap();
    assert!(!run("", 1));
}

/// A command that keeps printing is stopped once the run's overrun watch names
/// an overrun, after the sample, and the watch says why.
#[test]
fn an_overrun_stops_a_command_that_keeps_printing_after_its_sample() {
    let mut start = Command::new("sh");
    start.args(["-c", "while true; do echo busy; sleep 0.1; done"]);
    let watch = OverrunWatch::new(Some(Arc::new(|| Some("a test ran long".to_string()))));
    let keep = Keep {
        overrun: Some(Arc::new(Overrun::new(&watch, || "sampled".to_string()))),
        ..Keep::default()
    };
    let within = run_in_group_keeping(start, "sh", Some(Duration::from_secs(60)), keep).unwrap();
    assert!(matches!(within, Within::TimedOut));
    assert_eq!(
        watch.stopped(),
        Some(Stopped::Overrun("a test ran long; sampled".to_string()))
    );
}

/// A command that goes quiet for its limit is sampled before it is stopped,
/// and the watch keeps the sample's words.
#[test]
fn a_quiet_command_is_sampled_before_it_is_stopped() {
    let mut start = Command::new("sh");
    start.args(["-c", "sleep 30"]);
    let watch = OverrunWatch::new(None);
    let keep = Keep {
        overrun: Some(Arc::new(Overrun::new(&watch, || "sampled".to_string()))),
        ..Keep::default()
    };
    let within = run_in_group_keeping(start, "sh", Some(Duration::from_millis(300)), keep).unwrap();
    assert!(matches!(within, Within::TimedOut));
    assert_eq!(watch.stopped(), Some(Stopped::Quiet("sampled".to_string())));
}
