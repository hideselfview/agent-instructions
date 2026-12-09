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
    let Took::Held(held) = take(Path::new(&fifo), 2, &stop).unwrap() else {
        panic!("nothing stops the holder's wait");
    };
    assert_eq!(held.len(), 2);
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
            let token = crate::token_request::take(job.fifo()).unwrap().unwrap();
            granted.send(()).unwrap();
            drop(token);
        });
        holder.kill().unwrap();
        holder.wait().unwrap();
        got.recv_timeout(Duration::from_secs(10))
            .expect("the killed holder's tokens come back, and the next tool starts");
    });
}

/// With no pool socket beside the job's FIFO, the process takes no token
/// and runs, as a compile does.
#[test]
fn with_no_pool_the_command_runs_with_no_token() {
    let scratch = crate::testing::Scratch::new("tok-no-pool");
    let stop = Stop::new().unwrap();
    let Took::Held(held) = take(&scratch.dir.join("jobs/1.0"), 3, &stop).unwrap() else {
        panic!("nothing stops the wait");
    };
    assert!(held.is_empty());
}
