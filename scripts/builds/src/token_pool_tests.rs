use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::*;

/// A job's FIFO as a count of tokens, which the test's processes take and
/// give back.
#[derive(Clone, Default)]
struct Fake(Rc<Cell<u32>>);

impl Pipe for Fake {
    fn drain(&mut self) -> std::io::Result<u32> {
        Ok(self.0.replace(0))
    }

    fn give(&mut self, count: u32) -> u32 {
        self.0.set(self.0.get() + count);
        count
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

/// A hungry job gets every free token, and a younger job gets none until
/// the older one leaves some untaken.
#[test]
fn a_hungry_job_gets_every_free_token_before_a_younger_job_gets_one() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(4);
    let (young, old) = (Fake::default(), Fake::default());
    pool.join(2_000, "young", young.clone(), start);
    pool.join(1_000, "old", old.clone(), start);
    pool.step(start, Pressure::Normal);
    assert_eq!((old.0.get(), young.0.get()), (4, 0));
    assert!(old.read() && old.read() && old.read());
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(
        (old.0.get(), young.0.get()),
        (1, 0),
        "the old job left a token: it gets one spare, the young job the last token"
    );
    assert_eq!(pool.free(), 0);
}

/// An older job that waits for a token gets the next one, even while a
/// younger job keeps spare tokens in its FIFO: the pool takes the younger
/// job's spares and the token a younger job's process gives back.
#[test]
fn an_older_hungry_job_gets_the_next_token_while_a_younger_job_has_spares() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(4);
    let (young, old) = (Fake::default(), Fake::default());
    pool.join(2_000, "young", young.clone(), start);
    pool.step(start, Pressure::Normal);
    assert_eq!(young.0.get(), 4);
    assert!(young.read() && young.read());
    pool.join(1_000, "old", old.clone(), after(start, 10));
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(
        (old.0.get(), young.0.get()),
        (2, 0),
        "the young job's two spares went to the old job"
    );
    assert!(old.read() && old.read());
    young.write();
    pool.step(after(start, 40), Pressure::Normal);
    assert_eq!(
        (old.0.get(), young.0.get()),
        (1, 0),
        "the token the young job gave back went to the old job"
    );
}

/// A job that leaves its tokens untaken keeps getting one spare, until it
/// has kept spares for `IDLE`; its next spare then comes only after twice as
/// long, and once a process takes it the job gets every free token.
#[test]
fn an_untaken_spare_comes_back_and_the_next_waits_longer() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(4);
    let job = Fake::default();
    pool.join(1_000, "job", job.clone(), start);
    pool.step(start, Pressure::Normal);
    assert_eq!(job.0.get(), 4, "a job that joins is hungry");
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(job.0.get(), 1, "a job that took none gets one spare");
    pool.step(after(start, 119), Pressure::Normal);
    assert_eq!(job.0.get(), 1);
    pool.step(after(start, 120), Pressure::Normal);
    assert_eq!(job.0.get(), 0, "the job kept spares for IDLE");
    pool.step(after(start, 319), Pressure::Normal);
    assert_eq!(job.0.get(), 0);
    pool.step(after(start, 320), Pressure::Normal);
    assert_eq!(job.0.get(), 1, "the next spare after 200 ms");
    assert!(job.read());
    pool.step(after(start, 340), Pressure::Normal);
    assert_eq!(
        job.0.get(),
        3,
        "a job that took its spare gets every free token at once"
    );
}

/// The pool hands out no token while the memory pressure is not normal,
/// takes back each token that comes back meanwhile, logs what the jobs'
/// processes took in the seconds before, and starts again once the pressure
/// is normal.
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
        lines[0].contains(
            "jobs' processes took 2 tokens more than they gave back (2 by job a); they hold 2 of 4 tokens"
        ),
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
    pool.step(start, Pressure::Normal);
    assert!(first.read() && first.read() && first.read());
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(pool.free(), 0);
    let line = pool.leave(age, after(start, 60)).unwrap();
    assert!(line.contains("at most 3 at once"), "{line}");
    assert!(line.ends_with(", and 3 tokens came back"), "{line}");
    assert_eq!(pool.free(), 3);
    let second = Fake::default();
    pool.join(2_000, "second", second.clone(), after(start, 60));
    pool.step(after(start, 80), Pressure::Normal);
    assert_eq!(second.0.get(), 3);
}

/// A job's end line says what its processes held on average, and what they
/// held while an older job was joined.
#[test]
fn a_job_that_ends_says_what_it_held_while_an_older_job_ran() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (young, old) = (Fake::default(), Fake::default());
    let (young_age, _) = pool.join(2_000, "young", young.clone(), start);
    let (old_age, _) = pool.join(1_000, "old", old.clone(), start);
    pool.step(start, Pressure::Normal);
    assert!(old.read() && old.read());
    for at in 1..=50 {
        pool.step(after(start, at * 20), Pressure::Normal);
    }
    let line = pool.leave(old_age, after(start, 1_000)).unwrap();
    assert!(
        line.contains("its processes held 2.0 tokens on average and at most 2"),
        "{line}"
    );
    for at in 51..=100 {
        pool.step(after(start, at * 20), Pressure::Normal);
        while young.read() {}
    }
    let line = pool.leave(young_age, after(start, 2_000)).unwrap();
    assert!(
        line.contains(
            "its processes held 1.0 tokens on average (0.0 while an older job was joined)"
        ),
        "{line}"
    );
}

/// A pseudo-random number generator for the test: xorshift64.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

/// Under random takes, gives back, job ends and pressure changes, the pool's
/// count stays exact: each job's tokens are those its processes hold and
/// those in its FIFO, the pool's free tokens are the rest, and every token
/// comes back once every job has ended.
#[test]
fn the_count_stays_exact_under_random_takes_returns_and_ends() {
    const TOTAL: u32 = 6;
    for seed in 1..=20u64 {
        let start = Instant::now();
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut pool: Pool<Fake> = Pool::new(TOTAL);
        // Each job: its FIFO, its age, and the tokens its processes hold.
        let mut jobs: Vec<(Fake, Age, u32)> = Vec::new();
        let check = |pool: &Pool<Fake>, jobs: &[(Fake, Age, u32)], when: &str| {
            let mut handed = 0;
            for (pipe, age, held) in jobs {
                let job = &pool.jobs[age];
                assert_eq!(
                    job.counted(),
                    held + pipe.0.get(),
                    "seed {seed}, {when}: a job's tokens are those its processes hold and those in its FIFO"
                );
                handed += job.counted();
            }
            assert_eq!(pool.free() + handed, TOTAL, "seed {seed}, {when}");
        };
        for round in 0..100u64 {
            for _ in 0..random.below(8) {
                match random.below(10) {
                    0 => {
                        let started = random.below(1_000) as i64;
                        let pipe = Fake::default();
                        let (age, _) =
                            pool.join(started, "job", pipe.clone(), after(start, round * 20));
                        jobs.push((pipe, age, 0));
                    }
                    1 if !jobs.is_empty() => {
                        // The job's process ends while its processes hold
                        // tokens and its FIFO has some.
                        let (_, age, _) =
                            jobs.swap_remove(random.below(jobs.len() as u64) as usize);
                        pool.leave(age, after(start, round * 20));
                    }
                    2..=5 if !jobs.is_empty() => {
                        let at = random.below(jobs.len() as u64) as usize;
                        if jobs[at].0.read() {
                            jobs[at].2 += 1;
                        }
                    }
                    6..=9 if !jobs.is_empty() => {
                        let at = random.below(jobs.len() as u64) as usize;
                        if jobs[at].2 > 0 {
                            jobs[at].0.write();
                            jobs[at].2 -= 1;
                        }
                    }
                    _ => {}
                }
                check(&pool, &jobs, &format!("round {round}, before the look"));
            }
            let pressure = if random.below(10) == 0 {
                Pressure::Warning
            } else {
                Pressure::Normal
            };
            pool.step(after(start, round * 20), pressure);
            check(&pool, &jobs, &format!("round {round}, after the look"));
        }
        for (_, age, _) in jobs.drain(..) {
            pool.leave(age, after(start, 2_000));
        }
        assert_eq!(pool.free(), TOTAL, "seed {seed}: every token came back");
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

/// With one token, a request of the job that started first is granted before
/// an earlier request of a younger job, and the request counts as a token its
/// job holds.
#[test]
fn an_older_jobs_request_is_granted_before_a_younger_jobs() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(1);
    let (young_pipe, old_pipe) = (Fake::default(), Fake::default());
    let (young, _) = pool.join(2_000, "young", young_pipe, start);
    let (old, _) = pool.join(1_000, "old", old_pipe, start);
    let asked_by_young = pool.ask(young, Want::one()).unwrap();
    let asked_by_old = pool.ask(old, Want::one()).unwrap();
    pool.step(start, Pressure::Normal);
    assert_eq!(pool.granted(), [asked_by_old]);
    assert_eq!(pool.free(), 0);
    pool.step(after(start, 20), Pressure::Normal);
    assert!(pool.granted().is_empty(), "the one token is the old job's");
    pool.end(asked_by_old);
    // The old job may hold a spare token in its FIFO for a few looks, and
    // then the young job's request gets the token.
    let granted = (2..200).find_map(|look| {
        pool.step(after(start, 20 * look), Pressure::Normal);
        pool.granted().first().copied()
    });
    assert_eq!(granted, Some(asked_by_young));
}

/// A request that ends, granted or not, leaves its job holding no token for
/// it, and a job that leaves ends its requests.
#[test]
fn an_ended_request_gives_its_token_back() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let (first, second, third) = (
        pool.ask(age, Want::one()).unwrap(),
        pool.ask(age, Want::one()).unwrap(),
        pool.ask(age, Want::one()).unwrap(),
    );
    pool.step(start, Pressure::Normal);
    assert_eq!(
        pool.granted(),
        [first, second],
        "two tokens, three requests"
    );
    pool.end(first);
    pool.end(third);
    assert_eq!(pool.free(), 1, "the second request holds the other token");
    pool.end(first);
    assert_eq!(
        pool.free(),
        1,
        "ending a request twice gives back one token"
    );
    let line = pool.leave(age, after(start, 20)).unwrap();
    assert!(line.ends_with(", and 1 token came back"), "{line}");
    assert_eq!(pool.free(), 2);
    assert_eq!(pool.ask(age, Want::one()), Err(Refused::Ended));
    pool.end(second);
    assert_eq!(pool.free(), 2);
}

/// A job's tries take the tokens free for it at the next look, after its
/// waiting requests, and the look turns down every other try at once, so no
/// try waits for a token to come back.
#[test]
fn a_try_takes_a_free_token_at_the_next_look_or_is_turned_down() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let asked = pool.ask(age, Want::one()).unwrap();
    let tries: Vec<Request> = (0..3).map(|_| pool.try_ask(age).unwrap()).collect();
    pool.step(start, Pressure::Normal);
    assert_eq!(
        pool.granted(),
        [asked, tries[0], tries[1]],
        "three tokens: the request first, then two tries"
    );
    assert_eq!(pool.turned_down(), [tries[2]]);
    assert_eq!(pool.free(), 0);
    let late = pool.try_ask(age).unwrap();
    pool.end(tries[0]);
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(
        pool.granted(),
        [late],
        "the token the try gave back is free"
    );
    assert!(pool.turned_down().is_empty());
}

/// An older job that wants every free token takes them before a younger
/// job's try, which the look then turns down, and a try waits through no
/// look while the memory pressure is not normal.
#[test]
fn a_try_gets_no_token_an_older_job_wants_or_while_the_pressure_is_high() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (young_pipe, old_pipe) = (Fake::default(), Fake::default());
    let (young, _) = pool.join(2_000, "young", young_pipe, start);
    pool.join(1_000, "old", old_pipe.clone(), start);
    let tried = pool.try_ask(young).unwrap();
    pool.step(start, Pressure::Normal);
    assert!(pool.granted().is_empty());
    assert_eq!(pool.turned_down(), [tried]);
    assert_eq!(old_pipe.0.get(), 2, "the hungry old job got both tokens");
    assert!(old_pipe.read() && old_pipe.read());
    old_pipe.write();
    old_pipe.write();
    let second = pool.try_ask(young).unwrap();
    pool.step(after(start, 20), Pressure::Warning);
    assert_eq!(pool.free(), 2, "the old job gave both tokens back");
    assert!(pool.granted().is_empty());
    assert_eq!(pool.turned_down(), [second]);
}

/// No request is granted while the memory pressure is not normal, and the
/// waiting request is granted once it is.
#[test]
fn no_request_is_granted_while_the_pressure_is_not_normal() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(1);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let asked = pool.ask(age, Want::one()).unwrap();
    pool.step(start, Pressure::Warning);
    assert!(pool.granted().is_empty());
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(pool.granted(), [asked]);
}

/// The pool says, for each job oldest first, the tokens it holds, whether it
/// waits, and how long it waited: until now while it waits, until its first
/// token once it has run.
#[test]
fn the_pool_says_each_jobs_tokens_and_how_long_it_waited() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(1);
    let (young, old) = (Fake::default(), Fake::default());
    pool.join(2_000, "young", young.clone(), start);
    pool.join(1_000, "old", old.clone(), start);
    pool.step(after(start, 500), Pressure::Normal);
    // The old job's process takes its token at once; the young job waits.
    assert!(old.read());
    pool.step(after(start, 520), Pressure::Normal);
    let now = pool.now(after(start, 3_000));
    assert_eq!(now.total, 1);
    let seen: Vec<(&str, u32, bool, u64)> = now
        .jobs
        .iter()
        .map(|job| (job.what.as_str(), job.tokens, job.waiting, job.waited_ms))
        .collect();
    assert_eq!(
        seen,
        vec![("old", 1, false, 520), ("young", 0, true, 3_000)],
        "{now:?}"
    );
    assert_eq!(now.jobs[0].started_ms, 1_000);
}

/// <count> tokens, lent as <lends_as> and borrowed from <borrows_from>.
fn want(count: u32, lends_as: Option<&str>, borrows_from: Option<&str>) -> Want {
    Want {
        count,
        lends_as: lends_as.map(str::to_string),
        borrows_from: borrows_from.map(str::to_string),
    }
}

/// The tokens the pool says the job at <age> holds at <now>.
fn tokens_of(pool: &Pool<Fake>, age: Age, now: Instant) -> u32 {
    let job = &pool.jobs[&age];
    pool.now(now)
        .jobs
        .into_iter()
        .find(|seen| seen.what == job.what)
        .map_or(0, |seen| seen.tokens)
}

/// A request for several tokens gets none of them until all are free, and
/// then all at once.
#[test]
fn a_request_for_several_tokens_gets_all_of_them_at_once() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let (old, _) = pool.join(1_000, "old", Fake::default(), start);
    let (young, _) = pool.join(2_000, "young", Fake::default(), start);
    let first = pool.ask(old, Want::one()).unwrap();
    let several = pool.ask(young, want(3, None, None)).unwrap();
    pool.step(start, Pressure::Normal);
    assert_eq!(pool.granted(), [first]);
    assert_eq!(
        tokens_of(&pool, young, start),
        0,
        "it needs three, and holds none of the two"
    );
    pool.end(first);
    // The old job may hold a spare in its FIFO for a few looks, and then
    // the young job's request gets all three.
    let granted = (1..200).find_map(|look| {
        pool.step(after(start, 20 * look), Pressure::Normal);
        pool.granted().first().copied()
    });
    assert_eq!(granted, Some(several));
    assert_eq!(pool.free(), 0);
}

/// Two requests that each need most of the pool never hold part of what
/// they need while they wait, so neither waits for the other: the first is
/// granted, and the second once the first ends.
#[test]
fn two_requests_for_several_tokens_never_wait_on_each_other() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let (one, _) = pool.join(1_000, "one", Fake::default(), start);
    let (two, _) = pool.join(2_000, "two", Fake::default(), start);
    let first = pool.ask(one, want(2, None, None)).unwrap();
    let second = pool.ask(two, want(2, None, None)).unwrap();
    pool.step(start, Pressure::Normal);
    assert_eq!(pool.granted(), [first]);
    assert_eq!(tokens_of(&pool, two, start), 0);
    pool.end(first);
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(pool.granted(), [second]);
}

/// An older request that waits for several tokens keeps the free ones from
/// younger jobs, so it is never passed over.
#[test]
fn a_request_that_waits_for_several_tokens_keeps_younger_jobs_from_the_free_ones() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let (holder, _) = pool.join(500, "holder", Fake::default(), start);
    let (old, _) = pool.join(1_000, "old", Fake::default(), start);
    let young_pipe = Fake::default();
    let (young, _) = pool.join(2_000, "young", young_pipe.clone(), start);
    let held = pool.ask(holder, Want::one()).unwrap();
    pool.step(start, Pressure::Normal);
    pool.granted();
    // The holder's own FIFO is hungry and takes the other two; it gives
    // them back untaken at the next look.
    let several = pool.ask(old, want(3, None, None)).unwrap();
    let one = pool.ask(young, Want::one()).unwrap();
    for look in 1..20 {
        pool.step(after(start, 20 * look), Pressure::Normal);
        assert!(pool.granted().is_empty(), "look {look}");
        assert_eq!(young_pipe.0.get(), 0, "look {look}");
    }
    pool.end(held);
    let granted: Vec<Request> = (20..200)
        .flat_map(|look| {
            pool.step(after(start, 20 * look), Pressure::Normal);
            pool.granted()
        })
        .take(1)
        .collect();
    assert_eq!(granted, [several]);
    assert_eq!(tokens_of(&pool, young, after(start, 4_000)), 0);
    pool.end(several);
    let granted = (200..400).find_map(|look| {
        pool.step(after(start, 20 * look), Pressure::Normal);
        pool.granted().first().copied()
    });
    assert_eq!(granted, Some(one));
}

/// A request for more tokens than the pool has is refused at once.
#[test]
fn a_request_for_more_tokens_than_the_pool_has_is_refused() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    assert_eq!(
        pool.ask(age, want(3, None, None)),
        Err(Refused::TooMany { need: 3 })
    );
    assert!(pool.jobs[&age].requests.is_empty());
}

/// A request of a process that a `builds token` started borrows that
/// `builds token`'s token, which only waits for it: it is granted at once in
/// a full pool, and gives the token back to its lender when it ends, which
/// lends it again.
#[test]
fn a_nested_request_runs_on_its_lenders_token_in_a_full_pool() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(1);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let outer = pool.ask(age, want(1, Some("outer"), None)).unwrap();
    pool.step(start, Pressure::Normal);
    assert_eq!(pool.granted(), [outer]);
    let inner = pool.ask(age, want(1, None, Some("outer"))).unwrap();
    assert_eq!(pool.granted(), [inner], "granted at once");
    assert_eq!(pool.borrowed(inner), Some(1));
    assert_eq!(pool.free(), 0);
    assert_eq!(tokens_of(&pool, age, start), 1, "one token for the two");
    let sibling = pool.ask(age, want(1, None, Some("outer"))).unwrap();
    pool.step(after(start, 20), Pressure::Normal);
    assert!(
        pool.granted().is_empty(),
        "the lender lends its one token to one request at a time"
    );
    pool.end(inner);
    assert_eq!(
        pool.granted(),
        [sibling],
        "lent again to the one that waits"
    );
    assert_eq!(pool.free(), 0);
    pool.end(sibling);
    let again = pool.ask(age, want(1, None, Some("outer"))).unwrap();
    assert_eq!(pool.granted(), [again], "lent again");
}

/// When a request that borrows and lends ends, as a nested `builds token`
/// that is killed while its command runs, the request that borrows from it
/// borrows from its lender instead, so the token counts once and its lender
/// lends it to no one else.
#[test]
fn a_borrower_of_an_ended_borrower_borrows_from_the_lender_above() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(1);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let outer = pool.ask(age, want(1, Some("outer"), None)).unwrap();
    pool.step(start, Pressure::Normal);
    assert_eq!(pool.granted(), [outer]);
    let middle = pool
        .ask(age, want(1, Some("middle"), Some("outer")))
        .unwrap();
    let inner = pool.ask(age, want(1, None, Some("middle"))).unwrap();
    assert_eq!(pool.granted(), [middle, inner]);
    pool.end(middle);
    assert_eq!(pool.borrowed(inner), Some(1), "from the outer request");
    let other = pool.ask(age, want(1, None, Some("outer"))).unwrap();
    assert!(pool.granted().is_empty(), "the inner request runs on it");
    assert_eq!(tokens_of(&pool, age, start), 1);
    pool.end(inner);
    assert_eq!(pool.granted(), [other]);
    pool.end(other);
    let late = pool.ask(age, want(1, None, Some("middle"))).unwrap();
    assert_eq!(
        pool.granted(),
        [late],
        "a request that names the ended one borrows from its lender"
    );
}

/// After the pool starts again, a borrower that names a lender that ended
/// under the last pool borrows from the lender its loans moved to, which
/// the last pool handed this one.
#[test]
fn a_kept_borrower_of_an_ended_lender_borrows_from_the_lender_its_loans_moved_to() {
    let start = Instant::now();
    let mut old: Pool<Fake> = Pool::new(1);
    let (age, _) = old.join(1_000, "job", Fake::default(), start);
    let outer = old.ask(age, want(1, Some("outer"), None)).unwrap();
    old.step(start, Pressure::Normal);
    let middle = old
        .ask(age, want(1, Some("middle"), Some("outer")))
        .unwrap();
    let borrower = old.ask(age, want(1, None, Some("middle"))).unwrap();
    assert_eq!(old.granted(), [outer, middle, borrower]);
    old.end(middle);
    let moved = old.moved(age).unwrap().clone();
    let mut pool: Pool<Fake> = Pool::new(1);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    pool.adopt_moved(age, moved);
    let inner = pool.keep(age, want(1, None, Some("middle")), 1).unwrap();
    let outer = pool.keep(age, want(1, Some("outer"), None), 0).unwrap();
    assert_eq!(pool.borrowed(inner), Some(1));
    assert_eq!(tokens_of(&pool, age, start), 1, "the token counts once");
    pool.end(inner);
    pool.end(outer);
    assert_eq!(pool.free(), 1);
}

/// A waiting borrower whose lender ends, and that needs more tokens than the
/// pool has without those it borrowed, is refused, so it never keeps every
/// younger job from the free tokens.
#[test]
fn a_waiting_borrower_that_needs_more_than_the_pool_once_its_lender_ends_is_refused() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let outer = pool.ask(age, want(2, Some("outer"), None)).unwrap();
    pool.step(start, Pressure::Normal);
    assert_eq!(pool.granted(), [outer]);
    let inner = pool.ask(age, want(3, None, Some("outer"))).unwrap();
    assert_eq!(pool.borrowed(inner), Some(2));
    pool.end(outer);
    assert_eq!(
        pool.unlent(),
        [Unlent {
            request: inner,
            need: 3
        }]
    );
    assert!(pool.jobs[&age].requests.is_empty());
    assert_eq!(pool.free(), 2);
}

/// A request refused as unlent whose connection closes before the refusal
/// reaches it is no longer listed as unlent.
#[test]
fn an_unlent_request_that_ends_is_no_longer_unlent() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let outer = pool.ask(age, want(2, Some("outer"), None)).unwrap();
    pool.step(start, Pressure::Normal);
    pool.granted();
    let inner = pool.ask(age, want(3, None, Some("outer"))).unwrap();
    pool.end(outer);
    pool.end(inner);
    assert!(pool.unlent().is_empty());
}

/// A borrower whose lender ends, as when the `builds token` above it is
/// killed, keeps the token it runs on; it comes back when the borrower ends.
#[test]
fn a_borrower_keeps_its_token_when_its_lender_ends() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let outer = pool.ask(age, want(2, Some("outer"), None)).unwrap();
    pool.step(start, Pressure::Normal);
    assert_eq!(pool.granted(), [outer]);
    let inner = pool.ask(age, want(1, None, Some("outer"))).unwrap();
    pool.end(outer);
    assert_eq!(pool.free(), 1, "the lender's other token is free");
    assert_eq!(pool.borrowed(inner), Some(0), "the borrower owns its token");
    pool.end(inner);
    assert_eq!(pool.free(), 2);
}

/// A borrower that needs more tokens than its lender has borrows them all
/// and waits only for the rest.
#[test]
fn a_borrower_waits_only_for_the_tokens_its_lender_lacks() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(2);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let outer = pool.ask(age, want(1, Some("outer"), None)).unwrap();
    pool.step(start, Pressure::Normal);
    pool.granted();
    let inner = pool.ask(age, want(2, None, Some("outer"))).unwrap();
    assert_eq!(pool.borrowed(inner), Some(1));
    pool.step(after(start, 20), Pressure::Normal);
    assert_eq!(pool.granted(), [inner]);
    assert_eq!(pool.free(), 0);
    assert_eq!(tokens_of(&pool, age, after(start, 20)), 2);
    pool.end(outer);
    pool.end(inner);
    assert_eq!(pool.free(), 2);
}

/// After the pool starts again, a lender that keeps its tokens and then its
/// borrower that keeps its own count each token once.
#[test]
fn a_lender_that_keeps_before_its_borrower_counts_each_token_once() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let outer = pool.keep(age, want(2, Some("outer"), None), 0).unwrap();
    let inner = pool.keep(age, want(1, None, Some("outer")), 1).unwrap();
    assert_eq!(pool.free(), 1);
    assert_eq!(pool.borrowed(inner), Some(1));
    pool.end(inner);
    pool.end(outer);
    assert_eq!(pool.free(), 3);
}

/// After the pool starts again, a borrower that keeps its tokens before its
/// lender counts them as its own until the lender keeps, and then each
/// token once.
#[test]
fn a_borrower_that_keeps_before_its_lender_counts_each_token_once() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(3);
    let (age, _) = pool.join(1_000, "job", Fake::default(), start);
    let inner = pool.keep(age, want(1, None, Some("outer")), 1).unwrap();
    assert_eq!(pool.free(), 2);
    assert_eq!(pool.borrowed(inner), Some(1), "from the lender to come");
    let outer = pool.keep(age, want(2, Some("outer"), None), 0).unwrap();
    assert_eq!(pool.free(), 1);
    assert_eq!(pool.borrowed(inner), Some(1));
    pool.end(inner);
    pool.end(outer);
    assert_eq!(pool.free(), 3);
}

/// A part of a job gets one spare, and every free token once its reader
/// takes the spare; when the part ends, the tokens its reader took come back
/// though the reader never gave them back, as when it was killed.
#[test]
fn a_parts_tokens_come_back_when_it_ends_though_its_reader_kept_them() {
    let start = Instant::now();
    let mut pool: Pool<Fake> = Pool::new(4);
    let own = Fake::default();
    let (age, _) = pool.join(1_000, "job", own.clone(), start);
    let compile = pool.ask(age, Want::one()).unwrap();
    pool.step(start, Pressure::Normal);
    pool.granted();
    // The job's own FIFO was hungry and got the other three; nothing reads
    // them, so they come back.
    pool.step(after(start, 20), Pressure::Normal);
    let rustc = Fake::default();
    let part = pool
        .join_part(age, rustc.clone(), after(start, 30))
        .unwrap();
    for look in 2..10 {
        pool.step(after(start, 20 * look), Pressure::Normal);
        if rustc.0.get() > 0 {
            break;
        }
    }
    assert_eq!(rustc.0.get(), 1, "one spare");
    assert!(rustc.read());
    let mut taken = 1;
    for look in 10..20 {
        pool.step(after(start, 20 * look), Pressure::Normal);
        while rustc.read() {
            taken += 1;
        }
    }
    assert!(taken >= 2, "the hungry part got more: {taken}");
    // The job's own FIFO may hold a spare, which counts as handed to it.
    assert_eq!(pool.free() + own.0.get() + taken, 3);
    pool.leave_part(part);
    assert_eq!(
        pool.free() + own.0.get(),
        3,
        "the {taken} its reader kept are free"
    );
    pool.end(compile);
    assert_eq!(pool.free(), 4);
}
