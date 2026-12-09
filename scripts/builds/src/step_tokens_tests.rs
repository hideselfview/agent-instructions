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

/// A job beside no pool has no keeper, since no process of it takes a
/// token.
#[test]
fn a_job_with_no_pool_has_no_keeper() {
    let scratch = crate::testing::Scratch::new("st-no-pool");
    assert!(Keeper::of_fifo(&scratch.dir.join("jobs").join("1.0"), 4).is_none());
}

/// The tokens the pool says the job's processes hold now.
fn tokens_now(socket: &Path, what: &str) -> u32 {
    crate::token_pool_serve::jobs(socket)
        .unwrap()
        .unwrap()
        .jobs
        .iter()
        .find(|job| job.what == what)
        .map(|job| job.tokens)
        .unwrap()
}

/// Waits until the pool says the job's processes hold <count> tokens.
fn until_held(socket: &Path, what: &str, count: u32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while tokens_now(socket, what) != count {
        assert!(
            Instant::now() < deadline,
            "the job holds {count} tokens within 10 s"
        );
        std::thread::sleep(crate::token_pool::TICK);
    }
}

/// The keeper takes a token of the step's job for each core its work
/// outside the tokens used, as requests the pool grants, gives back those it
/// holds beyond them, and gives every one back when it finishes, saying how
/// long it held them.
#[test]
fn the_keeper_takes_and_gives_back_the_tokens_of_the_work_outside_them() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("st-keep"), 4);
    let socket = crate::token_pool::socket(&pool.dir);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "step").unwrap();
    let mut keeper = Keeper::of_fifo(job.fifo(), 4).unwrap();
    let start = Instant::now();
    keeper.look(start, 0);
    // 2 cores over 5 s, while the job's processes held no token.
    keeper.look(start + Duration::from_secs(5), 10_000);
    until_held(&socket, "step", 2);
    // 1 core over the next 5 s, while only the hold's tokens were held.
    keeper.look(start + Duration::from_secs(10), 15_000);
    until_held(&socket, "step", 1);
    let (tokens, missed) = keeper.finish(start + Duration::from_secs(10));
    until_held(&socket, "step", 0);
    assert!(missed.is_empty(), "{missed:?}");
    assert!(tokens.taken_ms > 0, "{tokens:?}");
}
