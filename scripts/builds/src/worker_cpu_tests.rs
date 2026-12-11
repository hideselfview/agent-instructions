use super::*;
use crate::testing::Scratch;

fn process(pid: i32, ppid: i32, name: &str, started: i64) -> Process {
    Process {
        pid,
        ppid,
        uid: 501,
        name: name.to_string(),
        started,
    }
}

/// An action's process, its worker and the worker's parent.
fn processes() -> Processes {
    Processes::of(vec![
        process(1, 0, "launchd", 1),
        process(10, 1, "nativelink", 1000),
        process(20, 10, "builds", 5000),
    ])
}

/// A reading names the worker's own process, its start and its CPU.
#[test]
fn a_reading_names_the_worker_process_that_started_the_action() {
    let read = reading(&processes(), 20, "local", 7000, |pid| {
        assert_eq!(pid, 10);
        Some(12.5)
    })
    .unwrap();
    assert_eq!(
        read.line(),
        "at=7000 worker=local pid=10 started=1000 cpu_s=12.500"
    );
}

/// An action with no NativeLink among its ancestors is an error, not a line.
#[test]
fn an_action_with_no_worker_above_it_reads_nothing() {
    let error = reading(&processes(), 10, "local", 7000, |_| Some(1.0)).unwrap_err();
    let text = error.text();
    assert!(text.contains("is nativelink"), "{text}");
}

/// A worker whose CPU cannot be read is an error.
#[test]
fn a_worker_whose_cpu_cannot_be_read_is_an_error() {
    let error = reading(&processes(), 20, "local", 7000, |_| None).unwrap_err();
    let text = error.text();
    assert!(text.contains("pid 10"), "{text}");
}

/// A worker is due with no line, and again `EVERY` seconds after its last;
/// another worker's line does not count.
#[test]
fn a_worker_is_due_every_minute() {
    let scratch = Scratch::new("worker-cpu-due");
    let logs = scratch.dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    assert!(due(&logs, "local", 1000).unwrap());
    std::fs::write(
        logs.join(LOG),
        "at=1000 worker=local pid=10 started=1 cpu_s=1.000\n\
         at=1030 worker=display pid=11 started=1 cpu_s=1.000\n",
    )
    .unwrap();
    assert!(!due(&logs, "local", 1059).unwrap());
    assert!(due(&logs, "local", 1060).unwrap());
    assert!(!due(&logs, "display", 1059).unwrap());
    assert!(due(&logs, "other", 1001).unwrap());
}

/// A last line with no readable time is an error, not a missing line.
#[test]
fn a_last_line_with_no_readable_time_is_an_error() {
    let error = last_at("pid=1 worker=local at=soon pid=1\n", "local").unwrap_err();
    let text = error.text();
    assert!(text.contains("no readable at="), "{text}");
}
