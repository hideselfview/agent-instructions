use super::*;

fn look(at: Instant, cpu_ms: u64, job_ms: u64, own_ms: f64) -> Look {
    Look {
        at,
        cpu_ms,
        job_ms,
        own_ms,
    }
}

/// Five seconds after the look at <start>.
fn five_after(start: Instant) -> Instant {
    start + Duration::from_secs(5)
}

/// The hold holds the cores the step used less the tokens its job's other
/// processes held, rounded to the nearest whole number: 10 s of CPU in 5 s
/// is 2 cores, and the job held 6 s of tokens, 2 s of them the hold's, so its
/// other processes held 0.8 tokens and 1.2 cores ran outside them.
#[test]
fn the_hold_holds_the_cores_used_beyond_the_other_processes_tokens() {
    let start = Instant::now();
    assert_eq!(
        wanted(
            &look(start, 0, 0, 0.0),
            &look(five_after(start), 10_000, 6_000, 2_000.0),
            8
        ),
        Some(1)
    );
}

/// The hold's own tokens count for none of the other processes'.
#[test]
fn the_holds_own_tokens_are_no_other_processes() {
    let start = Instant::now();
    assert_eq!(
        wanted(
            &look(start, 0, 0, 0.0),
            &look(five_after(start), 10_000, 4_000, 4_000.0),
            8
        ),
        Some(2)
    );
}

/// Processes that hold more tokens than they keep cores busy leave the hold
/// none.
#[test]
fn processes_that_hold_more_tokens_than_they_use_leave_the_hold_none() {
    let start = Instant::now();
    assert_eq!(
        wanted(
            &look(start, 0, 0, 0.0),
            &look(five_after(start), 5_000, 20_000, 0.0),
            8
        ),
        Some(0)
    );
}

/// The hold holds at most the host's cores.
#[test]
fn the_hold_holds_at_most_the_hosts_cores() {
    let start = Instant::now();
    assert_eq!(
        wanted(
            &look(start, 0, 0, 0.0),
            &look(five_after(start), 100_000, 0, 0.0),
            8
        ),
        Some(8)
    );
}

/// Two looks at one moment tell nothing.
#[test]
fn two_looks_at_one_moment_tell_nothing() {
    let start = Instant::now();
    assert_eq!(
        wanted(&look(start, 0, 0, 0.0), &look(start, 5_000, 0, 0.0), 8),
        None
    );
}
