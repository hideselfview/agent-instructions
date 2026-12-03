use super::*;

#[test]
fn reads_the_job_lines_among_the_hosts_other_lines() {
    let text = format!(
        "memory_available_kib=5600\n{}\n{}\n",
        line("812.0", 4096),
        line("812.3", 0)
    );
    assert_eq!(
        parse(&text).unwrap(),
        HashMap::from([("812.0".to_string(), 4096), ("812.3".to_string(), 0)])
    );
}

#[test]
fn a_job_line_with_no_number_fails() {
    assert!(parse("job_memory_kib=812.0:\n").is_err());
}

/// The variable that makes `waits_for_its_input_to_end` wait.
const WAITER: &str = "BUILDS_TEST_JOB_MEMORY_WAITER";

/// Waits for its input to end when a test starts it with `WAITER` set, as a
/// process whose environment the kernel shows, unlike Apple's own programs';
/// passes at once otherwise.
#[test]
fn waits_for_its_input_to_end() {
    if std::env::var_os(WAITER).is_none() {
        return;
    }
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
}

/// A process that this test starts with a reservation in its environment
/// counts for that reservation.
#[test]
fn a_process_counts_for_the_reservation_its_environment_names() {
    let id = format!("test.{}", std::process::id());
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "job_memory::tests::waits_for_its_input_to_end",
            "--test-threads=1",
        ])
        .env(WAITER, "1")
        .env(VARIABLE, &id)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let jobs = read();
    drop(child.stdin.take());
    child.wait().unwrap();
    let jobs = jobs.unwrap();
    assert!(jobs.get(&id).is_some_and(|kib| *kib > 0), "{jobs:?}");
}
