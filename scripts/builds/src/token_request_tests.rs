use super::*;

/// A process names its job's FIFO by `BUILDS_TOKENS`, unset or empty for a
/// process of no job.
#[test]
fn the_job_is_the_fifo_in_builds_tokens() {
    let env = |value: Option<&'static str>| {
        move |name: &str| {
            (name == "BUILDS_TOKENS")
                .then(|| value.map(std::ffi::OsString::from))
                .flatten()
        }
    };
    assert_eq!(job_fifo(&env(None)), None);
    assert_eq!(job_fifo(&env(Some(""))), None);
    assert_eq!(
        job_fifo(&env(Some("/v/.token-pool/jobs/7.0"))),
        Some(PathBuf::from("/v/.token-pool/jobs/7.0"))
    );
}

/// With no pool socket beside the FIFO, a request takes no token and
/// answers at once.
#[test]
fn a_request_with_no_pool_takes_no_token() {
    let scratch = crate::testing::Scratch::new("tr-no-pool");
    assert!(
        take(&scratch.dir.join("jobs").join("1.0"), &Want::one())
            .unwrap()
            .is_none()
    );
}

/// A request of a joined job is granted, and gives the token back when it
/// drops, so that the next request of a one-token pool is granted.
#[test]
fn a_request_holds_its_token_until_it_drops() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("tr-hold"), 1);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "job").unwrap();
    let first = take(job.fifo(), &Want::one()).unwrap().unwrap();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let second = take(job.fifo(), &Want::one()).unwrap().unwrap();
            done.send(()).unwrap();
            drop(second);
        });
        assert!(
            waited
                .recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "the second request waits while the first holds the token"
        );
        drop(first);
        waited
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the second request is granted once the first drops");
    });
}

/// The time away of a request counts from the last time a pool took it: a
/// request that waited in a pool for longer than `ANSWER_WITHIN`, and that
/// the pool then ended as it stopped, tries the next pool for the whole
/// limit again.
#[test]
fn a_request_counts_its_time_away_from_the_last_pool_that_took_it() {
    let start = Instant::now();
    let mut away = Away::default();
    away.unreached(start);
    assert!(!away.too_long(start + ANSWER_WITHIN / 2));
    let lost = start + ANSWER_WITHIN * 3;
    away.lost(lost);
    away.unreached(lost + Duration::from_secs(1));
    assert!(!away.too_long(lost + Duration::from_secs(1)));
    assert!(away.too_long(lost + ANSWER_WITHIN));
}

/// A request that waits ends without a token once another thread stops it,
/// and the token it would have got goes to the job's next request.
#[test]
fn a_stopped_request_ends_without_a_token() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("tr-stop"), 1);
    let holder = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "holder").unwrap();
    let job = crate::token_pool_job::Joined::join(&pool.dir, 2_000, "job").unwrap();
    let held = take(holder.fifo(), &Want::one()).unwrap().unwrap();
    let stop = Stop::new().unwrap();
    let socket = crate::token_pool::socket(&pool.dir);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| take_unless_stopped(job.fifo(), &Want::one(), &stop).unwrap());
        // The pool shows the job waiting once its request reached it.
        while !crate::token_pool_serve::jobs(&socket)
            .unwrap()
            .unwrap()
            .jobs
            .iter()
            .any(|now| now.what == "job" && now.waiting)
        {
            std::thread::yield_now();
        }
        stop.stop();
        assert!(matches!(waiting.join().unwrap(), Taken::Stopped));
    });
    drop(held);
    assert!(take(job.fifo(), &Want::one()).unwrap().is_some());
}

/// A `Stop`'s pipe reaches no command that its process runs: both ends close
/// on exec.
#[test]
fn a_stops_pipe_closes_on_exec() {
    let stop = Stop::new().unwrap();
    for end in [&stop.wake_read, &stop.wake_write] {
        // SAFETY: reads the flags of a descriptor the stop owns.
        let flags = unsafe { libc::fcntl(end.as_raw_fd(), libc::F_GETFD) };
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
    }
}
