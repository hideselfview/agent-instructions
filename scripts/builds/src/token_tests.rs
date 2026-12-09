use super::*;
use std::io::BufRead;
use std::time::Duration;

/// The FIFO of the job whose tokens `killed_holder` takes.
const HOLDER_FIFO: &str = "BUILDS_TEST_TOKEN_HOLDER_FIFO";

/// The process that `a_killed_holders_tokens_go_back_to_its_job` starts
/// from this test binary and kills: it takes two tokens of the job whose
/// FIFO `HOLDER_FIFO` names, as `builds token --count 2` does, says ` held`
/// at the end of a line, and holds them until it is killed. A plain run of
/// the suite finds no environment and does nothing.
#[test]
fn killed_holder() {
    let Some(fifo) = std::env::var_os(HOLDER_FIFO) else {
        return;
    };
    let stop = Stop::new().unwrap();
    let Taken::Held(_held) = crate::token_request::take_unless_stopped(
        std::path::Path::new(&fifo),
        &want(2, &|_| None),
        &stop,
    )
    .unwrap() else {
        panic!("nothing stops the holder's wait");
    };
    println!(" held");
    loop {
        std::thread::park();
    }
}

/// A job whose process holds every token of a full pool, and is then killed
/// with SIGKILL, which runs none of its code, gets its tokens back at once:
/// the job's next tool, which waited, starts.
#[test]
fn a_killed_holders_tokens_go_back_to_its_job() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("tok-killed"), 2);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "job").unwrap();
    let mut holder = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "token::tests::killed_holder",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HOLDER_FIFO, job.fifo())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let out = std::io::BufReader::new(holder.stdout.take().unwrap());
    // The test harness prints the test's name on the same line first.
    let said_held = out.lines().any(|line| line.unwrap().ends_with(" held"));
    assert!(said_held, "the holder took its tokens");
    let now = crate::token_pool_serve::jobs(&crate::token_pool::socket(&pool.dir))
        .unwrap()
        .unwrap();
    assert_eq!(
        now.jobs.iter().map(|job| job.tokens).sum::<u32>(),
        now.total,
        "the holder holds the pool's every token"
    );
    let (granted, got) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let token = crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
                .unwrap()
                .unwrap();
            granted.send(()).unwrap();
            drop(token);
        });
        holder.kill().unwrap();
        holder.wait().unwrap();
        got.recv_timeout(Duration::from_secs(10))
            .expect("the killed holder's tokens come back, and the next tool starts");
    });
}

/// With no pool socket beside the job's FIFO, the process takes no token,
/// and `run` says so and runs the command, as a compile does.
#[test]
fn with_no_pool_the_command_runs_with_no_token() {
    let scratch = crate::testing::Scratch::new("tok-no-pool");
    let stop = Stop::new().unwrap();
    assert!(matches!(
        crate::token_request::take_unless_stopped(
            &scratch.dir.join("jobs/1.0"),
            &want(3, &|_| None),
            &stop
        )
        .unwrap(),
        Taken::NoPool
    ));
}

/// A `builds token` asks for its count, lends its tokens under a name of
/// its own, and borrows from the lender its environment names.
#[test]
fn a_builds_token_lends_its_tokens_and_borrows_from_the_one_above_it() {
    let env = |name: &str| {
        (name == crate::token_request::LENDER).then(|| std::ffi::OsString::from("7.42"))
    };
    let wanted = want(2, &env);
    assert_eq!(wanted.count, 2);
    assert_eq!(wanted.borrows_from.as_deref(), Some("7.42"));
    let name = wanted.lends_as.unwrap();
    assert!(
        name.starts_with(&format!("{}.", std::process::id())),
        "{name}"
    );
    assert_eq!(want(1, &|_| None).borrows_from, None);
}

/// In a full pool, a request of a process that a `builds token` started,
/// such as a nested `builds run`'s, starts at once on the outer one's token.
#[test]
fn a_nested_request_starts_at_once_in_a_full_pool() {
    let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("tok-nested"), 1);
    let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "job").unwrap();
    let outer = crate::token_pool::Want {
        count: 1,
        lends_as: Some("outer".to_string()),
        borrows_from: None,
    };
    let _outer = crate::token_request::take(job.fifo(), &outer)
        .unwrap()
        .unwrap();
    let (granted, got) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let inner = crate::token_pool::Want {
                count: 1,
                lends_as: None,
                borrows_from: Some("outer".to_string()),
            };
            let token = crate::token_request::take(job.fifo(), &inner)
                .unwrap()
                .unwrap();
            granted.send(()).unwrap();
            drop(token);
        });
        got.recv_timeout(Duration::from_secs(10))
            .expect("the nested request runs on the outer token");
    });
}
