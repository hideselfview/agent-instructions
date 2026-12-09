use super::*;
use crate::token_pool_job::Joined;

/// Takes a token from the FIFO of <joined>, waiting while it is empty, as a
/// job's process does; the token stays taken until the test writes it back.
fn take(joined: &Joined) -> Result<std::fs::File> {
    let [(_, fifo), ..] = joined.variables();
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(fifo)
        .unwrap();
    let mut byte = [0u8];
    std::io::Read::read_exact(&mut file, &mut byte).unwrap();
    Ok(file)
}

/// A pool of <total> tokens in a folder named <name>, a short path since a
/// socket's path must fit in SUN_LEN, which the scratch folder's does not.
fn running(name: &str, total: u32) -> crate::testing::TokenPool {
    crate::testing::TokenPool::start_at(crate::testing::test_dir(name), total)
}

/// A job whose connection closes while its processes hold every token
/// gives each of them back: the next job gets them all.
#[test]
fn every_token_a_job_held_comes_back_when_its_connection_closes() {
    let pool = running("tp-back", 2);
    let first = Joined::join(&pool.dir, 1_000, "first").unwrap();
    let held = [take(&first).unwrap(), take(&first).unwrap()];
    drop(first);
    let second = Joined::join(&pool.dir, 2_000, "second").unwrap();
    let _taken = [take(&second).unwrap(), take(&second).unwrap()];
    drop(held);
    let ended: Vec<String> = pool
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("ended: first"))
        .collect();
    assert_eq!(ended.len(), 1, "{:?}", pool.lines());
    assert!(
        ended[0].ends_with(", and 2 tokens came back"),
        "{}",
        ended[0]
    );
}

/// Ten jobs that each run four processes one after another share two
/// tokens, and every job ends.
#[test]
fn many_jobs_share_two_tokens_and_all_end() {
    let pool = running("tp-many", 2);
    std::thread::scope(|scope| {
        for at in 0..10 {
            let root = &pool.dir;
            scope.spawn(move || {
                let joined = Joined::join(root, at, &format!("job {at}")).unwrap();
                for _ in 0..4 {
                    let mut token = take(&joined).unwrap();
                    std::io::Write::write_all(&mut token, b"+").unwrap();
                }
            });
        }
    });
    pool.lines_once(|lines| {
        lines
            .iter()
            .filter(|line| line.starts_with("ended: job "))
            .count()
            == 10
    });
}

/// The pool answers a hello with its protocol, its code, its process and
/// its tokens.
#[test]
fn the_pool_says_who_it_is() {
    let pool = running("tp-hello", 3);
    let said = hello(&crate::token_pool::socket(&pool.dir))
        .unwrap()
        .unwrap();
    assert_eq!(
        said,
        Hello {
            protocol: PROTOCOL,
            code: CODE,
            pid: std::process::id(),
            tokens: 3,
        }
    );
}

/// A join names a FIFO in the pool's jobs folder; one elsewhere is refused.
#[test]
fn a_join_reads_back_what_a_job_sent() {
    let line = join_line(
        1_234,
        77,
        Path::new("/v/.token-pool/jobs/77.0"),
        "bae's\tcheck",
    );
    assert_eq!(
        parse_join(&line).unwrap(),
        JoinAsk {
            started_ms: 1_234,
            pid: 77,
            fifo: PathBuf::from("/v/.token-pool/jobs/77.0"),
            what: "bae's check".to_string(),
        }
    );
    assert!(
        parse_join("join 0 1 2 /f\tx\n").is_err(),
        "another protocol"
    );
}

/// A take names the FIFO of its job, and reads back as it was written.
#[test]
fn a_take_reads_back_the_fifo_it_named() {
    let line = take_line(Path::new("/v/.token-pool/jobs/77.0"));
    assert_eq!(
        parse_take(&line).unwrap(),
        PathBuf::from("/v/.token-pool/jobs/77.0")
    );
    assert!(parse_take("take 0 /f\n").is_err(), "another protocol");
    assert!(parse_take("join 1 2 3 /f\tx\n").is_err());
}

/// With one token, the token of a request goes to the job that started
/// first when the younger job's request waited longer, and the token that a
/// closed request gave back goes to the next.
#[test]
fn a_closed_request_gives_its_token_to_the_oldest_jobs_waiting_request() {
    let pool = running("tp-take", 1);
    let old = Joined::join(&pool.dir, 1_000, "old").unwrap();
    let young = Joined::join(&pool.dir, 2_000, "young").unwrap();
    let held = crate::token_request::take(young.fifo()).unwrap().unwrap();
    let (granted, order) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for (name, fifo) in [("young", young.fifo()), ("old", old.fifo())] {
            let granted = granted.clone();
            scope.spawn(move || {
                let token = crate::token_request::take(fifo).unwrap().unwrap();
                granted.send(name).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                drop(token);
            });
            // The younger job's request reaches the pool first.
            std::thread::sleep(Duration::from_millis(300));
        }
        drop(held);
        assert_eq!(order.recv().unwrap(), "old");
        assert_eq!(order.recv().unwrap(), "young");
    });
}

/// `jobs` asks the pool for its tokens and joined jobs, the oldest first.
#[test]
fn the_pool_answers_jobs_with_its_tokens_and_joined_jobs() {
    let pool = running("tp-jobs", 2);
    let first = Joined::join(&pool.dir, 1_000, "first").unwrap();
    let _held = take(&first).unwrap();
    let _second = Joined::join(&pool.dir, 2_000, "second").unwrap();
    let socket = crate::token_pool::socket(&pool.dir);
    let now = jobs(&socket).unwrap().expect("a pool listens");
    assert_eq!(now.total, 2);
    let seen: Vec<(&str, u32)> = now
        .jobs
        .iter()
        .map(|job| (job.what.as_str(), job.tokens))
        .collect();
    assert_eq!(seen, vec![("first", 1), ("second", 0)], "{now:?}");
    assert_eq!(jobs(&pool.dir.join("none.sock")).unwrap(), None);
}
