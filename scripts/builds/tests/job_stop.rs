//! A whole `builds` run: a stopped job stops every process of a step run by
//! `programs hold`, including the Apple programs the step runs, whose
//! environment the host cannot read (job_signal.rs).

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

mod common;
mod programs;
mod stand_in;

/// The state letters of the processes below <root>, by pid.
fn states_below(root: u32) -> Vec<(u32, String)> {
    let listing = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,stat="])
        .output()
        .unwrap();
    let rows: Vec<(u32, u32, String)> = String::from_utf8_lossy(&listing.stdout)
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            Some((
                words.next()?.parse().ok()?,
                words.next()?.parse().ok()?,
                words.next()?.to_string(),
            ))
        })
        .collect();
    let mut found = vec![root];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        found.extend(rows.iter().filter(|row| row.1 == parent).map(|row| row.0));
        at += 1;
    }
    rows.into_iter()
        .filter(|row| row.0 != root && found.contains(&row.0))
        .map(|row| (row.0, row.2))
        .collect()
}

fn signal(dir: &Path, action: &str, id: &str) {
    assert!(
        common::builds(dir)
            .args(["__job-signal", action, id])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn a_stopped_job_stops_the_apple_programs_a_step_runs_under_programs_hold() {
    let dir = std::fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!("builds-job-stop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&dir)
            .status()
            .unwrap()
            .success()
    );
    programs::programs_folder(&home);
    stand_in::xcode(&common::system(&dir));
    let id = format!("job-stop-{}", std::process::id());
    // /bin/bash and /usr/bin/yes are Apple's: the host reads no environment
    // from them, so only the hold process marks the step as the job's.
    let mut step = common::builds(&dir)
        .current_dir(&dir)
        .env("HOME", &home)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("BUILDS_LISTS", dir.join("lists"))
        .env("BUILDS_RESERVATION", &id)
        .args([
            "programs",
            "hold",
            "--",
            "/bin/bash",
            "-c",
            "echo started; /usr/bin/yes > /dev/null; true",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(step.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim(), "started");
    signal(&dir, "stop", &id);
    let below = states_below(step.id());
    assert!(below.len() >= 2, "{below:?}");
    assert!(
        below.iter().all(|(_, state)| state.starts_with('T')),
        "{below:?}"
    );
    signal(&dir, "continue", &id);
    for (pid, _) in &below {
        // SAFETY: kill sends a signal to a process of this test.
        unsafe { libc::kill(*pid as i32, libc::SIGKILL) };
    }
    step.kill().unwrap();
    step.wait().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}
