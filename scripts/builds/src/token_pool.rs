//! The token pool: one process on each build host that hands the host's
//! cores out as tokens, one token per core, and the rule by which it hands
//! them out (`Pool`).
//!
//! A job is a `builds cargo` run, a step of an app build, a `builds run` or a
//! `builds simulator run` (token_pool_job.rs). It joins the pool of the host
//! its commands run on by connecting to the pool's socket (`socket`) and
//! naming a FIFO of its own in the pool's folder (`jobs_dir`), and its
//! commands get that FIFO as make's jobserver (`BUILDS_TOKENS`, `MAKEFLAGS`
//! and `CARGO_MAKEFLAGS`). Each process of the job takes a token by reading a
//! byte from the FIFO and gives it back by writing the byte back. The job
//! stays joined while its connection stays open: the kernel closes the
//! connection when the job's process exits, however it exits, and the pool
//! then counts every token it handed the job as its own again, so a crashed
//! job never keeps a token. A socket, not a folder of request files, because
//! the closed connection is that signal, with no process to watch.
//!
//! The pool cannot see a process that waits for a token, and a job's
//! processes give tokens back into the job's own FIFO, not to the pool. So
//! the pool keeps at most one spare token in each FIFO and looks at each
//! FIFO every `TICK` (`Pool::step`):
//!   - A spare that a process took shows that the job wants tokens: the job
//!     is hungry, and gets another spare at once while the pool has one.
//!   - A spare that sat untaken for `IDLE` comes back to the pool, and the
//!     job gets its next spare only after a wait that doubles each time,
//!     up to `BACKOFF_CAP`.
//!   - Free tokens go to the jobs in the order they started (`Age`), the
//!     oldest first, one spare to each job at a time.
//!   - While a hungry job has nothing and the pool has no free token, the
//!     pool takes back each spare token of every younger job's FIFO,
//!     including the tokens their processes give back, and gives it to the
//!     oldest hungry job. A younger job's process that waits for a token
//!     races the pool for each token given back, so tokens move to the
//!     oldest job only as fast as the pool wins those races.
//!
//! The pool hands out no token while the host's memory pressure
//! (host_memory.rs) is not normal, and takes back each token that comes
//! back into a FIFO meanwhile; a process keeps the token it holds until it
//! ends. On macOS it reads `kern.memorystatus_vm_pressure_level` at each
//! look; on Linux, the level that the memory available gives
//! (`Pressure::of_available_percent`), as the host probe does.
//!
//! Make's protocol gives a job's first process a token of its own, which it
//! never reads from the FIFO: cargo compiles its first crate on it. The pool
//! counts no such token. Instead the builds process that runs cargo reads a
//! token from the FIFO before it starts cargo and gives it back once cargo
//! exits (token_pool_job.rs `Implicit`), so cargo's first crate runs on a
//! token the pool counts, and a job whose commands take every token they use
//! through `builds token` holds none for itself.
//!
//! The pool writes its log to `~/Library/Logs/builds-token-pool.log` on a
//! Mac, `~/.cache/builds-token-pool.log` on Linux: a line when a job joins
//! and when it ends (the tokens it took, the most it held at once, and how
//! long it waited for a token), a line each time the memory pressure leaves
//! normal with the tokens the pool handed out in the `LOOK_BACK` before it,
//! and a line each minute that any job was joined, with the tokens jobs held
//! on average and how long hungry jobs waited.

use std::collections::{BTreeMap, VecDeque};
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_memory::Pressure;

/// How often the pool looks at each job's FIFO.
pub const TICK: Duration = Duration::from_millis(20);

/// How long a spare token sits untaken in a FIFO before the pool takes it
/// back: long enough for a process that waits to wake and take it.
pub const IDLE: Duration = Duration::from_millis(100);

/// The longest a job that took none of its last spares waits for its next.
pub const BACKOFF_CAP: Duration = Duration::from_millis(1600);

/// How far back the line logged when the memory pressure leaves normal
/// looks for the tokens the pool handed out.
pub const LOOK_BACK: Duration = Duration::from_secs(10);

/// How often the pool logs what its jobs held, while any job is joined.
pub const SUMMARY_EVERY: Duration = Duration::from_secs(60);

/// The byte a token is.
pub const TOKEN: u8 = b'+';

/// The version of what a job and the pool say to each other; a job of
/// another version is refused.
pub const PROTOCOL: u32 = 1;

/// The version of the pool's code: a hash of this file and of the pool's
/// process (token_pool_serve.rs), so that `builds install` starts the pool
/// again exactly when its code changed (token_pool_service.rs).
pub const CODE: u64 = fnv(
    include_bytes!("token_pool_serve.rs"),
    fnv(include_bytes!("token_pool.rs"), 0xcbf2_9ce4_8422_2325),
);

/// The FNV-1a hash of <bytes> on from <hash>.
const fn fnv(bytes: &[u8], mut hash: u64) -> u64 {
    let mut at = 0;
    while at < bytes.len() {
        hash ^= bytes[at] as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        at += 1;
    }
    hash
}

/// The pool's folder on a host whose build root is <root>. Its name starts
/// with a dot, so it is none of the volume's repos.
pub fn dir(root: &Path) -> PathBuf {
    root.join(".token-pool")
}

/// The socket the pool listens on.
pub fn socket(root: &Path) -> PathBuf {
    dir(root).join("pool.sock")
}

/// The folder of the jobs' FIFOs, each named `<pid>.<n>` by the process
/// that made it.
pub fn jobs_dir(root: &Path) -> PathBuf {
    dir(root).join("jobs")
}

/// The pool's log, relative to the home folder.
pub fn log_file(os: crate::host_platform::Os) -> &'static str {
    match os {
        crate::host_platform::Os::Mac => "Library/Logs/builds-token-pool.log",
        crate::host_platform::Os::Linux => ".cache/builds-token-pool.log",
    }
}

/// Where a job stands in the pool's line: when it started, in milliseconds
/// since 1970, then the order in which it joined. A step of an app build
/// joins with the build's start, so its later steps keep the build's place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Age {
    pub started_ms: i64,
    pub joined: u64,
}

/// A job's FIFO as the pool reaches it.
pub trait Pipe {
    /// The tokens in the FIFO now.
    fn count(&self) -> std::io::Result<u32>;
    /// Takes up to <count> tokens out of the FIFO without waiting, and
    /// returns how many it took: a process may take one first.
    fn take(&mut self, count: u32) -> u32;
    /// Puts one token in the FIFO; false when it could not.
    fn give(&mut self) -> bool;
    /// The descriptor to wait on for a token given back, when there is one.
    fn fd(&self) -> Option<RawFd>;
}

/// A job's FIFO, open for reading and writing without waiting. On macOS,
/// whose FIONREAD says 0 for a FIFO, a kqueue that watches it for reading
/// counts its bytes.
pub struct Fifo {
    file: std::fs::File,
    #[cfg(target_os = "macos")]
    queue: crate::kqueue::Queue,
}

impl Fifo {
    /// Opens the FIFO at <path>, which must be a FIFO.
    pub fn open(path: &Path) -> Result<Fifo> {
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
        let meta =
            std::fs::symlink_metadata(path).context(|| format!("reading {}", path.display()))?;
        if !meta.file_type().is_fifo() {
            fail!("{} is not a FIFO", path.display());
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .context(|| format!("opening {}", path.display()))?;
        #[cfg(target_os = "macos")]
        let queue = {
            let queue =
                crate::kqueue::Queue::new().context(|| format!("watching {}", path.display()))?;
            queue
                .change(&[crate::kqueue::event(
                    file.as_raw_fd() as libc::uintptr_t,
                    libc::EVFILT_READ,
                    libc::EV_ADD,
                    0,
                )])
                .context(|| format!("watching {}", path.display()))?;
            queue
        };
        Ok(Fifo {
            file,
            #[cfg(target_os = "macos")]
            queue,
        })
    }
}

impl Pipe for Fifo {
    #[cfg(target_os = "macos")]
    fn count(&self) -> std::io::Result<u32> {
        let mut events = [crate::kqueue::event(0, 0, 0, 0)];
        match self.queue.wait(&mut events, Some(Instant::now())) {
            // The read filter's data is the bytes waiting to be read.
            Ok(found) => Ok(found.first().map_or(0, |event| event.data.max(0) as u32)),
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => Ok(0),
            Err(error) => Err(error),
        }
    }

    #[cfg(target_os = "linux")]
    fn count(&self) -> std::io::Result<u32> {
        let mut count: libc::c_int = 0;
        // SAFETY: FIONREAD writes the bytes waiting in the FIFO into <count>.
        if unsafe { libc::ioctl(self.file.as_raw_fd(), libc::FIONREAD, &mut count) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(count.max(0) as u32)
    }

    fn take(&mut self, count: u32) -> u32 {
        let mut buffer = [0u8; 64];
        let mut taken = 0;
        while taken < count {
            let want = (count - taken).min(buffer.len() as u32) as usize;
            // SAFETY: <buffer> holds <want> bytes, and the FIFO's descriptor
            // reads without waiting.
            let got =
                unsafe { libc::read(self.file.as_raw_fd(), buffer.as_mut_ptr().cast(), want) };
            if got <= 0 {
                break;
            }
            taken += got as u32;
        }
        taken
    }

    fn give(&mut self) -> bool {
        // SAFETY: writes one byte from a constant.
        let wrote = unsafe { libc::write(self.file.as_raw_fd(), [TOKEN].as_ptr().cast(), 1) };
        wrote == 1
    }

    fn fd(&self) -> Option<RawFd> {
        Some(self.file.as_raw_fd())
    }
}

/// A joined job, as the pool keeps it.
struct Job<P> {
    what: String,
    pipe: P,
    /// The tokens the pool handed the job and has not taken back: in its
    /// FIFO or held by its processes.
    handed: u32,
    /// The tokens in its FIFO at the last look.
    spare: u32,
    /// Since when its FIFO has held a token untaken.
    spare_since: Option<Instant>,
    /// Whether it took the last spare it had and got no token since it
    /// last left one untaken.
    hungry: bool,
    /// When it may get its next spare.
    next_offer: Instant,
    /// How long it waits for its next spare after it leaves one untaken.
    backoff: Duration,
    joined_at: Instant,
    /// The tokens the pool put in its FIFO.
    given: u64,
    /// The most tokens its processes held at once.
    peak: u32,
    /// How long it was hungry with an empty FIFO.
    waited: Duration,
}

impl<P: Pipe> Job<P> {
    /// The tokens its processes hold.
    fn held(&self) -> u32 {
        self.handed.saturating_sub(self.spare)
    }

    /// Takes up to <count> tokens out of its FIFO back to the pool.
    fn take_back(&mut self, count: u32) {
        if count == 0 {
            return;
        }
        let got = self.pipe.take(count);
        // A token the pool did not hand the job, such as one an earlier pool
        // handed it, leaves the job with none of the pool's.
        self.handed = self.handed.saturating_sub(got);
        self.spare = self.spare.saturating_sub(got);
        if self.spare == 0 {
            self.spare_since = None;
        }
    }
}

/// What the pool adds up over a minute for its summary line.
#[derive(Default)]
struct Minute {
    /// Token-seconds held by jobs' processes.
    held: f64,
    /// Job-seconds that hungry jobs waited with an empty FIFO.
    waited: f64,
    /// Seconds the memory pressure was not normal.
    gated: f64,
    /// Whether any job was joined.
    busy: bool,
}

/// The pool's tokens and the jobs that hold them.
pub struct Pool<P> {
    total: u32,
    jobs: BTreeMap<Age, Job<P>>,
    joined: u64,
    pressure: Pressure,
    pressure_left_at: Option<Instant>,
    last_step: Option<Instant>,
    /// When the pool put a token in a job's FIFO, the last `LOOK_BACK`.
    recent: VecDeque<(Instant, Age)>,
    minute: Minute,
    minute_started: Option<Instant>,
}

impl<P: Pipe> Pool<P> {
    /// A pool of <total> tokens with no job.
    pub fn new(total: u32) -> Pool<P> {
        Pool {
            total,
            jobs: BTreeMap::new(),
            joined: 0,
            pressure: Pressure::Normal,
            pressure_left_at: None,
            last_step: None,
            recent: VecDeque::new(),
            minute: Minute::default(),
            minute_started: None,
        }
    }

    /// The pool's tokens.
    pub fn total(&self) -> u32 {
        self.total
    }

    /// Joins the job <what> that started at <started_ms>, whose FIFO is
    /// <pipe>, at <now>, and returns its place in line and the line to log.
    /// It counts as hungry, so its first process gets a token at the next
    /// step.
    pub fn join(&mut self, started_ms: i64, what: &str, pipe: P, now: Instant) -> (Age, String) {
        self.joined += 1;
        let age = Age {
            started_ms,
            joined: self.joined,
        };
        self.jobs.insert(
            age,
            Job {
                what: what.to_string(),
                pipe,
                handed: 0,
                // The first step looks at what the FIFO holds.
                spare: 0,
                spare_since: None,
                hungry: true,
                next_offer: now,
                backoff: IDLE,
                joined_at: now,
                given: 0,
                peak: 0,
                waited: Duration::ZERO,
            },
        );
        let older = self.jobs.range(..age).count();
        (
            age,
            format!(
                "joined: {what} (started {}), {} older of {} jobs",
                crate::text::local_second(started_ms.div_euclid(1000)),
                older,
                self.jobs.len()
            ),
        )
    }

    /// Ends the job at <age>, whose every token comes back to the pool, and
    /// returns the line to log.
    pub fn leave(&mut self, age: Age, now: Instant) -> Option<String> {
        let job = self.jobs.remove(&age)?;
        let ran = now.saturating_duration_since(job.joined_at);
        Some(format!(
            "ended: {} after {}: the pool gave it {}, it held at most {} at once and waited {} for a token; {} came back",
            job.what,
            seconds(ran),
            crate::text::counted(job.given as usize, "token", "tokens"),
            job.peak,
            seconds(job.waited),
            crate::text::counted(job.handed as usize, "token", "tokens"),
        ))
    }

    /// The tokens no job holds.
    fn free(&self) -> u32 {
        let handed: u32 = self.jobs.values().map(|job| job.handed).sum();
        self.total.saturating_sub(handed)
    }

    /// The descriptors of the FIFOs whose every token the pool takes back
    /// (`step`), so that the pool wakes as a token comes back into one.
    pub fn drained(&self) -> Vec<RawFd> {
        let starved = self.starved();
        self.jobs
            .iter()
            .filter(|(age, _)| {
                self.pressure != Pressure::Normal || starved.is_some_and(|oldest| **age > oldest)
            })
            .filter_map(|(_, job)| job.pipe.fd())
            .collect()
    }

    /// The oldest hungry job with an empty FIFO while the pool has no free
    /// token and the pressure is normal: the pool takes the younger jobs'
    /// spares for it.
    fn starved(&self) -> Option<Age> {
        if self.pressure != Pressure::Normal || self.free() > 0 {
            return None;
        }
        self.jobs
            .iter()
            .find(|(_, job)| job.hungry && job.spare == 0)
            .map(|(age, _)| *age)
    }

    /// Looks at every job's FIFO at <now> with the host's memory pressure at
    /// <pressure>, takes back the tokens the rule says and hands out free
    /// ones, and returns the lines to log.
    pub fn step(&mut self, now: Instant, pressure: Pressure) -> Vec<String> {
        let mut lines = Vec::new();
        let elapsed = self
            .last_step
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        self.last_step = Some(now);
        // What each FIFO holds now, and which jobs took their spare.
        for job in self.jobs.values_mut() {
            let look = match job.pipe.count() {
                Ok(look) => look,
                Err(error) => {
                    // The job keeps what the last look found.
                    lines.push(format!(
                        "the pool cannot count the tokens in the FIFO of {}: {error}",
                        job.what
                    ));
                    continue;
                }
            };
            if look == 0 && job.spare > 0 {
                job.hungry = true;
                job.backoff = IDLE;
                job.next_offer = now;
            }
            job.spare = look;
            if look == 0 {
                job.spare_since = None;
            } else {
                job.spare_since.get_or_insert(now);
            }
            job.peak = job.peak.max(job.held());
        }
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > LOOK_BACK)
        {
            self.recent.pop_front();
        }
        if let Some(line) = self.pressure_changed(now, pressure) {
            lines.push(line);
        }
        let normal = pressure == Pressure::Normal;
        let starved = self.starved();
        for (age, job) in self.jobs.iter_mut() {
            let keep = if !normal || starved.is_some_and(|oldest| *age > oldest) {
                0
            } else {
                job.spare.min(1)
            };
            let mut back = job.spare - keep;
            if keep == 1
                && job
                    .spare_since
                    .is_some_and(|since| now.saturating_duration_since(since) >= IDLE)
            {
                back += 1;
                job.hungry = false;
                job.backoff = (job.backoff * 2).min(BACKOFF_CAP);
                job.next_offer = now + job.backoff;
            }
            job.take_back(back);
        }
        if normal {
            let mut free = self.free();
            for (age, job) in self.jobs.iter_mut() {
                if free == 0 {
                    break;
                }
                if job.spare == 0 && now >= job.next_offer && job.pipe.give() {
                    job.handed += 1;
                    job.spare = 1;
                    job.spare_since = Some(now);
                    job.given += 1;
                    free -= 1;
                    self.recent.push_back((now, *age));
                }
            }
        }
        let seconds = elapsed.as_secs_f64();
        let mut held = 0;
        for job in self.jobs.values_mut() {
            if job.hungry && job.spare == 0 {
                job.waited += elapsed;
                self.minute.waited += seconds;
            }
            held += job.held();
        }
        self.minute.held += f64::from(held) * seconds;
        if !normal {
            self.minute.gated += seconds;
        }
        self.minute.busy |= !self.jobs.is_empty();
        let started = *self.minute_started.get_or_insert(now);
        if now.saturating_duration_since(started) >= SUMMARY_EVERY {
            let span = now.saturating_duration_since(started).as_secs_f64();
            if self.minute.busy {
                lines.push(format!(
                    "the last {:.0} s: jobs held {:.1} of {} tokens on average, hungry jobs waited {:.1} s for a token, the memory pressure kept tokens back for {:.1} s; {} jobs joined now",
                    span,
                    self.minute.held / span,
                    self.total,
                    self.minute.waited,
                    self.minute.gated,
                    self.jobs.len()
                ));
            }
            self.minute = Minute::default();
            self.minute_started = Some(now);
        }
        lines
    }

    /// The line to log when the pressure changes to <pressure> at <now>:
    /// when it leaves normal, the tokens the pool handed out in the
    /// `LOOK_BACK` before, by job; when it comes back, how long it was away.
    fn pressure_changed(&mut self, now: Instant, pressure: Pressure) -> Option<String> {
        let was = std::mem::replace(&mut self.pressure, pressure);
        let held: u32 = self.jobs.values().map(Job::held).sum();
        match (was == Pressure::Normal, pressure == Pressure::Normal) {
            (true, false) => {
                self.pressure_left_at = Some(now);
                let mut by_job: BTreeMap<Age, u32> = BTreeMap::new();
                for (_, age) in &self.recent {
                    *by_job.entry(*age).or_default() += 1;
                }
                let given: Vec<String> = by_job
                    .iter()
                    .map(|(age, count)| {
                        let what = self
                            .jobs
                            .get(age)
                            .map_or("a job that has ended", |job| job.what.as_str());
                        format!("{count} to {what}")
                    })
                    .collect();
                let total: u32 = by_job.values().sum();
                Some(format!(
                    "memory pressure is {} (level {}): the pool hands out no token until it is normal; in the {} s before, it handed out {}{}; jobs' processes hold {} of {} tokens",
                    pressure.word(),
                    pressure as u8,
                    LOOK_BACK.as_secs(),
                    crate::text::counted(total as usize, "token", "tokens"),
                    if given.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", given.join(", "))
                    },
                    held,
                    self.total
                ))
            }
            (false, true) => {
                let away = self
                    .pressure_left_at
                    .take()
                    .map_or(Duration::ZERO, |left| now.saturating_duration_since(left));
                Some(format!(
                    "memory pressure is normal again after {}; jobs' processes hold {held} of {} tokens",
                    seconds(away),
                    self.total
                ))
            }
            _ => None,
        }
    }
}

/// <duration> as `12.3 s`.
fn seconds(duration: Duration) -> String {
    format!("{:.1} s", duration.as_secs_f64())
}

/// The host's memory pressure now.
pub fn pressure_now() -> Result<Pressure> {
    crate::host_room::pressure_here()
}

#[cfg(test)]
#[path = "token_pool_tests.rs"]
mod tests;
