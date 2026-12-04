use super::*;

fn shell(script: &str) -> Child {
    Command::new("/bin/sh")
        .args(["-c", script])
        .stdin(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn a_run_that_fails_or_runs_past_its_limit_fails() {
    finish(shell("exit 0"), Duration::from_secs(5)).unwrap();
    let failed = finish(shell("exit 3"), Duration::from_secs(5))
        .unwrap_err()
        .text();
    assert!(failed.contains("exit status: 3"), "{failed}");
    let past = finish(shell("exec sleep 5"), Duration::from_millis(50))
        .unwrap_err()
        .text();
    assert!(past.contains("ran past"), "{past}");
}
