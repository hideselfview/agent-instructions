use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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

/// A pool that runs in a thread of the test on the build root <root>, until
/// the value drops.
struct Running {
    root: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<Result<()>>>,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Running {
    /// A pool of <total> tokens on a build root named <name>, a short path
    /// since a socket's path must fit in SUN_LEN, which the scratch folder's
    /// does not.
    fn start(name: &str, total: u32) -> Running {
        let root = crate::testing::test_dir(name);
        let jobs = crate::token_pool::jobs_dir(&root);
        std::fs::create_dir_all(&jobs).unwrap();
        let listener = listen(&crate::token_pool::socket(&root)).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let lines = Arc::new(Mutex::new(Vec::new()));
        let thread = {
            let (stop, lines) = (stop.clone(), lines.clone());
            std::thread::spawn(move || {
                run(
                    &listener,
                    &jobs,
                    total,
                    &mut |line| {
                        lines.lock().unwrap().push(line.to_string());
                        Ok(())
                    },
                    &|| Ok(Pressure::Normal),
                    &stop,
                )
            })
        };
        Running {
            root,
            stop,
            thread: Some(thread),
            lines,
        }
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap().unwrap();
        }
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

/// A job whose connection closes while its processes hold every token
/// gives each of them back: the next job gets them all.
#[test]
fn every_token_a_job_held_comes_back_when_its_connection_closes() {
    let pool = Running::start("tp-back", 2);
    let first = Joined::join(&pool.root, 1_000, "first").unwrap();
    let held = [take(&first).unwrap(), take(&first).unwrap()];
    drop(first);
    let second = Joined::join(&pool.root, 2_000, "second").unwrap();
    let _taken = [take(&second).unwrap(), take(&second).unwrap()];
    drop(held);
    let ended: Vec<String> = pool
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("ended: first"))
        .collect();
    assert_eq!(ended.len(), 1, "{:?}", pool.lines());
    assert!(ended[0].ends_with("; 2 tokens came back"), "{}", ended[0]);
}

/// Ten jobs that each run four processes one after another share two
/// tokens, and every job ends.
#[test]
fn many_jobs_share_two_tokens_and_all_end() {
    let pool = Running::start("tp-many", 2);
    std::thread::scope(|scope| {
        for at in 0..10 {
            let root = &pool.root;
            scope.spawn(move || {
                let joined = Joined::join(root, at, &format!("job {at}")).unwrap();
                for _ in 0..4 {
                    let mut token = take(&joined).unwrap();
                    std::io::Write::write_all(&mut token, b"+").unwrap();
                }
            });
        }
    });
    let lines = pool.lines();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("ended: job "))
            .count(),
        10,
        "{lines:?}"
    );
}

/// The pool answers a hello with its protocol, its code, its process and
/// its tokens.
#[test]
fn the_pool_says_who_it_is() {
    let pool = Running::start("tp-hello", 3);
    let said = hello(&crate::token_pool::socket(&pool.root))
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
