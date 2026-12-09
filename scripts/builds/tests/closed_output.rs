//! A builds whose caller ended, so nothing reads its output any more, carries
//! on and ends as it would with a reader: its prints take nothing and fail
//! nothing, where Rust's print! would panic on the closed pipe.

use std::process::Stdio;

mod common;

#[test]
fn a_builds_whose_output_nobody_reads_ends_without_a_panic() {
    let dir = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("builds-test-closed-output-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("volume")).unwrap();
    let mut child = common::builds(&dir)
        .current_dir(&dir)
        .arg("help")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The reader of both streams goes away before builds prints.
    drop(child.stdout.take());
    drop(child.stderr.take());
    let status = child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        status.success(),
        "builds help with no reader ended with {status}, not as it would with one"
    );
}
