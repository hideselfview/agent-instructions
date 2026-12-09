use super::*;
use crate::testing::Scratch;
use std::sync::mpsc;
use std::time::Duration;

/// A stand-in for `builds`: logs its arguments, then behaves as the control
/// files beside it say, per commit (its third argument): `fail-<commit>` ends
/// it with status 3, `stop-<commit>` ends it with status 143 (what app-build
/// exits with after SIGTERM), `hold-<commit>` keeps it running until
/// `go-<commit>` exists.
const STUB: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "args: $*"
echo "a line on stderr" >&2
while [ -e "$dir/hold-$3" ] && [ ! -e "$dir/go-$3" ]; do sleep 0.05; done
if [ -e "$dir/fail-$3" ]; then echo boom; exit 3; fi
if [ -e "$dir/stop-$3" ]; then echo "the build stopped on SIGTERM" >&2; exit 143; fi
echo built
"#;

/// The commits the shots runs of these tests take; the stub's control files
/// for a run are named for its commit.
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const FAILS: &str = "1123456789abcdef0123456789abcdef01234567";
const STOPS: &str = "2123456789abcdef0123456789abcdef01234567";

const CHECKBOX: &str = "mac.component.checkbox.";
const ROW: &str = "mac.component.row.";

struct Setup {
    scratch: Scratch,
    runs: Arc<Runs>,
    changes: mpsc::Receiver<()>,
}

fn setup(name: &str) -> Setup {
    let scratch = Scratch::new(name);
    let places = scratch.places();
    let stub = scratch.dir.join("stub.sh");
    crate::testing::executable(&stub, STUB);
    let runs = Runs::start(places, vec![stub.to_string_lossy().into_owned()]).unwrap();
    let (sent, changes) = mpsc::channel();
    runs.listen(Box::new(move || {
        let _ = sent.send(());
    }));
    Setup {
        scratch,
        runs,
        changes,
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.runs.kill_started();
    }
}

impl Setup {
    fn control(&self, name: &str) {
        std::fs::write(self.scratch.dir.join(name), "").unwrap();
    }

    fn start(&self, commit: &str, prefix: &str) -> std::result::Result<(), StartError> {
        self.runs
            .start_shots(("demo", "demo"), Lane::MAC, commit, prefix)
    }

    fn page(&self, prefix: &str) -> Option<RunPage> {
        self.runs.shots_page("demo", Lane::MAC, prefix)
    }

    /// Waits for the shots run of <prefix> on the mac lane to be in
    /// <phase>, woken by each change.
    fn until(&self, prefix: &str, phase: Phase) -> RunPage {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(page) = self.page(prefix)
                && page.phase == phase
            {
                return page;
            }
            let left = deadline
                .checked_duration_since(std::time::Instant::now())
                .expect("the run reached its phase in time");
            let _ = self
                .changes
                .recv_timeout(left.min(Duration::from_millis(200)));
        }
    }
}

#[test]
fn a_shots_run_takes_one_component_s_shots_and_a_second_start_of_its_prefix_is_refused() {
    let s = setup("runs-shots");
    s.control(&format!("hold-{COMMIT}"));
    s.start(COMMIT, CHECKBOX).unwrap();
    let again = s.start(COMMIT, CHECKBOX).unwrap_err();
    assert!(matches!(again, StartError::Busy(_)), "{again:?}");
    assert_eq!(
        s.page(CHECKBOX).unwrap().phase,
        Phase::Running,
        "the refused start changed nothing"
    );
    s.control(&format!("go-{COMMIT}"));
    let done = s.until(CHECKBOX, Phase::Succeeded);
    assert_eq!(done.commit, COMMIT);
    assert!(
        done.output.contains(&format!(
            "args: app-build demo {COMMIT} --shots {CHECKBOX} --project demo --person\n"
        )),
        "{}",
        done.output
    );
    s.start(COMMIT, CHECKBOX)
        .expect("a finished prefix starts again");
}

/// A running run's log, which is on the volume that has no file events, is
/// watched: a line it prints reaches the listener while the run runs.
#[test]
fn a_line_a_running_run_prints_reaches_the_listener() {
    let s = setup("runs-log-watch");
    s.control(&format!("hold-{COMMIT}"));
    s.start(COMMIT, CHECKBOX).unwrap();
    s.until(CHECKBOX, Phase::Running);
    let log = s
        .scratch
        .places()
        .daemon_dir()
        .join("runs/demo.shots.mac.component.checkbox.log");
    while s.changes.try_recv().is_ok() {}
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    writeln!(file, "a later line").unwrap();
    s.changes
        .recv_timeout(Duration::from_secs(30))
        .expect("the write to the log was reported");
    assert!(s.page(CHECKBOX).unwrap().output.contains("a later line"));
}

#[test]
fn a_new_shots_run_in_a_lane_deletes_the_ended_runs_of_other_prefixes() {
    let s = setup("runs-shots-ended");
    let dir = s.scratch.places().daemon_dir().join("runs");
    s.start(COMMIT, CHECKBOX).unwrap();
    s.until(CHECKBOX, Phase::Succeeded);
    let record = record_file(&dir, "demo", CHECKBOX);
    assert!(record.is_file(), "{}", record.display());
    s.start(COMMIT, ROW).unwrap();
    assert!(s.page(CHECKBOX).is_none());
    assert!(!record.exists() && !log_file(&dir, "demo", CHECKBOX).exists());
    s.until(ROW, Phase::Succeeded);
}

#[test]
fn a_failed_run_is_recorded_with_its_output() {
    let s = setup("runs-failed");
    s.control(&format!("fail-{FAILS}"));
    s.start(FAILS, CHECKBOX).unwrap();
    let failed = s.until(CHECKBOX, Phase::Failed);
    assert_eq!((failed.exit_code, failed.signal), (Some(3), None));
    assert!(
        failed.output.contains("boom") && failed.output.contains("a line on stderr"),
        "{}",
        failed.output
    );
    assert!(failed.ended_at.is_some());

    // The record on disk says the same, so another daemon reads it so.
    let dir = s.scratch.places().daemon_dir().join("runs");
    let record: Record =
        serde_json::from_slice(&std::fs::read(record_file(&dir, "demo", CHECKBOX)).unwrap())
            .unwrap();
    assert_eq!(record.ended.map(|e| e.code), Some(Some(3)));
}

#[test]
fn a_run_a_stop_signal_ended_is_stopped_not_failed() {
    let s = setup("runs-stopped");
    s.control(&format!("stop-{STOPS}"));
    s.start(STOPS, CHECKBOX).unwrap();
    let stopped = s.until(CHECKBOX, Phase::Stopped);
    assert_eq!(stopped.exit_code, Some(143));
    assert!(stopped.output.contains("stopped on SIGTERM"));

    // The record on disk says the same, so another daemon reads it so.
    let dir = s.scratch.places().daemon_dir().join("runs");
    let record: Record =
        serde_json::from_slice(&std::fs::read(record_file(&dir, "demo", CHECKBOX)).unwrap())
            .unwrap();
    assert_eq!(record.ended.map(|e| e.outcome), Some(RunEnd::Stopped));
}

#[test]
fn a_run_of_a_repo_that_is_no_plain_name_starts_nothing() {
    let s = setup("runs-invalid");
    for repo in ["../demo", "", "a/b"] {
        let refused = s
            .runs
            .start_shots((repo, "demo"), Lane::MAC, COMMIT, CHECKBOX)
            .unwrap_err();
        assert!(
            matches!(refused, StartError::Invalid(_)),
            "{repo:?}: {refused:?}"
        );
    }
    assert!(s.page(CHECKBOX).is_none());
}

fn record(pid: i32) -> Record {
    Record {
        repo: "demo".into(),
        lane: "mac".into(),
        commit: COMMIT.into(),
        pid,
        started_at: 100,
        ended: None,
        shots: CHECKBOX.into(),
    }
}

#[test]
fn a_run_a_restart_did_not_see_end_is_detached_while_it_runs_and_lost_after() {
    let scratch = Scratch::new("runs-restart");
    let places = scratch.places();
    let dir = places.daemon_dir().join("runs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(log_file(&dir, "demo", CHECKBOX), "before the restart\n").unwrap();

    // A live app-build: a shell with that word among its arguments. bash,
    // not sh: macOS's /bin/sh execs the shell /private/var/select/sh names
    // a moment after it starts, and while it execs, the kernel fails a read
    // of its arguments, so the daemon would see no app-build.
    let mut live = Command::new("/bin/bash")
        .args(["-c", "sleep 30; :", "app-build"])
        .spawn()
        .unwrap();
    write_record(&dir, &record(live.id() as i32)).unwrap();
    let runs = Runs::start(places.clone(), vec!["/nonexistent".into()]).unwrap();
    let page = runs.shots_page("demo", Lane::MAC, CHECKBOX).unwrap();
    assert_eq!(page.phase, Phase::Detached);
    assert_eq!(page.output, "before the restart\n");
    let refused = runs
        .start_shots(("demo", "demo"), Lane::MAC, COMMIT, CHECKBOX)
        .unwrap_err();
    assert!(matches!(refused, StartError::Busy(_)), "{refused:?}");

    live.kill().unwrap();
    live.wait().unwrap();
    assert_eq!(
        runs.shots_page("demo", Lane::MAC, CHECKBOX).unwrap().phase,
        Phase::Lost
    );
    // No run is running, so another may start: here it fails only because
    // the program is missing, which it says.
    let started = runs
        .start_shots(("demo", "demo"), Lane::MAC, COMMIT, CHECKBOX)
        .unwrap_err();
    assert!(matches!(started, StartError::Failed(_)), "{started:?}");
}

#[test]
fn a_record_that_is_not_one_stops_the_daemon_naming_it() {
    let scratch = Scratch::new("runs-damaged");
    let places = scratch.places();
    let dir = places.daemon_dir().join("runs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("demo.shots.mac.json"), "not json").unwrap();
    let error = Runs::start(places, vec!["x".into()])
        .err()
        .expect("refused")
        .text();
    assert!(
        error.contains("demo.shots.mac.json is not a run record"),
        "{error}"
    );
}

#[test]
fn the_page_gets_the_end_of_a_long_log() {
    let scratch = Scratch::new("runs-tail");
    let log = scratch.dir.join("x.log");
    let lines: String = (0..10_000).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&log, &lines).unwrap();
    let (text, cut) = tail(&log);
    assert!(
        cut && text.ends_with("line 9999\n") && text.starts_with("line "),
        "{}",
        &text[..20]
    );
    assert!(text.len() as u64 <= TAIL);
}
