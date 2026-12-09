use super::*;

fn words(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

/// A test program may run as many threads as its `--test-threads` argument
/// says, else `RUST_TEST_THREADS`, else the host's cores, and one at least.
#[test]
fn a_test_programs_threads_are_its_argument_else_the_variable_else_the_cores() {
    let set = Some(OsStr::new("3"));
    assert_eq!(limit(&words(&["--test-threads", "5"]), set, 14), 5);
    assert_eq!(limit(&words(&["--test-threads=6", "filter"]), set, 14), 6);
    assert_eq!(limit(&words(&["filter"]), set, 14), 3);
    assert_eq!(limit(&words(&[]), None, 14), 14);
    assert_eq!(
        limit(&words(&[]), Some(OsStr::new("many")), 14),
        14,
        "the harness refuses a value that is no number itself"
    );
    assert_eq!(limit(&words(&[]), Some(OsStr::new("0")), 0), 1);
    assert_eq!(
        limit(&words(&["--", "--test-threads", "5"]), None, 14),
        14,
        "a word after -- is a test's name"
    );
}

/// The program's `--test-threads` argument, in either form, takes the count
/// of tokens the runner holds; a program with none keeps its words.
#[test]
fn the_test_threads_argument_takes_the_held_count() {
    assert_eq!(
        with_threads(&words(&["/t/prog", "a", "--test-threads", "8"]), 2),
        words(&["/t/prog", "a", "--test-threads", "2"])
    );
    assert_eq!(
        with_threads(&words(&["/t/prog", "--test-threads=8", "a"]), 3),
        words(&["/t/prog", "--test-threads=3", "a"])
    );
    assert_eq!(
        with_threads(&words(&["/t/prog", "a"]), 3),
        words(&["/t/prog", "a"])
    );
}

/// The threads that the test program <args> was run with, as it saw them:
/// `RUST_TEST_THREADS`, then its arguments.
fn threads_seen(fifo: &Path, scratch: &Path, args: &[&str]) -> String {
    let seen = scratch.join("seen");
    let script = format!(
        "printf '%s %s' \"$RUST_TEST_THREADS\" \"$*\" > {}",
        seen.display()
    );
    let mut command = words(&["/bin/sh", "-c", &script, "prog"]);
    command.extend(words(args));
    assert_eq!(crate::token::run_test_program(fifo, &command), 0);
    std::fs::read_to_string(&seen).unwrap()
}

/// With its first token taken, a test program gets a thread for each token
/// the pool has free for its job, up to the threads it asks for, and the
/// tokens go back when it ends.
#[test]
fn a_test_program_runs_a_thread_for_each_token_it_gets() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("tt-run"), 3);
    let scratch = crate::testing::Scratch::new("test-threads-run");
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "job").unwrap();
    let first = crate::token_request::take(job.fifo()).unwrap().unwrap();
    assert_eq!(
        threads_seen(job.fifo(), &scratch.dir, &["--test-threads", "8"]),
        "3 --test-threads 3",
        "the first token and the pool's two free ones"
    );
    assert_eq!(
        threads_seen(job.fifo(), &scratch.dir, &["--test-threads=2"]),
        "2 --test-threads=2"
    );
    let others = [
        crate::token_request::take(job.fifo()).unwrap().unwrap(),
        crate::token_request::take(job.fifo()).unwrap().unwrap(),
    ];
    assert_eq!(
        threads_seen(job.fifo(), &scratch.dir, &[]),
        "1 ",
        "no token is free: the program runs on the first"
    );
    drop((first, others));
}
