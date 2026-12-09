use super::*;

fn words(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

/// A test program may run as many threads as its `--test-threads` argument
/// says, else `RUST_TEST_THREADS`, else the host's cores, and one at least;
/// a `RUST_TEST_THREADS` that the harness refuses gives no count.
#[test]
fn a_test_programs_threads_are_its_argument_else_the_variable_else_the_cores() {
    let set = Some(OsStr::new("3"));
    assert_eq!(limit(&words(&["--test-threads", "5"]), set, 14), Some(5));
    assert_eq!(
        limit(&words(&["--test-threads=6", "filter"]), set, 14),
        Some(6)
    );
    assert_eq!(limit(&words(&["filter"]), set, 14), Some(3));
    assert_eq!(limit(&words(&[]), None, 14), Some(14));
    assert_eq!(limit(&words(&[]), None, 0), Some(1));
    assert_eq!(limit(&words(&[]), Some(OsStr::new("many")), 14), None);
    assert_eq!(limit(&words(&[]), Some(OsStr::new("0")), 14), None);
    assert_eq!(
        limit(&words(&["--", "--test-threads", "5"]), None, 14),
        Some(14),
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

/// The variable that names the file `writes_the_threads_it_runs_with`
/// writes to.
const SEEN: &str = "BUILDS_TEST_THREADS_SEEN";

/// Not a check of its own: the test program that
/// `a_test_program_runs_a_thread_for_each_token_it_gets` runs, this test
/// program again, which writes the `RUST_TEST_THREADS` and the arguments it
/// was run with to the file `SEEN` names.
#[test]
#[ignore = "run by a_test_program_runs_a_thread_for_each_token_it_gets"]
fn writes_the_threads_it_runs_with() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::fs::write(
        std::env::var_os(SEEN).unwrap(),
        format!(
            "{} {}",
            std::env::var(VARIABLE).unwrap_or_default(),
            args.join(" ")
        ),
    )
    .unwrap();
}

/// The `RUST_TEST_THREADS` and the arguments that this test program, run as
/// the test program of the job whose FIFO is <fifo> with <threads> as its
/// `--test-threads` argument, ran with.
fn threads_seen(fifo: &Path, scratch: &Path, threads: &str) -> String {
    let seen = scratch.join("seen");
    let program = std::env::current_exe().unwrap();
    let command = [
        program.as_os_str(),
        OsStr::new("--exact"),
        OsStr::new("test_threads::tests::writes_the_threads_it_runs_with"),
        OsStr::new("--ignored"),
        OsStr::new(threads),
    ]
    .map(OsString::from);
    // SAFETY: the variable names a file of this test's own, and no other
    // thread of the test program reads it.
    unsafe { std::env::set_var(SEEN, &seen) };
    assert_eq!(
        crate::token::run_test_program(fifo, &command, None, None, 14),
        0
    );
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
    let first = crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
        .unwrap()
        .unwrap();
    let ran = |args: &str| {
        format!("--exact test_threads::tests::writes_the_threads_it_runs_with --ignored {args}")
    };
    assert_eq!(
        threads_seen(job.fifo(), &scratch.dir, "--test-threads=8"),
        format!("3 {}", ran("--test-threads=3")),
        "the first token and the pool's two free ones"
    );
    assert_eq!(
        threads_seen(job.fifo(), &scratch.dir, "--test-threads=2"),
        format!("2 {}", ran("--test-threads=2"))
    );
    let others = [
        crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
            .unwrap()
            .unwrap(),
        crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
            .unwrap()
            .unwrap(),
    ];
    assert_eq!(
        threads_seen(job.fifo(), &scratch.dir, "--test-threads=8"),
        format!("1 {}", ran("--test-threads=1")),
        "no token is free: the program runs on the first"
    );
    drop((first, others));
}

/// Whether a symbol table with the one name <name> names the harness.
fn names_harness(name: &str) -> bool {
    names_the_harness(format!("\0{name}\0").as_bytes())
}

/// The v0 mangling of the harness's `test::test_main_env_args`, which the
/// toolchains of 2026 link, counts.
#[test]
fn the_harness_counts_by_its_test_main_env_args() {
    assert!(names_harness(
        "__RNvCs9qOCnTc1q49_4test18test_main_env_args"
    ));
}

/// The v0 mangling of the harness's `test::test_main_static`, which earlier
/// toolchains link, counts.
#[test]
fn the_harness_counts_by_its_test_main_static() {
    assert!(names_harness("__RNvCsbjLeP659uW4_4test16test_main_static"));
}

/// The legacy mangling of the harness's functions counts.
#[test]
fn the_harness_counts_in_the_legacy_mangling() {
    assert!(names_harness(
        "__ZN4test16test_main_static17h0123456789abcdefE"
    ));
}

/// A `test_main` function of a module `test` inside another crate does not
/// count, in either mangling.
#[test]
fn a_module_named_test_is_not_the_harness() {
    assert!(!names_harness("__RNvNtCs1a_5mycr84test14test_main_like"));
    assert!(!names_harness("__ZN6mycrate4test9test_mainE"));
}

/// Another function of the harness's crate does not count.
#[test]
fn another_function_of_the_test_crate_is_not_the_harness() {
    assert!(!names_harness("__RNvCs1a_4test5other"));
}

/// A program runs the test harness when its symbol table names one of the
/// harness's `test::test_main` functions: this test program does, a script
/// and a program the harness did not build do not, and a Mach-O file cut
/// short fails.
#[test]
fn a_program_runs_the_harness_when_its_symbols_name_a_harness_main() {
    let scratch = crate::testing::Scratch::new("test-threads-harness");
    assert!(runs_the_harness(&std::env::current_exe().unwrap()).unwrap());
    let script = scratch.dir.join("script");
    std::fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    assert!(!runs_the_harness(&script).unwrap());
    let plain = scratch.dir.join("plain");
    let mut header = MACH_O_64.to_le_bytes().to_vec();
    // No load command.
    header.resize(32, 0);
    std::fs::write(&plain, &header).unwrap();
    assert!(!runs_the_harness(&plain).unwrap());
    let cut = scratch.dir.join("cut");
    let mut header = MACH_O_64.to_le_bytes().to_vec();
    header.resize(16, 0);
    header.extend(1u32.to_le_bytes());
    header.extend(24u32.to_le_bytes());
    header.resize(32, 0);
    std::fs::write(&cut, &header).unwrap();
    assert!(
        runs_the_harness(&cut).is_err(),
        "its load command is not there"
    );
}
