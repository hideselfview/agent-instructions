use super::*;

fn sh(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]);
    command
}

/// Runs `pipe_within` on another thread, so a copy that never ends fails the
/// test instead of hanging it.
fn piped(sender: Command, receiver: Command, stall: Duration) -> Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(pipe_within(sender, receiver, "the test files", stall));
    });
    rx.recv_timeout(Duration::from_secs(20))
        .expect("the copy never ended")
}

#[test]
fn a_copy_whose_receiving_end_dies_fails_and_stops_the_sending_end() {
    let error = piped(
        sh("yes"),
        sh("echo gone >&2; exit 3"),
        Duration::from_secs(60),
    )
    .unwrap_err()
    .text();
    assert!(error.contains("receiving the test files failed"), "{error}");
    assert!(error.contains("gone"), "{error}");
}

#[test]
fn a_copy_that_stops_moving_fails_naming_what_it_copied() {
    let error = piped(
        sh("echo start; echo ssh-said-why >&2; sleep 60"),
        sh("cat > /dev/null"),
        Duration::from_secs(1),
    )
    .unwrap_err()
    .text();
    assert!(
        error.contains("copying the test files stopped moving for 1s"),
        "{error}"
    );
    assert!(error.contains("ssh-said-why"), "{error}");
}

#[test]
fn a_copy_that_moves_and_ends_succeeds_and_a_failing_sender_fails() {
    piped(
        sh("head -c 3000000 /dev/zero"),
        sh("wc -c > /dev/null"),
        Duration::from_secs(60),
    )
    .unwrap();
    let error = piped(
        sh("echo no >&2; exit 2"),
        sh("cat > /dev/null"),
        Duration::from_secs(60),
    )
    .unwrap_err()
    .text();
    assert!(error.contains("copying the test files failed"), "{error}");
    assert!(error.contains("no"), "{error}");
}

/// `tar -x` ends once it reads the archive's end marker, before it sees the
/// sender's end of file, and the sender may still have padding to write.
#[test]
fn a_receiver_that_ends_successfully_before_the_sender_does_not_fail_the_copy() {
    piped(
        sh("head -c 3000000 /dev/zero"),
        sh("head -c 10 > /dev/null"),
        Duration::from_secs(60),
    )
    .unwrap();
}

#[test]
fn a_copy_that_keeps_moving_bytes_past_the_stall_limit_succeeds() {
    piped(
        sh("for i in 1 2 3 4 5 6 7 8; do echo x; sleep 0.4; done"),
        sh("cat > /dev/null"),
        Duration::from_secs(1),
    )
    .unwrap();
}

#[test]
fn a_stalled_copy_whose_receiver_already_ended_still_fails_as_stalled() {
    let error = piped(sh("sleep 60"), sh("exit 0"), Duration::from_secs(1))
        .unwrap_err()
        .text();
    assert!(error.contains("stopped moving"), "{error}");
}
