use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::*;

/// A job's FIFO as a count of tokens, which the test's processes take and
/// give back.
#[derive(Clone, Default)]
struct Fake(Rc<Cell<u32>>);

impl Pipe for Fake {
    fn count(&self) -> std::io::Result<u32> {
        Ok(self.0.get())
    }

    fn take(&mut self, count: u32) -> u32 {
        let taken = count.min(self.0.get());
        self.0.set(self.0.get() - taken);
        taken
    }

    fn give(&mut self) -> bool {
        self.0.set(self.0.get() + 1);
        true
    }

    fn fd(&self) -> Option<RawFd> {
        None
    }
}

impl Fake {
    /// A process of the job takes a token from the FIFO, when it holds one.
    fn read(&self) -> bool {
        let count = self.0.get();
        if count == 0 {
            return false;
        }
        self.0.set(count - 1);
        true
    }

    /// A process of the job gives its token back.
    fn write(&self) {
        self.0.set(self.0.get() + 1);
    }
}

fn after(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
}

/// With one token, the job that started first gets it, whichever joined
/// first.
#[test]
fn the_one_token_goes_to_the_job_that_started_first() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(1);
    let (young, old) = (Fake::default(), Fake::default());
    pool.join(2_000, "young", young.clone(), start);
    pool.join(1_000, "old", old.clone(), start);
    pool.step(start, Pressure::Normal);
    assert_eq!((old.0.get(), young.0.get()), (1, 0));
}

/// Once the jobs' processes hold every token and an older job's process
/// wants another, the token a younger job's process gives back goes to the
/// older job.
#[test]
fn a_token_a_younger_job_gives_back_goes_to_an_older_job_that_waits() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (young, old) = (Fake::default(), Fake::default());
    pool.join(2_000, "young", young.clone(), start);
    pool.join(1_000, "old", old.clone(), start);
    pool.step(start, Pressure::Normal);
    assert_eq!((old.0.get(), young.0.get()), (1, 1));
    assert!(old.read() && young.read());
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(
        (old.0.get(), young.0.get()),
        (0, 0),
        "the pool has none left"
    );
    young.write();
    pool.step(after(start, 40), Pressure::Normal);
    assert_eq!((old.0.get(), young.0.get()), (1, 0));
}

/// A spare token that no process takes comes back to the pool after
/// `IDLE`, and the job's next spare comes only after twice as long.
#[test]
fn an_untaken_spare_comes_back_and_the_next_waits_longer() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(4);
    let job = Fake::default();
    pool.join(1_000, "job", job.clone(), start);
    pool.step(start, Pressure::Normal);
    assert_eq!(job.0.get(), 1);
    pool.step(after(start, 99), Pressure::Normal);
    assert_eq!(job.0.get(), 1);
    pool.step(after(start, 100), Pressure::Normal);
    assert_eq!(job.0.get(), 0, "the idle spare came back");
    pool.step(after(start, 299), Pressure::Normal);
    assert_eq!(job.0.get(), 0);
    pool.step(after(start, 300), Pressure::Normal);
    assert_eq!(job.0.get(), 1, "the next spare after 200 ms");
    assert!(job.read());
    pool.step(after(start, 320), Pressure::Normal);
    assert_eq!(
        job.0.get(),
        1,
        "a job that took its spare gets the next at once"
    );
}

/// A job keeps at most one spare token: the pool takes back the others its
/// processes give back.
#[test]
fn a_job_keeps_at_most_one_spare() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let job = Fake::default();
    pool.join(1_000, "job", job.clone(), start);
    for at in 0..3 {
        pool.step(after(start, at * 20), Pressure::Normal);
        assert!(job.read());
    }
    job.write();
    job.write();
    job.write();
    pool.step(after(start, 60), Pressure::Normal);
    assert_eq!(job.0.get(), 1);
    assert_eq!(pool.free(), 2);
}

/// The pool hands out no token while the memory pressure is not normal,
/// takes back each token that comes back meanwhile, logs what it handed out
/// in the seconds before, and starts again once the pressure is normal.
#[test]
fn no_token_goes_out_while_the_pressure_is_not_normal() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(4);
    let job = Fake::default();
    pool.join(1_000, "job a", job.clone(), start);
    pool.step(start, Pressure::Normal);
    assert!(job.read());
    pool.step(after(start, 20), Pressure::Normal);
    assert!(job.read());
    let lines = pool.step(after(start, 40), Pressure::Warning);
    assert_eq!(job.0.get(), 0);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("memory pressure is warning (level 2)"),
        "{}",
        lines[0]
    );
    assert!(
        lines[0]
            .contains("it handed out 2 tokens (2 to job a); jobs' processes hold 2 of 4 tokens"),
        "{}",
        lines[0]
    );
    job.write();
    for at in [60, 80, 400, 2_000] {
        assert!(pool.step(after(start, at), Pressure::Critical).is_empty());
        assert_eq!(job.0.get(), 0, "at {at} ms");
    }
    assert_eq!(pool.free(), 3, "the token given back is the pool's");
    let lines = pool.step(after(start, 2_040), Pressure::Normal);
    assert_eq!(
        lines,
        vec!["memory pressure is normal again after 2.0 s; jobs' processes hold 1 of 4 tokens"]
    );
    assert_eq!(job.0.get(), 1);
}

/// Every token a job held comes back when it leaves, the ones its
/// processes still held included, and the next job gets them.
#[test]
fn a_job_that_leaves_gives_back_every_token() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let first = Fake::default();
    let (age, _) = pool.join(1_000, "first", first.clone(), start);
    for at in 0..3 {
        pool.step(after(start, at * 20), Pressure::Normal);
        assert!(first.read());
    }
    assert_eq!(pool.free(), 0);
    let line = pool.leave(age, after(start, 60)).unwrap();
    assert!(line.contains("the pool gave it 3 tokens"), "{line}");
    assert!(line.ends_with(", and 3 tokens came back"), "{line}");
    assert_eq!(pool.free(), 3);
    let second = Fake::default();
    pool.join(2_000, "second", second.clone(), after(start, 60));
    for at in 0..3 {
        pool.step(after(start, 80 + at * 20), Pressure::Normal);
        assert!(second.read(), "token {at}");
    }
}

/// Forty jobs, each with work for several processes at once, share four
/// tokens: every job finishes, oldest first, and the processes never hold
/// more tokens than the pool has.
#[test]
fn many_jobs_share_the_tokens_and_all_finish() {
    const JOBS: usize = 40;
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(4);
    // Each job: its FIFO, its age, the units it has left to start, and the
    // ticks each of its running units has left.
    let mut jobs: Vec<(Fake, Age, u32, Vec<u32>)> = (0..JOBS)
        .map(|at| {
            let pipe = Fake::default();
            let (age, _) = pool.join(at as i64, "job", pipe.clone(), start);
            (pipe, age, 3 + (at as u32 % 4), Vec::new())
        })
        .collect();
    let mut ended = Vec::new();
    for tick in 0..20_000u64 {
        let now = after(start, tick * 20);
        pool.step(now, Pressure::Normal);
        for (pipe, _, left, running) in jobs.iter_mut() {
            for ticks in running.iter_mut() {
                *ticks -= 1;
                if *ticks == 0 {
                    pipe.write();
                }
            }
            running.retain(|ticks| *ticks > 0);
            while *left > 0 && pipe.read() {
                *left -= 1;
                running.push(2);
            }
        }
        let held: u32 = jobs
            .iter()
            .map(|(_, _, _, running)| running.len() as u32)
            .sum();
        assert!(held <= 4, "{held} tokens held at tick {tick}");
        jobs.retain(|(_, age, left, running)| {
            let done = *left == 0 && running.is_empty();
            if done {
                pool.leave(*age, now);
                ended.push(age.started_ms);
            }
            !done
        });
        if jobs.is_empty() {
            break;
        }
    }
    assert!(jobs.is_empty(), "{} jobs never finished", jobs.len());
    assert_eq!(ended.len(), JOBS);
    assert_eq!(pool.free(), 4);
    let first: Vec<i64> = ended.iter().take(4).copied().collect();
    assert!(
        first.iter().all(|started| *started < 8),
        "the oldest jobs finish first: {ended:?}"
    );
}
