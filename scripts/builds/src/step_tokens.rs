//! The tokens that the hold of an app build's step (programs.rs) holds for
//! the cores the step's processes keep busy beyond the tokens they hold.
//!
//! Some of a step's processes take no token of their own: the app under
//! test and its test runner, the simulator device's processes, Xcode's build
//! service and Swift driver, and the threads a tool runs beyond the one
//! token it holds. At each look of the step's meter (step_meter.rs) the
//! hold reads the CPU time of all of the step's processes, and from the
//! job's pool the token time its job's processes held
//! (`token_pool_serve::held`). Over the last `WINDOW`, the cores the
//! processes used less the tokens the job's other processes held is the
//! work that ran outside the tokens, and the hold then holds that many
//! tokens, rounded to the nearest whole number (`wanted`). It asks the pool
//! for each token it lacks as a request of the job, as a compile does
//! (token_request.rs), and gives back each one it holds beyond them, so the
//! pool's count of tokens out follows the cores the step uses, and the
//! step's work outside the tokens comes before a younger job's.
//!
//! The figures the hold prints (`TokenTime`) give the token time the job's
//! processes held while the step ran and the part of it the hold took.
//!
//! The cleanup, whose work takes no token either, holds its tokens with the
//! same keeper (work_tokens.rs).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::token_request::{Held, Stop, Taken};

/// How far back the hold looks to tell the cores the step used outside its
/// tokens: long enough that a process's CPU time, which reaches its parent
/// only when the parent waits for it, counts in the right window.
pub const WINDOW: Duration = crate::step_meter::SAMPLE_EVERY;

/// The token time of a step's job while the step ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenTime {
    /// The token-milliseconds the job's processes held, the hold's own
    /// included, as the pool saw them.
    pub held_ms: u64,
    /// The token-milliseconds the hold held for the work that ran outside
    /// the tokens.
    pub taken_ms: u64,
}

/// One look of the hold: when it was, the CPU time of the step's processes
/// so far, the token time the job's processes held so far, and the part of
/// it the hold held.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub at: Instant,
    pub cpu_ms: u64,
    pub job_ms: u64,
    pub own_ms: f64,
}

/// The tokens the hold holds after the looks <from> and <to>: the cores the
/// step's processes used between them, less the tokens the job's other
/// processes held, rounded to the nearest whole number, from 0 to <cap>.
/// None when no time passed between them.
pub fn wanted(from: &Look, to: &Look, cap: u32) -> Option<u32> {
    let span_ms = to.at.saturating_duration_since(from.at).as_secs_f64() * 1000.0;
    if span_ms <= 0.0 {
        return None;
    }
    let cpu = to.cpu_ms.saturating_sub(from.cpu_ms) as f64;
    let others =
        (to.job_ms.saturating_sub(from.job_ms) as f64 - (to.own_ms - from.own_ms)).max(0.0);
    Some(
        ((cpu - others) / span_ms)
            .round()
            .clamp(0.0, f64::from(cap)) as u32,
    )
}

/// The tokens the hold holds now, and the token time of those it gave
/// back, which its request threads and the keeper share.
#[derive(Default)]
struct Own {
    /// Each token the pool granted, with when.
    held: Vec<(Held, Instant)>,
    /// The token-milliseconds of the tokens it gave back.
    returned_ms: f64,
    /// Why a request failed, the first time one did.
    failed: Option<String>,
}

impl Own {
    /// The token-milliseconds of every token held so far, up to <now>.
    fn ms(&self, now: Instant) -> f64 {
        self.returned_ms
            + self
                .held
                .iter()
                .map(|(_, since)| now.saturating_duration_since(*since).as_secs_f64() * 1000.0)
                .sum::<f64>()
    }
}

/// A request that waits for the pool's grant on a thread of its own.
struct Waiting {
    stop: Arc<Stop>,
    thread: std::thread::JoinHandle<()>,
}

/// What holds the tokens of a job's work outside the tokens, such as a
/// step's or the cleanup's, from its first look to `finish`.
pub struct Keeper {
    fifo: PathBuf,
    socket: PathBuf,
    cap: u32,
    own: Arc<Mutex<Own>>,
    waiting: Vec<Waiting>,
    looks: VecDeque<Look>,
    /// The token-milliseconds the job's processes held while the hold
    /// watched, over every pool that answered.
    job_ms: u64,
    /// What the job's pool answered at the last look; None before the
    /// first.
    pool_ms: Option<crate::token_pool_serve::HeldSoFar>,
    /// Why the pool did not say what the job held, the first time it did
    /// not.
    unanswered: Option<String>,
}

impl Keeper {
    /// The keeper of the job whose FIFO is <fifo>, on a host of <cores>;
    /// None when no pool listens beside the FIFO, where no process of the
    /// job takes a token.
    pub fn of_fifo(fifo: &Path, cores: u32) -> Option<Keeper> {
        let socket = crate::token_pool::socket_of_fifo(fifo)?;
        socket
            .exists()
            .then(|| Keeper::of_joined(fifo, socket, cores))
    }

    /// The keeper of the job whose FIFO is <fifo>, which joined the pool
    /// that listens on <socket>, on a host of <cores>.
    pub fn of_joined(fifo: &Path, socket: PathBuf, cores: u32) -> Keeper {
        Keeper {
            fifo: fifo.to_path_buf(),
            socket,
            cap: cores,
            own: Arc::default(),
            waiting: Vec::new(),
            looks: VecDeque::new(),
            job_ms: 0,
            pool_ms: None,
            unanswered: None,
        }
    }

    /// Takes in the look at <now>, when the job's work had used <cpu_ms> in
    /// all, and holds the tokens that the work outside the
    /// tokens used over the last `WINDOW`.
    pub fn look(&mut self, now: Instant, cpu_ms: u64) {
        let answered = match crate::token_pool_serve::held(&self.socket, &self.fifo) {
            Ok(Some(ms)) => ms,
            Ok(None) => {
                self.unanswered
                    .get_or_insert_with(|| format!("no pool listens on {}", self.socket.display()));
                return;
            }
            Err(error) => {
                self.unanswered.get_or_insert_with(|| error.text());
                return;
            }
        };
        // A pool that started again counts the job's token time from the
        // job's join to it, which came after the old pool's last answer; the
        // looks before then compare with another pool's count.
        match self.pool_ms {
            Some(before) if before.pool == answered.pool => {
                self.job_ms += answered.ms.saturating_sub(before.ms)
            }
            Some(_) => {
                self.job_ms += answered.ms;
                self.looks.clear();
            }
            None => {}
        }
        self.pool_ms = Some(answered);
        let own_ms = self.own.lock().expect("no panic holding it").ms(now);
        self.looks.push_back(Look {
            at: now,
            cpu_ms,
            job_ms: self.job_ms,
            own_ms,
        });
        // Keep the newest look that is `WINDOW` old or older, and every
        // look after it.
        while self
            .looks
            .get(1)
            .is_some_and(|next| now.saturating_duration_since(next.at) >= WINDOW)
        {
            self.looks.pop_front();
        }
        let (Some(from), Some(to)) = (self.looks.front(), self.looks.back()) else {
            return;
        };
        if let Some(count) = wanted(from, to, self.cap) {
            self.hold(count, now);
        }
    }

    /// Holds <count> tokens from <now> on: asks for each it lacks, counting
    /// those it waits for, and stops waiting for, then gives back, each it
    /// has beyond them, the latest first.
    fn hold(&mut self, count: u32, now: Instant) {
        self.waiting.retain(|waiting| !waiting.thread.is_finished());
        let count = count as usize;
        let mut own = self.own.lock().expect("no panic holding it");
        let mut have = own.held.len() + self.waiting.len();
        while have > count
            && let Some(waiting) = self.waiting.pop()
        {
            waiting.stop.stop();
            have -= 1;
        }
        while have > count
            && let Some((token, since)) = own.held.pop()
        {
            drop(token);
            own.returned_ms += now.saturating_duration_since(since).as_secs_f64() * 1000.0;
            have -= 1;
        }
        drop(own);
        for _ in have..count {
            match self.ask() {
                Ok(waiting) => self.waiting.push(waiting),
                Err(error) => {
                    self.own
                        .lock()
                        .expect("no panic holding it")
                        .failed
                        .get_or_insert(error);
                    return;
                }
            }
        }
    }

    /// Starts a request for one token on a thread of its own.
    fn ask(&self) -> std::result::Result<Waiting, String> {
        let stop = Arc::new(Stop::new().map_err(|error| error.text())?);
        let (fifo, own, stopped) = (self.fifo.clone(), Arc::clone(&self.own), Arc::clone(&stop));
        let thread = std::thread::Builder::new()
            .name("held token".to_string())
            .spawn(move || {
                match crate::token_request::take_unless_stopped(
                    &fifo,
                    &crate::token_pool::Want::one(),
                    &stopped,
                ) {
                    Ok(Taken::Held(token)) => own
                        .lock()
                        .expect("no panic holding it")
                        .held
                        .push((token, Instant::now())),
                    Ok(Taken::Stopped) => {}
                    Ok(Taken::NoPool) => {
                        own.lock()
                            .expect("no panic holding it")
                            .failed
                            .get_or_insert(format!("no pool listens beside {}", fifo.display()));
                    }
                    Err(error) => {
                        own.lock()
                            .expect("no panic holding it")
                            .failed
                            .get_or_insert(error.text());
                    }
                }
            })
            .map_err(|error| format!("starting a request for a token: {error}"))?;
        Ok(Waiting { stop, thread })
    }

    /// Gives back every token at <now>, stops every request, and returns
    /// the token time of the job, with why the figures may miss some of
    /// it.
    pub fn finish(mut self, now: Instant) -> (TokenTime, Vec<String>) {
        for waiting in &self.waiting {
            waiting.stop.stop();
        }
        for waiting in self.waiting.drain(..) {
            // A request's thread ends once its stop or its grant came; a
            // thread that panicked held nothing.
            if waiting.thread.join().is_err() {
                crate::output::note("a request for a held token panicked");
            }
        }
        let mut own = self.own.lock().expect("no panic holding it");
        let taken_ms = own.ms(now).round() as u64;
        own.held.clear();
        let mut why = Vec::new();
        why.extend(
            self.unanswered
                .take()
                .map(|why| format!("the pool did not say what the job held at every look: {why}")),
        );
        why.extend(
            own.failed
                .take()
                .map(|why| format!("the hold could not take a token: {why}")),
        );
        (
            TokenTime {
                held_ms: self.job_ms,
                taken_ms,
            },
            why,
        )
    }
}

#[cfg(test)]
#[path = "step_tokens_tests.rs"]
mod tests;
