use super::*;

/// Whether process <pid> is stopped, as `ps` reports it.
fn stopped(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().starts_with('T')
}

/// A process that waits for its input to end, as a process whose environment
/// the kernel shows, unlike Apple's own programs'
/// (job_memory_tests.rs `waits_for_its_input_to_end`), with <id> as its job.
fn job_process(id: Option<&str>) -> std::process::Child {
    let mut start = std::process::Command::new(std::env::current_exe().unwrap());
    start
        .args([
            "--exact",
            "job_memory::tests::waits_for_its_input_to_end",
            "--test-threads=1",
        ])
        .env("BUILDS_TEST_JOB_MEMORY_WAITER", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null());
    if let Some(id) = id {
        start.env(crate::job_memory::VARIABLE, id);
    }
    start.spawn().unwrap()
}

/// A stop reaches the processes that carry the job's id and no other
/// process; a continue lets them run again.
#[test]
fn a_stop_reaches_the_jobs_processes_only() {
    let id = format!("{}.signal-test", std::process::id());
    let mut job = job_process(Some(&id));
    let mut other = job_process(Some("another.job"));
    let mut bystander = job_process(None);
    send(&id, Action::Stop).unwrap();
    assert!(stopped(job.id()));
    assert!(!stopped(other.id()) && !stopped(bystander.id()));
    send(&id, Action::Continue).unwrap();
    assert!(!stopped(job.id()));
    for child in [&mut job, &mut other, &mut bystander] {
        drop(child.stdin.take());
        child.wait().unwrap();
    }
}
