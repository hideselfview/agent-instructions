//! `builds __measure` end to end: the real program runs a command, passes its
//! exit status on, and writes what the command cost.

use std::process::{Command, Stdio};
use std::time::Duration;

mod test_dir;
use test_dir::test_dir;

const BUILDS: &str = env!("CARGO_BIN_EXE_builds");

fn measures_of(file: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

#[test]
fn a_measured_command_passes_its_status_on_and_the_file_says_its_cpu_and_memory() {
    let dir = test_dir("sm-cpu");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("measures");
    let status = Command::new(BUILDS)
        .args(["__measure"])
        .arg(&file)
        .args([
            "--",
            "sh",
            "-c",
            "i=0; while [ $i -lt 30000 ]; do i=$((i+1)); done; exit 7",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(7));
    let measures = measures_of(&file);
    assert!(measures["cpu_ms"].as_u64().unwrap() > 0, "{measures}");
    assert!(measures["peak_kib"].as_u64().unwrap() > 0, "{measures}");
}

/// A stop signal that reaches the measure alone is passed to the command, and
/// the measure still writes the file before it exits with the command's
/// status.
#[test]
fn a_stop_signal_to_the_measure_stops_the_command_and_the_file_is_still_written() {
    let dir = test_dir("sm-term");
    std::fs::create_dir_all(&dir).unwrap();
    let (file, started) = (dir.join("measures"), dir.join("started"));
    let mut measure = Command::new(BUILDS)
        .args(["__measure"])
        .arg(&file)
        .args(["--", "sh", "-c"])
        .arg(format!("touch {}; exec sleep 300", started.display()))
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let began = std::time::Instant::now();
    while !started.exists() {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "the command never started"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(unsafe { libc::kill(measure.id() as i32, libc::SIGTERM) }, 0);
    let status = measure.wait().unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM));
    assert!(measures_of(&file)["peak_kib"].as_u64().unwrap() > 0);
}
