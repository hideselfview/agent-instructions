use super::*;
use crate::token_pool_job::Joined;
use std::time::Instant;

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

/// A take, a try, a keep and a part name the FIFO of their job and what
/// they want, and read back as they were written.
#[test]
fn a_take_a_try_a_keep_and_a_part_read_back_what_they_named() {
    let fifo = Path::new("/v/.token-pool/jobs/77.0");
    let want = Want {
        count: 3,
        lends_as: Some("12.34".to_string()),
        borrows_from: None,
    };
    assert_eq!(
        parse_ask(&take_line(fifo, &want)).unwrap(),
        AskLine {
            ask: Ask::Take,
            want: want.clone(),
            fifo: fifo.to_path_buf()
        }
    );
    assert_eq!(
        parse_ask(&try_line(fifo)).unwrap(),
        AskLine {
            ask: Ask::Try,
            want: Want::one(),
            fifo: fifo.to_path_buf()
        }
    );
    let borrowing = Want {
        count: 2,
        lends_as: None,
        borrows_from: Some("12.34".to_string()),
    };
    assert_eq!(
        parse_ask(&keep_line(fifo, &borrowing, 1)).unwrap(),
        AskLine {
            ask: Ask::Keep { borrowed: 1 },
            want: borrowing,
            fifo: fifo.to_path_buf()
        }
    );
    let part = Path::new("/v/.token-pool/jobs/80.0");
    assert_eq!(
        parse_part(&part_line(fifo, part)).unwrap(),
        (fifo.to_path_buf(), part.to_path_buf())
    );
    assert_eq!(parse_granted(&granted_answer(2)), Some(2));
    assert!(parse_ask("take 1 1 - - /f\n").is_err(), "another protocol");
    assert!(parse_ask("take 2 0 - - /f\n").is_err(), "no token");
    assert!(parse_ask("take 2 /f\n").is_err(), "no count");
    assert!(parse_ask("join 2 2 3 /f\tx\n").is_err());
}

/// The tokens a job holds in the pool's `jobs` answer, once it holds
/// <tokens>, which it reaches within 10 seconds or the test fails.
fn job_holds(pool: &crate::testing::TokenPool, what: &str, tokens: u32) {
    let socket = crate::token_pool::socket(&pool.dir);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = jobs(&socket).unwrap();
        let held = now
            .as_ref()
            .and_then(|now| now.jobs.iter().find(|job| job.what == what))
            .map(|job| job.tokens);
        if held == Some(tokens) {
            return;
        }
        assert!(Instant::now() < deadline, "the pool says {now:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Waits until the pool logs that the job <what> joined it again with the
/// tokens the last pool handed it.
fn joined_again(pool: &crate::testing::TokenPool, what: &str) {
    pool.lines_once(|lines| {
        lines.iter().any(|line| {
            line.starts_with(&format!("joined: {what} "))
                && line.contains("the last pool handed it")
        })
    });
}

/// Takes a token of <job> in a thread of <scope>, which sends on the
/// returned channel once the pool grants it and then gives it back.
fn request<'scope>(
    scope: &'scope std::thread::Scope<'scope, '_>,
    job: &'scope Joined,
) -> std::sync::mpsc::Receiver<()> {
    let (granted, waited) = std::sync::mpsc::channel();
    scope.spawn(move || {
        let token = crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
            .unwrap()
            .unwrap();
        granted.send(()).unwrap();
        drop(token);
    });
    waited
}

/// A job whose pool starts again carries on: it joins the new pool, which
/// counts the token its process holds from its FIFO as the job's (the old
/// pool's handoff), so the request that waited when the pool stopped is
/// granted only once that token comes back; then the job ends in the new
/// pool.
#[test]
fn a_job_whose_pool_starts_again_keeps_its_fifo_tokens_and_its_waiting_request() {
    let mut pool = running("tp-again-fifo", 1);
    let job = Joined::join(&pool.dir, 1_000, "job").unwrap();
    let mut from_fifo = take(&job).unwrap();
    job_holds(&pool, "job", 1);
    std::thread::scope(|scope| {
        let waited = request(scope, &job);
        pool.restart();
        joined_again(&pool, "job");
        job_holds(&pool, "job", 1);
        assert!(
            waited.recv_timeout(Duration::from_millis(300)).is_err(),
            "the request waits while the job's process holds the pool's one token"
        );
        std::io::Write::write_all(&mut from_fifo, b"+").unwrap();
        waited
            .recv_timeout(Duration::from_secs(10))
            .expect("the new pool grants the request once the token comes back");
    });
    drop(job);
    let lines = pool.lines_once(|lines| lines.iter().any(|line| line.starts_with("ended: job")));
    assert!(
        lines.iter().any(
            |line| line == "the pool stops and hands the next pool the 1 token it handed 1 job"
        ),
        "{lines:?}"
    );
}

/// A compile that holds a token when its pool starts again tells the new
/// pool, which counts the token as the job's: the job's next request waits
/// until the compile gives it back.
#[test]
fn a_compile_keeps_its_token_when_its_pool_starts_again() {
    let mut pool = running("tp-again-keep", 1);
    let job = Joined::join(&pool.dir, 1_000, "job").unwrap();
    let compile = crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
        .unwrap()
        .unwrap();
    job_holds(&pool, "job", 1);
    pool.restart();
    joined_again(&pool, "job");
    job_holds(&pool, "job", 1);
    std::thread::scope(|scope| {
        let waited = request(scope, &job);
        assert!(
            waited.recv_timeout(Duration::from_millis(300)).is_err(),
            "the next request waits while the compile holds the pool's one token"
        );
        drop(compile);
        waited
            .recv_timeout(Duration::from_secs(10))
            .expect("the new pool grants the request once the compile gives its token back");
    });
}

/// With one token, the token of a request goes to the job that started
/// first when the younger job's request waited longer, and the token that a
/// closed request gave back goes to the next.
#[test]
fn a_closed_request_gives_its_token_to_the_oldest_jobs_waiting_request() {
    let pool = running("tp-take", 1);
    let old = Joined::join(&pool.dir, 1_000, "old").unwrap();
    let young = Joined::join(&pool.dir, 2_000, "young").unwrap();
    let held = crate::token_request::take(young.fifo(), &crate::token_pool::Want::one())
        .unwrap()
        .unwrap();
    let (granted, order) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for (name, fifo) in [("young", young.fifo()), ("old", old.fifo())] {
            let granted = granted.clone();
            scope.spawn(move || {
                let token = crate::token_request::take(fifo, &crate::token_pool::Want::one())
                    .unwrap()
                    .unwrap();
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

/// A try gets the job's free token at once, and the next try, with no
/// token free, comes back busy instead of waiting; the tried token counts as
/// the job's until it drops.
#[test]
fn a_try_gets_a_free_token_or_comes_back_busy() {
    let pool = running("tp-try", 2);
    let job = Joined::join(&pool.dir, 1_000, "job").unwrap();
    let _first = crate::token_request::take(job.fifo(), &crate::token_pool::Want::one())
        .unwrap()
        .unwrap();
    let tried = crate::token_request::take_if_free(job.fifo()).unwrap();
    assert!(tried.is_some(), "the pool's second token is free");
    job_holds(&pool, "job", 2);
    assert!(
        crate::token_request::take_if_free(job.fifo())
            .unwrap()
            .is_none(),
        "no token is free"
    );
    drop(tried);
    job_holds(&pool, "job", 1);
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

/// A token that a process read from its part's FIFO, and never gave back as
/// a process that is killed does not, comes back when the part's process
/// ends, and the job's next request gets it.
#[test]
fn a_token_read_from_a_part_comes_back_when_the_part_ends() {
    let pool = running("pool-part", 1);
    let job = Joined::join(&pool.dir, 1_000, "job").unwrap();
    let part = crate::token_pool_job::JoinedPart::join(job.fifo())
        .unwrap()
        .unwrap();
    let mut read = std::fs::File::open(part.fifo()).unwrap();
    let mut byte = [0u8];
    std::io::Read::read_exact(&mut read, &mut byte).unwrap();
    job_holds(&pool, "job", 1);
    let (granted, got) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let token = crate::token_request::take(job.fifo(), &Want::one())
                .unwrap()
                .unwrap();
            granted.send(()).unwrap();
            drop(token);
        });
        drop(part);
        got.recv_timeout(Duration::from_secs(10))
            .expect("the part's token came back");
    });
}
