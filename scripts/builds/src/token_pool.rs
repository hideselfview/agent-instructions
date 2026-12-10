//! The token pool: one process on each build host that hands the host's
//! cores out as tokens, one token per core, and the rule by which it hands
//! them out (`Pool`).
//!
//! A job is a `builds cargo` run, a step of an app build, a `builds run` or a
//! `builds simulator run` (token_pool_job.rs). It joins the pool of the host
//! its commands run on by connecting to the pool's socket (`socket`) and
//! naming a FIFO of its own in the pool's folder (`jobs_dir`), and its
//! commands get that FIFO in `BUILDS_TOKENS`, and as make's jobserver
//! (`MAKEFLAGS` and `CARGO_MAKEFLAGS`) except for cargo's own. A make-style
//! process of the job takes a token by reading a byte from the FIFO and gives
//! it back by writing the byte back; the compiler wrappers, `builds token`
//! and Gradle's tasks ask the pool for theirs over the socket (below), and
//! rustc reads a FIFO of its own (parts, below). The job
//! stays joined while its connection stays open: the kernel closes the
//! connection when the job's process exits, however it exits, and the pool
//! then counts every token it handed the job as its own again, so a crashed
//! job never keeps a token. A socket, not a folder of request files, because
//! the closed connection is that signal, with no process to watch.
//!
//! The pool cannot see a process that waits for a token on a FIFO, and a
//! job's processes give tokens back into the job's own FIFO, not to the
//! pool. So at each look, every `TICK` and whenever a token comes back into a
//! FIFO the pool left empty (`Pool::step`), the pool takes every token out of
//! every FIFO, then hands the free tokens out again, the oldest job first
//! (`Age`):
//!   - A job's waiting requests (below) get their tokens first, then its
//!     tries, each a request for one token that it takes only if the job's
//!     turn has one free at this look (`Pool::try_ask`).
//!   - A job whose processes took every token the pool last put in its FIFO
//!     may have a process that waits for more: the job is hungry, and gets
//!     every free token, so that no younger job gets one until it leaves
//!     some untaken.
//!   - A job that left a token in its FIFO has no process that waits, and
//!     gets one spare token, which tells the pool at the next look whether
//!     a process took it. A job that has kept spare tokens for `IDLE` gets
//!     its next spare only after a wait that doubles each time, up to
//!     `BACKOFF_CAP`, so that its spare sits with no younger job only that
//!     long.
//!
//! The pool takes only the tokens that wait in a FIFO, which no process has
//! read: a process keeps each token it reads until it gives it back, and a
//! process that waits for a token reads the next one the pool puts in its
//! job's FIFO.
//!
//! A compile does not read its token from the FIFO. The compiler wrapper
//! (rustc_wrapper.rs) of each crate that a `builds cargo` run compiles asks
//! the pool over the socket for one token, as a request of the job the run
//! joined (`Pool::ask`, `Want`, token_request.rs), and waits for the pool's
//! answer.
//! The pool grants the requests of the oldest job first, so a younger job's
//! cargo, which starts every crate whose inputs are ready, never keeps a
//! token that an older job's crate waits for. The wrapper gives the token
//! back by ending the request, which it does by closing its connection, as
//! the kernel does when the wrapper is killed. A granted token counts as the
//! job's, as one its processes hold from the FIFO does.
//!
//! A request asks for a count of tokens, which the pool grants all at once
//! and never in part, so two requests that each need most of the pool never
//! hold part of it while they wait for each other. A request that needs more
//! tokens than are free ends the hand-out, so no younger job takes the
//! tokens it waits for and it is never passed over; the pool refuses one
//! that needs more than it has (`Refused`).
//!
//! `builds token` (token.rs), which runs each wrapped Xcode tool, test
//! process, helper program and Gradle task of a job, asks for its tokens in
//! the same way, so each token it holds comes back when it ends, however it
//! ends. A token that a process read from the FIFO stays out when the process
//! is killed before it writes the token back, and the pool counts it as the
//! job's until the job ends. While its command runs, a `builds token` only
//! waits for it, so its request lends its tokens: a request that names it as
//! its lender borrows the lender's tokens that no other request borrows, and
//! waits only for the rest. The borrowed tokens count once, as the lender's;
//! they go back to the lender when the borrower ends, which lends them to
//! the requests that wait to borrow them. When the lender ends first, the
//! borrower borrows from the lender's own lender the tokens the lender
//! borrowed, and owns the rest; a waiting borrower that then needs more
//! tokens than the pool has is refused (`Unlent`).
//!
//! rustc's code generation threads read their tokens from a FIFO, which the
//! compiler wrapper makes for each compile and joins to the pool as a part
//! of the job (`Part`, `Pool::join_part`): the pool serves it as it serves
//! the job's own FIFO, after it, and counts what it handed through it as the
//! job's. When the part's connection closes, however the compile ends, every
//! token the pool handed through the part's FIFO is free again, those a
//! killed rustc read included (`Pool::leave_part`).
//!
//! The C and C++ compilers that cargo's build scripts start ask for their
//! tokens in the same way, through the wrapper `builds cargo` names in the
//! variables the cc crate reads (cc_wrapper.rs), and so does the hold of an
//! app build's step for the cores its processes use beyond the tokens they
//! hold (step_tokens.rs), which reads the token time its job held
//! (`Pool::held_ms`).
//!
//! A job that may start on several hosts waits for a token on each of them
//! before it joins any (token_place.rs). On each host it is a placement
//! (`Pool::place`): it stands in the pool's line at its start, as a job
//! does, and the pool grants it one token when its turn comes and a token is
//! free. The job starts on the host whose pool granted it first, and ends
//! its placements on the others. The granted token stays the placement's
//! until the job has joined the pool there, which then ends the placement
//! (`Pool::release`), or until the job gives up, so no younger job takes the
//! core the job starts on while it sets up.
//!
//! The pool hands out no token while the host's memory pressure
//! (host_memory.rs) is not normal, and takes back each token that comes
//! back into a FIFO meanwhile; a process keeps the token it holds until it
//! ends, and a request that waits is granted once the pressure is normal. On
//! macOS it reads `kern.memorystatus_vm_pressure_level` at each look; on
//! Linux, the level that the memory available gives
//! (`Pressure::of_available_percent`), as the host probe does.
//!
//! The pool writes its log to `~/Library/Logs/builds-token-pool.log` on a
//! Mac, `~/.cache/builds-token-pool.log` on Linux: a line when a job joins
//! and when it ends (the tokens its processes held on average, also while an
//! older job was joined, the most they held at once, and how long it waited
//! for a token), a line each time the memory pressure leaves normal with the
//! tokens jobs' processes took in the `LOOK_BACK` before it, net of those
//! they gave back, and a line each minute that any job was joined, with the
//! tokens jobs held on average and how long hungry jobs waited, then a line
//! for each joined job, the oldest first, with the tokens it held and the
//! requests of it that waited, on average.

use std::collections::{BTreeMap, VecDeque};
use std::os::fd::{AsRawFd, RawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_memory::Pressure;

/// How often the pool looks at each job's FIFO.
pub const TICK: Duration = Duration::from_millis(20);

/// How long a job keeps spare tokens in its FIFO before the pool waits
/// longer to give it its next spare: long enough for a process that waits to
/// wake and take one.
pub const IDLE: Duration = Duration::from_millis(100);

/// The longest a job that kept its spares waits for its next.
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
pub const PROTOCOL: u32 = 2;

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

/// One joined job as the dashboard shows it (`Pool::now`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JobNow {
    /// The words that name the job, as it joined.
    pub what: String,
    /// When it started, in milliseconds since 1970.
    pub started_ms: i64,
    /// The tokens its processes hold now.
    pub tokens: u32,
    /// Whether it holds no token and wants one.
    pub waiting: bool,
    /// How long it has waited for a token, while it waits; else how long it
    /// waited for its first.
    pub waited_ms: u64,
    /// Whether it is a placement of a job that waits to start here, and may
    /// start on another host instead (`Pool::place`): its token, once
    /// granted, holds the core the job starts on.
    pub placing: bool,
}

/// A pool's tokens, and its joined jobs and placements, the oldest first,
/// which a pool says to `jobs` (token_pool_serve.rs).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PoolNow {
    /// The pool's tokens.
    pub total: u32,
    pub jobs: Vec<JobNow>,
}

/// The socket the pool whose folder is <dir> (`Places::token_pool`) listens
/// on.
pub fn socket(dir: &Path) -> PathBuf {
    dir.join("pool.sock")
}

/// The file in the pool folder <dir> that `builds install` holds an exclusive
/// lock on while it replaces the pool of another code or protocol: from the
/// moment it waits for the old pool's jobs until the new pool runs
/// (token_pool_service.rs `Replacing`). No lock is held at any other time.
pub fn replacing_file(dir: &Path) -> PathBuf {
    dir.join("replacing")
}

/// The file in the pool folder <dir> that sets how many tokens the pool of
/// this host hands out (`builds token-pool size`). Without it the pool has
/// one token per core.
pub fn size_file(dir: &Path) -> PathBuf {
    dir.join("size")
}

/// The tokens the pool whose folder is <dir> hands out on a host of <cores>:
/// the count in `size_file`, from 1 to <cores>, else <cores>. A file that
/// holds anything else is an error.
pub fn size(dir: &Path, cores: u32) -> crate::fail::Result<u32> {
    let path = size_file(dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => match text.trim().parse::<u32>() {
            Ok(count) if (1..=cores).contains(&count) => Ok(count),
            _ => crate::fail!(
                "{} holds {:?}, not a token count from 1 to {cores}",
                path.display(),
                text.trim()
            ),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(cores),
        Err(error) => crate::fail!("reading {}: {error}", path.display()),
    }
}

/// The folder of the jobs' FIFOs of the pool whose folder is <dir>, each
/// named `<pid>.<n>` by the process that made it.
pub fn jobs_dir(dir: &Path) -> PathBuf {
    dir.join("jobs")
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

/// The socket of the pool that serves the job whose FIFO is <fifo>: the FIFO
/// is in the pool's `jobs_dir`, beside the socket.
pub fn socket_of_fifo(fifo: &Path) -> Option<PathBuf> {
    Some(socket(fifo.parent()?.parent()?))
}

/// One request of a job for its tokens, which the pool grants all at once
/// and the requester gives back by ending it (`Pool::ask`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Request {
    pub job: Age,
    id: u64,
}

/// What a request asks of the pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    /// The tokens it holds at once, which the pool grants together.
    pub count: u32,
    /// The name by which the requests that its holder's command makes borrow
    /// its tokens, when its holder lends them (token.rs).
    pub lends_as: Option<String>,
    /// The name of the request whose tokens it borrows first: the request of
    /// the `builds token` whose command started its process.
    pub borrows_from: Option<String>,
}

impl Want {
    /// One token, lent to no one and borrowed from no one.
    pub fn one() -> Want {
        Want {
            count: 1,
            lends_as: None,
            borrows_from: None,
        }
    }
}

/// Why the pool refuses a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Its job has left the pool.
    Ended,
    /// It needs more tokens than the pool has, after those it borrows.
    TooMany { need: u32 },
}

/// A waiting request that the pool refused when its lender ended, since it
/// needs more tokens than the pool has without those it borrowed
/// (`Pool::end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unlent {
    pub request: Request,
    pub need: u32,
}

/// A part of a job: a FIFO of one process of the job, which the pool serves
/// as it serves the job's own, and whose tokens come back when the part ends
/// (`Pool::join_part`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Part {
    pub job: Age,
    number: u64,
}

/// A job's FIFO as the pool reaches it.
pub trait Pipe {
    /// Takes every token out of the FIFO without waiting, and returns how
    /// many it took.
    fn drain(&mut self) -> std::io::Result<u32>;
    /// Puts up to <count> tokens in the FIFO without waiting, and returns how
    /// many it put.
    fn give(&mut self, count: u32) -> u32;
    /// The descriptor to wait on for a token given back, when there is one.
    fn fd(&self) -> Option<RawFd>;
}

/// A job's FIFO, open for reading and writing without waiting.
pub struct Fifo {
    file: std::fs::File,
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
        Ok(Fifo { file })
    }
}

impl Pipe for Fifo {
    fn drain(&mut self) -> std::io::Result<u32> {
        let mut buffer = [0u8; 64];
        let mut taken = 0;
        loop {
            // SAFETY: reads at most <buffer>'s length into it, without
            // waiting, since the FIFO's descriptor does not wait.
            let got = unsafe {
                libc::read(
                    self.file.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if got > 0 {
                taken += got as u32;
                continue;
            }
            let error = std::io::Error::last_os_error();
            match error.kind() {
                // The pool holds the FIFO open for writing, so a read finds
                // no end: 0 cannot come, and an empty FIFO says WouldBlock.
                _ if got == 0 => return Ok(taken),
                std::io::ErrorKind::WouldBlock => return Ok(taken),
                std::io::ErrorKind::Interrupted => continue,
                // The tokens taken before the error count; the next look
                // meets the error again.
                _ if taken > 0 => return Ok(taken),
                _ => return Err(error),
            }
        }
    }

    fn give(&mut self, count: u32) -> u32 {
        let buffer = [TOKEN; 64];
        let mut put = 0;
        while put < count {
            let want = (count - put).min(buffer.len() as u32) as usize;
            // SAFETY: writes <want> bytes of <buffer>, which holds that
            // many, without waiting.
            let wrote = unsafe { libc::write(self.file.as_raw_fd(), buffer.as_ptr().cast(), want) };
            if wrote > 0 {
                put += wrote as u32;
            } else if wrote < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            } else {
                break;
            }
        }
        put
    }

    fn fd(&self) -> Option<RawFd> {
        Some(self.file.as_raw_fd())
    }
}

/// What the pool knows of whether a job's processes wait for a token.
enum Demand {
    /// Its processes took every token the pool last put in its FIFO, and
    /// left none since: one of them may wait for a token.
    Hungry,
    /// It left tokens in its FIFO: none of its processes waited then.
    Sated {
        /// Since when it has left tokens in its FIFO at each look that found
        /// any, until it has done so for `IDLE`.
        idle_since: Option<Instant>,
        /// When it may get its next spare.
        next_offer: Instant,
        /// How long it waits for its next spare after it kept spares for
        /// `IDLE`.
        backoff: Duration,
    },
}

/// A FIFO of a job, its own or a part's, as the pool keeps it.
struct Reader<P> {
    pipe: P,
    /// The tokens the pool handed through the FIFO and has not taken back:
    /// in the FIFO or held by the processes that read it.
    handed: u32,
    /// The tokens the pool put in the FIFO at the last look.
    put: u32,
    /// Whether the pool could not take the tokens out of the FIFO at the
    /// last look: the pool then puts none in.
    unread: bool,
    demand: Demand,
}

impl<P: Pipe> Reader<P> {
    /// The tokens its readers hold.
    fn held(&self) -> u32 {
        self.handed.saturating_sub(self.put)
    }

    /// Whether a reader of it may wait for a token now.
    fn hungry(&self) -> bool {
        matches!(self.demand, Demand::Hungry) && self.put == 0
    }

    /// Takes every token out of the FIFO back to the pool at <now>, and sees
    /// from what came back whether its readers wait; an error when the pool
    /// could not read it.
    fn look(&mut self, now: Instant) -> std::io::Result<()> {
        let back = match self.pipe.drain() {
            Ok(back) => back,
            Err(error) => {
                // The tokens the pool put in the FIFO stay counted there.
                self.unread = true;
                return Err(error);
            }
        };
        self.unread = false;
        // A token the pool did not hand, such as one an earlier pool handed,
        // leaves none of the pool's.
        self.handed = self.handed.saturating_sub(back);
        if back == 0 && self.put > 0 {
            self.demand = Demand::Hungry;
        } else if back > 0 {
            match &mut self.demand {
                Demand::Hungry => {
                    self.demand = Demand::Sated {
                        idle_since: Some(now),
                        next_offer: now,
                        backoff: IDLE,
                    }
                }
                Demand::Sated {
                    idle_since,
                    next_offer,
                    backoff,
                } => {
                    let since = *idle_since.get_or_insert(now);
                    if now.saturating_duration_since(since) >= IDLE {
                        *backoff = (*backoff * 2).min(BACKOFF_CAP);
                        *next_offer = now + *backoff;
                        *idle_since = None;
                    }
                }
            }
        }
        self.put = 0;
        Ok(())
    }
}

/// A request of a job, as the pool keeps it.
struct Asked {
    count: u32,
    lends_as: Option<String>,
    borrows_from: Option<String>,
    /// The tokens of its count that another request of its job holds for
    /// it: None when it borrows none.
    loan: Option<Loan>,
    /// The tokens of its count that it lends to requests that borrow them.
    lent: u32,
    granted: bool,
}

impl Asked {
    /// The tokens the pool counts for it beyond those it borrows.
    fn own(&self) -> u32 {
        self.count - self.lent_by().map_or(0, |(_, tokens)| tokens)
    }

    /// The granted request it borrows from and the tokens it borrows, when
    /// it borrows from one.
    fn lent_by(&self) -> Option<(Request, u32)> {
        match self.loan {
            Some(Loan {
                tokens,
                from: Lender::Request(lender),
            }) => Some((lender, tokens)),
            _ => None,
        }
    }

    /// The tokens it borrows, from a lender that kept its tokens or one
    /// that has not yet.
    fn borrowed(&self) -> u32 {
        self.loan.map_or(0, |loan| loan.tokens)
    }

    /// The tokens it borrows from <lender>.
    fn borrowed_from(&self, lender: Request) -> u32 {
        match self.lent_by() {
            Some((from, tokens)) if from == lender => tokens,
            _ => 0,
        }
    }
}

/// Tokens of a request's count that another request of its job holds for
/// it. It borrows at least one.
#[derive(Clone, Copy, Debug)]
struct Loan {
    tokens: u32,
    from: Lender,
}

/// The request that lends a loan's tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lender {
    /// A granted request of the job, which counts the tokens as its own.
    Request(Request),
    /// The lender that a kept request names, which has not kept its own
    /// tokens yet after the pool started again: the pool counts them as the
    /// borrower's own until it does (`Pool::keep`).
    Unkept,
}

/// The number of the job's own FIFO among its readers; a part's is higher.
const OWN: u64 = 0;

/// A joined job, as the pool keeps it.
struct Job<P> {
    what: String,
    /// Its own FIFO (`OWN`), then the FIFO of each of its parts.
    readers: BTreeMap<u64, Reader<P>>,
    /// The requests that wait, oldest first.
    waiting: VecDeque<Request>,
    /// The tries that came since the last look, oldest first, each of which
    /// the next look grants or turns down (`Pool::try_ask`).
    trying: VecDeque<Request>,
    /// Each request, waiting, trying or granted.
    requests: BTreeMap<Request, Asked>,
    joined_at: Instant,
    /// When the pool first saw its processes hold a token: None while it has
    /// waited for its first.
    first_held_at: Option<Instant>,
    /// The most tokens its processes held at once at the pool's looks
    /// (`step`), which miss a token taken and given back between two.
    peak: u32,
    /// The tokens its processes held at the pool's looks, times the time
    /// since the look before: token-seconds.
    held_seconds: f64,
    /// The seconds, and the token-seconds its processes held, while an older
    /// job was joined.
    behind_seconds: f64,
    held_behind_seconds: f64,
    /// Since the last summary line: the token-seconds its processes held,
    /// and the request-seconds its requests waited.
    minute_held: f64,
    minute_requests_waited: f64,
    /// How long it was hungry while the pool put nothing in its FIFO.
    waited: Duration,
    /// The name of each of its lenders that ended while requests borrowed
    /// from it, and the name of the lender their loans moved to, which the
    /// processes that still name it borrow from (`Pool::end`). The next
    /// pool gets them in the handoff (`Pool::moved`).
    moved: BTreeMap<String, String>,
}

impl<P: Pipe> Job<P> {
    /// The tokens its processes hold: those they read from its FIFOs and
    /// those the pool granted its requests, beyond those they borrow.
    fn held(&self) -> u32 {
        self.readers.values().map(Reader::held).sum::<u32>()
            + self
                .requests
                .values()
                .filter(|asked| asked.granted)
                .map(Asked::own)
                .sum::<u32>()
    }

    /// The tokens the pool counts as the job's: those it handed through its
    /// FIFOs and those of its granted requests.
    fn counted(&self) -> u32 {
        self.readers
            .values()
            .map(|reader| reader.handed)
            .sum::<u32>()
            + self
                .requests
                .values()
                .filter(|asked| asked.granted)
                .map(Asked::own)
                .sum::<u32>()
    }

    /// Whether a process of the job may wait for a token: a request waits,
    /// or the readers of one of its FIFOs took every token the pool put in.
    fn wants(&self) -> bool {
        !self.waiting.is_empty() || self.readers.values().any(Reader::hungry)
    }

    /// Takes every token out of its FIFOs back to the pool at <now>, and
    /// returns how many more tokens its processes hold than at the last
    /// look, and the error of each FIFO the pool could not read.
    fn look(&mut self, now: Instant) -> (u32, Vec<std::io::Error>) {
        let before = self.held();
        let errors = self
            .readers
            .values_mut()
            .filter_map(|reader| reader.look(now).err())
            .collect();
        self.peak = self.peak.max(self.held());
        (self.held().saturating_sub(before), errors)
    }

    /// The name of the lender that a request naming <name> borrows from:
    /// <name>, or the lender its loans moved to when it ended (`moved`).
    fn lender_now(&self, name: &str) -> String {
        let mut now = name;
        // A lender's loans move only to a lender that runs, so the names
        // never lead back; the count bounds a handoff that says otherwise.
        for _ in 0..=self.moved.len() {
            match self.moved.get(now) {
                Some(to) => now = to,
                None => break,
            }
        }
        now.to_string()
    }

    /// Whether <asked> names <name> as its lender, now (`lender_now`).
    fn borrows_from_name(&self, asked: &Asked, name: &str) -> bool {
        asked
            .borrows_from
            .as_deref()
            .is_some_and(|from| self.lender_now(from) == name)
    }

    /// The granted request that a request naming <name> borrows from
    /// (`lender_now`).
    fn lender_named(&self, name: &str) -> Option<Request> {
        let name = self.lender_now(name);
        self.requests
            .iter()
            .find(|(_, asked)| asked.granted && asked.lends_as.as_deref() == Some(name.as_str()))
            .map(|(request, _)| *request)
    }

    /// Lends <borrower> up to <count> more of the tokens of <lender> that no
    /// other request borrows, and returns how many.
    fn lend(&mut self, lender: Request, borrower: Request, count: u32) -> u32 {
        let lending = self.requests.get_mut(&lender).expect("a lender is asked");
        let lent = count.min(lending.count - lending.lent);
        lending.lent += lent;
        let asked = self
            .requests
            .get_mut(&borrower)
            .expect("a borrower is asked");
        let before = asked.borrowed_from(lender);
        if before + lent > 0 {
            asked.loan = Some(Loan {
                tokens: before + lent,
                from: Lender::Request(lender),
            });
        }
        lent
    }

    /// Lends the tokens of <lender> that no request borrows to the requests
    /// that wait to borrow from it, oldest first, and returns those it
    /// lends all they need, which it grants.
    fn lend_to_waiting(&mut self, lender: Request) -> Vec<Request> {
        let Some(name) = self.requests[&lender].lends_as.clone() else {
            return Vec::new();
        };
        let borrowers: Vec<Request> = self
            .waiting
            .iter()
            .copied()
            .filter(|waiting| self.borrows_from_name(&self.requests[waiting], &name))
            .collect();
        let mut granted = Vec::new();
        for borrower in borrowers {
            let need = self.requests[&borrower].own();
            if self.lend(lender, borrower, need) < need {
                break;
            }
            self.waiting.retain(|waiting| *waiting != borrower);
            self.requests
                .get_mut(&borrower)
                .expect("listed above")
                .granted = true;
            granted.push(borrower);
        }
        granted
    }
}

/// A job that waits to start on this host, and may start on another host
/// instead (`Pool::place`).
struct Placing {
    what: String,
    /// The name its job gave it, by which the job's join on this host ends
    /// it (`Pool::release`).
    name: String,
    placed_at: Instant,
    /// When the pool granted it its token: None while it waits.
    granted_at: Option<Instant>,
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
    /// The jobs that wait to start here, in the same line as the jobs.
    placings: BTreeMap<Age, Placing>,
    /// The placements granted at the last look, which `placed` returns.
    newly_placed: Vec<Age>,
    joined: u64,
    pressure: Pressure,
    pressure_left_at: Option<Instant>,
    last_step: Option<Instant>,
    /// When a job's processes held more tokens than at the look before, and
    /// how many more, the last `LOOK_BACK`.
    recent: VecDeque<(Instant, Age, u32)>,
    /// The requests granted at the last look, which `granted` returns.
    newly_granted: Vec<Request>,
    /// The tries the last look turned down, which `turned_down` returns.
    newly_turned_down: Vec<Request>,
    /// The waiting requests refused since the last call of `unlent`.
    newly_unlent: Vec<Unlent>,
    requested: u64,
    parts: u64,
    minute: Minute,
    minute_started: Option<Instant>,
}

impl<P: Pipe> Pool<P> {
    /// A pool of <total> tokens with no job.
    pub fn new(total: u32) -> Pool<P> {
        Pool {
            total,
            jobs: BTreeMap::new(),
            placings: BTreeMap::new(),
            newly_placed: Vec::new(),
            joined: 0,
            pressure: Pressure::Normal,
            pressure_left_at: None,
            last_step: None,
            recent: VecDeque::new(),
            newly_granted: Vec::new(),
            newly_turned_down: Vec::new(),
            newly_unlent: Vec::new(),
            requested: 0,
            parts: 0,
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
    /// look.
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
                readers: BTreeMap::from([(
                    OWN,
                    Reader {
                        pipe,
                        handed: 0,
                        put: 0,
                        unread: false,
                        demand: Demand::Hungry,
                    },
                )]),
                waiting: VecDeque::new(),
                trying: VecDeque::new(),
                requests: BTreeMap::new(),
                joined_at: now,
                first_held_at: None,
                peak: 0,
                held_seconds: 0.0,
                behind_seconds: 0.0,
                held_behind_seconds: 0.0,
                minute_held: 0.0,
                minute_requests_waited: 0.0,
                waited: Duration::ZERO,
                moved: BTreeMap::new(),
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
        self.newly_unlent.retain(|unlent| unlent.request.job != age);
        let ran = now.saturating_duration_since(job.joined_at);
        let on_average = |held: f64, seconds: f64| {
            if seconds > 0.0 { held / seconds } else { 0.0 }
        };
        let behind = if job.behind_seconds > 0.0 {
            format!(
                " ({:.1} while an older job was joined)",
                on_average(job.held_behind_seconds, job.behind_seconds)
            )
        } else {
            String::new()
        };
        Some(format!(
            "ended: {} after {}: its processes held {:.1} tokens on average{behind} and at most {} at once when the pool looked, it waited {} for a token, and {} came back",
            job.what,
            seconds(ran),
            on_average(job.held_seconds, ran.as_secs_f64()),
            job.peak,
            seconds(job.waited),
            crate::text::counted(job.counted() as usize, "token", "tokens"),
        ))
    }

    /// Adds a request of the job at <age> for <want>'s tokens. It borrows
    /// first the tokens of the lender it names that no other request
    /// borrows, and the pool grants it the rest all at once at a look
    /// (`step`) when its turn comes, or at once when it borrows them all.
    pub fn ask(&mut self, age: Age, want: Want) -> std::result::Result<Request, Refused> {
        let total = self.total;
        let request = self.new_request(age)?;
        let job = self
            .jobs
            .get_mut(&age)
            .expect("a new request's job is joined");
        let lender = want
            .borrows_from
            .as_deref()
            .and_then(|name| job.lender_named(name));
        job.requests.insert(
            request,
            Asked {
                count: want.count,
                lends_as: want.lends_as,
                borrows_from: want.borrows_from,
                loan: None,
                lent: 0,
                granted: false,
            },
        );
        if let Some(lender) = lender {
            job.lend(lender, request, want.count);
        }
        let asked = job.requests.get_mut(&request).expect("inserted above");
        let need = asked.own();
        if need > total {
            self.end(request);
            return Err(Refused::TooMany { need });
        }
        if need == 0 {
            asked.granted = true;
            self.newly_granted.push(request);
        } else {
            job.waiting.push_back(request);
        }
        Ok(request)
    }

    /// A new request of the joined job at <age>, which the caller adds to
    /// the job; `Refused::Ended` when no such job is joined.
    fn new_request(&mut self, age: Age) -> std::result::Result<Request, Refused> {
        if !self.jobs.contains_key(&age) {
            return Err(Refused::Ended);
        }
        self.requested += 1;
        Ok(Request {
            job: age,
            id: self.requested,
        })
    }

    /// Adds a try of the job at <age> for a token: a request for one token
    /// that the next look (`step`) grants when the job's turn comes with a
    /// token free, after the job's waiting requests, and else turns down, so
    /// that it never waits for a token another job gives back. A process
    /// that can use as many tokens as it gets, and must know how many before
    /// it starts, such as a test program's threads (token.rs), takes its
    /// extra tokens so.
    pub fn try_ask(&mut self, age: Age) -> std::result::Result<Request, Refused> {
        let request = self.new_request(age)?;
        let job = self
            .jobs
            .get_mut(&age)
            .expect("a new request's job is joined");
        job.requests.insert(
            request,
            Asked {
                count: 1,
                lends_as: None,
                borrows_from: None,
                loan: None,
                lent: 0,
                granted: false,
            },
        );
        job.trying.push_back(request);
        Ok(request)
    }

    /// Adds a request of the job at <age> that holds <want>'s tokens already,
    /// <borrowed> of them borrowed, which an earlier pool granted
    /// (token_request.rs): granted at once, even when no token is free, since
    /// its process runs on them. It borrows again from its lender when the
    /// lender has kept its own, and until then counts them as its own
    /// (`Lender::Unkept`); a lender that keeps takes back the tokens its
    /// borrowers kept.
    pub fn keep(
        &mut self,
        age: Age,
        want: Want,
        borrowed: u32,
    ) -> std::result::Result<Request, Refused> {
        let request = self.new_request(age)?;
        let job = self
            .jobs
            .get_mut(&age)
            .expect("a new request's job is joined");
        let borrowed = borrowed.min(want.count);
        let lender = want
            .borrows_from
            .as_deref()
            .filter(|_| borrowed > 0)
            .and_then(|name| job.lender_named(name));
        let lends_as = want.lends_as.clone();
        job.requests.insert(
            request,
            Asked {
                count: want.count,
                lends_as: want.lends_as,
                // A kept request names a lender only when it borrows.
                loan: (borrowed > 0 && want.borrows_from.is_some()).then_some(Loan {
                    tokens: borrowed,
                    from: Lender::Unkept,
                }),
                borrows_from: want.borrows_from,
                lent: 0,
                granted: true,
            },
        );
        if let Some(lender) = lender {
            claim(job, lender, request);
        }
        if let Some(name) = lends_as {
            let borrowers: Vec<Request> = job
                .requests
                .iter()
                .filter(|(_, asked)| {
                    matches!(
                        asked.loan,
                        Some(Loan {
                            from: Lender::Unkept,
                            ..
                        })
                    ) && job.borrows_from_name(asked, &name)
                })
                .map(|(borrower, _)| *borrower)
                .collect();
            for borrower in borrowers {
                claim(job, request, borrower);
            }
        }
        Ok(request)
    }

    /// The tokens <request> borrows from its lender, whether or not the
    /// lender has kept its own since the pool started again.
    pub fn borrowed(&self, request: Request) -> Option<u32> {
        Some(
            self.jobs
                .get(&request.job)?
                .requests
                .get(&request)?
                .borrowed(),
        )
    }

    /// The lenders of the job at <age> whose loans moved when they ended, by
    /// name, with the name of the lender each one's moved to: what a later
    /// pool adopts (`adopt_moved`).
    pub fn moved(&self, age: Age) -> Option<&BTreeMap<String, String>> {
        Some(&self.jobs.get(&age)?.moved)
    }

    /// Adds to the job at <age>, which has just joined, the lenders whose
    /// loans moved under an earlier pool, in <moved> (`moved`), before its
    /// requests keep their tokens.
    pub fn adopt_moved(&mut self, age: Age, moved: BTreeMap<String, String>) {
        self.jobs
            .get_mut(&age)
            .expect("a job adopts what moved as it joins")
            .moved
            .extend(moved);
    }

    /// Counts <tokens> that an earlier pool handed the job at <age> through
    /// its FIFO, in the FIFO or held by its processes, as handed by this
    /// pool: those in the FIFO come back at the next look, and the others
    /// when the processes give them back.
    pub fn adopt(&mut self, age: Age, tokens: u32) {
        self.adopt_reader(age, OWN, tokens);
    }

    /// `adopt`, for the FIFO of <part>.
    pub fn adopt_part(&mut self, part: Part, tokens: u32) {
        self.adopt_reader(part.job, part.number, tokens);
    }

    fn adopt_reader(&mut self, age: Age, number: u64, tokens: u32) {
        if let Some(reader) = self
            .jobs
            .get_mut(&age)
            .and_then(|job| job.readers.get_mut(&number))
        {
            reader.handed += tokens;
        }
    }

    /// The tokens this pool handed the job at <age> through its FIFO and has
    /// not taken back, in the FIFO or held by its processes: what a later
    /// pool adopts (`adopt`).
    pub fn handed(&self, age: Age) -> Option<u32> {
        Some(self.jobs.get(&age)?.readers.get(&OWN)?.handed)
    }

    /// `handed`, for the FIFO of <part>.
    pub fn handed_part(&self, part: Part) -> Option<u32> {
        Some(self.jobs.get(&part.job)?.readers.get(&part.number)?.handed)
    }

    /// Adds a part to the job at <age>: the FIFO <pipe> of one of its
    /// processes, which the pool serves as it serves the job's own. The part
    /// gets one spare at the next look, and more as its readers take them.
    /// None when no such job is joined.
    pub fn join_part(&mut self, age: Age, pipe: P, now: Instant) -> Option<Part> {
        let job = self.jobs.get_mut(&age)?;
        self.parts += 1;
        job.readers.insert(
            self.parts,
            Reader {
                pipe,
                handed: 0,
                put: 0,
                unread: false,
                demand: Demand::Sated {
                    idle_since: None,
                    next_offer: now,
                    backoff: IDLE,
                },
            },
        );
        Some(Part {
            job: age,
            number: self.parts,
        })
    }

    /// Ends <part>: every token the pool handed through its FIFO is free
    /// again, whether it waits in the FIFO or a process that read it ended.
    pub fn leave_part(&mut self, part: Part) {
        if let Some(job) = self.jobs.get_mut(&part.job) {
            job.readers.remove(&part.number);
        }
    }

    /// The token-milliseconds the processes of the job at <age> held since
    /// it joined, as the pool's looks saw them (`step`); None when no such
    /// job is joined.
    pub fn held_ms(&self, age: Age) -> Option<u64> {
        self.jobs
            .get(&age)
            .map(|job| (job.held_seconds * 1000.0).round() as u64)
    }

    /// Ends <request>: the tokens it was granted are free again, and those
    /// it borrowed go back to its lender, which lends them to the requests
    /// that wait to borrow them. Each request that borrows its tokens
    /// borrows from its lender instead as many as it borrowed, and owns the
    /// rest; one that waits and now needs more tokens than the pool has is
    /// refused (`Unlent`). A request of a job that has left is ended
    /// already.
    pub fn end(&mut self, request: Request) {
        let total = self.total;
        let Some(job) = self.jobs.get_mut(&request.job) else {
            return;
        };
        job.waiting.retain(|waiting| *waiting != request);
        job.trying.retain(|trying| *trying != request);
        let Some(asked) = job.requests.remove(&request) else {
            // A request refused as unlent is no longer asked: its
            // connection closed before the refusal reached it.
            self.newly_unlent.retain(|unlent| unlent.request != request);
            return;
        };
        let (lender, mut passing) = match asked.lent_by() {
            Some((lender, tokens)) => (Some(lender), tokens),
            None => (None, 0),
        };
        let borrowers: Vec<Request> = job
            .requests
            .iter()
            .filter(|(_, borrower)| borrower.borrowed_from(request) > 0)
            .map(|(borrower, _)| *borrower)
            .collect();
        // The processes that name it as their lender name it still, and
        // borrow from its lender from now on.
        if let (Some(lender), Some(name), false) = (lender, &asked.lends_as, borrowers.is_empty()) {
            let to = job.requests[&lender]
                .lends_as
                .clone()
                .expect("a lender lends under a name");
            job.moved.insert(name.clone(), to);
        }
        for borrower in borrowers {
            let asked = job.requests.get_mut(&borrower).expect("listed above");
            let passed = asked.borrowed().min(passing);
            let need = asked.count - passed;
            if !asked.granted && need > total {
                job.waiting.retain(|waiting| *waiting != borrower);
                job.requests.remove(&borrower);
                self.newly_unlent.push(Unlent {
                    request: borrower,
                    need,
                });
                continue;
            }
            passing -= passed;
            asked.loan = lender.filter(|_| passed > 0).map(|lender| Loan {
                tokens: passed,
                from: Lender::Request(lender),
            });
        }
        if let Some(lender) = lender {
            job.requests
                .get_mut(&lender)
                .expect("a lender outlives no loan of its tokens")
                .lent -= passing;
            let granted = job.lend_to_waiting(lender);
            self.newly_granted.extend(granted);
        }
    }

    /// The waiting requests refused since the last call, since their lender
    /// ended (`Unlent`).
    pub fn unlent(&mut self) -> Vec<Unlent> {
        std::mem::take(&mut self.newly_unlent)
    }

    /// The requests granted since the last call.
    pub fn granted(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.newly_granted)
    }

    /// The tries turned down since the last call, which hold no token.
    pub fn turned_down(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.newly_turned_down)
    }

    /// Adds the placement <name> of the job <what> that started at
    /// <started_ms>, at <now>: the job waits to start here and may start on
    /// another host instead. It stands in line by its start, and the pool
    /// grants it one token when its turn comes: at once, when a token is free
    /// for it now, else at a later look (`step`). Returns its place in line,
    /// whether the pool granted it its token at once, and the line to log;
    /// None when a placement of that name waits already.
    pub fn place(
        &mut self,
        started_ms: i64,
        name: &str,
        what: &str,
        now: Instant,
    ) -> Option<(Age, bool, String)> {
        if self.placings.values().any(|placing| placing.name == name) {
            return None;
        }
        self.joined += 1;
        let age = Age {
            started_ms,
            joined: self.joined,
        };
        self.placings.insert(
            age,
            Placing {
                what: what.to_string(),
                name: name.to_string(),
                placed_at: now,
                granted_at: None,
            },
        );
        let older = self.jobs.range(..age).count() + self.placings.range(..age).count();
        // The hand-out the next look makes, made now for the placement, so
        // that the job learns at once whether a token is free for it here.
        if self.pressure == Pressure::Normal {
            self.hand_out(now);
        }
        let at_once = match self.newly_placed.iter().position(|placed| *placed == age) {
            Some(at) => {
                self.newly_placed.remove(at);
                true
            }
            None => false,
        };
        Some((
            age,
            at_once,
            format!(
                "placed: {what} (started {}) waits to start here, {older} older jobs and placements",
                crate::text::local_second(started_ms.div_euclid(1000)),
            ),
        ))
    }

    /// The placements granted since the last call.
    pub fn placed(&mut self) -> Vec<Age> {
        std::mem::take(&mut self.newly_placed)
    }

    /// Ends the placement at <age>, whose token, when it was granted one, is
    /// free again, at <now>, and returns the line to log.
    pub fn unplace(&mut self, age: Age, now: Instant) -> Option<String> {
        let placing = self.placings.remove(&age)?;
        let waited = placing.granted_at.unwrap_or(now);
        Some(format!(
            "placement ended: {} after {}, {}",
            placing.what,
            seconds(now.saturating_duration_since(placing.placed_at)),
            match placing.granted_at {
                Some(_) => format!(
                    "granted a token after {}",
                    seconds(waited.saturating_duration_since(placing.placed_at))
                ),
                None => "never granted a token".to_string(),
            }
        ))
    }

    /// The place in line of the placement named <name>, which its job's join
    /// on this host ends (`unplace`); None when no such placement waits.
    pub fn placing_named(&self, name: &str) -> Option<Age> {
        self.placings
            .iter()
            .find(|(_, placing)| placing.name == name)
            .map(|(age, _)| *age)
    }

    /// The pool's tokens, and its joined jobs and placements, the oldest
    /// first, as of <now>.
    pub fn now(&self, now: Instant) -> PoolNow {
        PoolNow {
            total: self.total,
            jobs: self
                .jobs
                .iter()
                .map(|(age, job)| {
                    let held = job.held();
                    let waiting = held == 0 && job.wants();
                    let until = if waiting {
                        now
                    } else {
                        job.first_held_at.unwrap_or(job.joined_at)
                    };
                    (
                        *age,
                        JobNow {
                            what: job.what.clone(),
                            started_ms: age.started_ms,
                            tokens: held,
                            waiting,
                            waited_ms: until.saturating_duration_since(job.joined_at).as_millis()
                                as u64,
                            placing: false,
                        },
                    )
                })
                .chain(self.placings.iter().map(|(age, placing)| {
                    let until = placing.granted_at.unwrap_or(now);
                    (
                        *age,
                        JobNow {
                            what: placing.what.clone(),
                            started_ms: age.started_ms,
                            tokens: u32::from(placing.granted_at.is_some()),
                            waiting: placing.granted_at.is_none(),
                            waited_ms: until
                                .saturating_duration_since(placing.placed_at)
                                .as_millis() as u64,
                            placing: true,
                        },
                    )
                }))
                .collect::<BTreeMap<Age, JobNow>>()
                .into_values()
                .collect(),
        }
    }

    /// The tokens no job holds.
    fn free(&self) -> u32 {
        let handed: u32 = self.jobs.values().map(Job::counted).sum();
        let placed = self
            .placings
            .values()
            .filter(|placing| placing.granted_at.is_some())
            .count() as u32;
        self.total.saturating_sub(handed + placed)
    }

    /// The descriptors of the FIFOs that the pool left empty at the last
    /// look, so that the pool looks again as soon as a process gives a token
    /// back into one. A FIFO the pool put tokens in is readable until a
    /// process takes them, so the pool waits on none of those.
    pub fn drained(&self) -> Vec<RawFd> {
        self.jobs
            .values()
            .flat_map(|job| job.readers.values())
            .filter(|reader| reader.put == 0 && !reader.unread)
            .filter_map(|reader| reader.pipe.fd())
            .collect()
    }

    /// Looks at every job's FIFO at <now> with the host's memory pressure at
    /// <pressure>: takes every token out of every FIFO, then, while the
    /// pressure is normal, hands the free tokens out again, the oldest job
    /// first. A hungry job gets every free token; another job gets one
    /// spare, unless it waits for its next (`Demand::Sated`). Returns the
    /// lines to log.
    pub fn step(&mut self, now: Instant, pressure: Pressure) -> Vec<String> {
        let mut lines = Vec::new();
        let elapsed = self
            .last_step
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        self.last_step = Some(now);
        while self
            .recent
            .front()
            .is_some_and(|(at, _, _)| now.saturating_duration_since(*at) > LOOK_BACK)
        {
            self.recent.pop_front();
        }
        for (age, job) in self.jobs.iter_mut() {
            let (took, errors) = job.look(now);
            if took > 0 {
                self.recent.push_back((now, *age, took));
            }
            for error in errors {
                lines.push(format!(
                    "the pool cannot take the tokens out of a FIFO of {}: {error}",
                    job.what
                ));
            }
        }
        if let Some(line) = self.pressure_changed(now, pressure) {
            lines.push(line);
        }
        if pressure == Pressure::Normal {
            self.hand_out(now);
        }
        // A try waits for no later look: each this look did not grant is
        // turned down.
        for job in self.jobs.values_mut() {
            for tried in job.trying.drain(..) {
                job.requests.remove(&tried);
                self.newly_turned_down.push(tried);
            }
        }
        let seconds = elapsed.as_secs_f64();
        let mut held = 0;
        for (at, job) in self.jobs.values_mut().enumerate() {
            let holds = job.held();
            if holds > 0 && job.first_held_at.is_none() {
                job.first_held_at = Some(now);
            }
            job.held_seconds += f64::from(holds) * seconds;
            job.minute_held += f64::from(holds) * seconds;
            job.minute_requests_waited += job.waiting.len() as f64 * seconds;
            if at > 0 {
                job.behind_seconds += seconds;
                job.held_behind_seconds += f64::from(holds) * seconds;
            }
            if job.wants() {
                job.waited += elapsed;
                self.minute.waited += seconds;
            }
            held += holds;
        }
        self.minute.held += f64::from(held) * seconds;
        if pressure != Pressure::Normal {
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
                // Oldest job first, as the pool hands tokens out.
                for job in self.jobs.values_mut() {
                    lines.push(format!(
                        "  {}: held {:.1} tokens on average, {:.1} requests waited on average",
                        job.what,
                        job.minute_held / span,
                        job.minute_requests_waited / span
                    ));
                }
            }
            for job in self.jobs.values_mut() {
                job.minute_held = 0.0;
                job.minute_requests_waited = 0.0;
            }
            self.minute = Minute::default();
            self.minute_started = Some(now);
        }
        lines
    }

    /// Hands the free tokens out at <now>, the oldest job or placement
    /// first: a job's waiting requests get their tokens, all of a request's
    /// at once, then its tries one token each, then each of its FIFOs gets
    /// every free token when its readers are hungry and one spare otherwise,
    /// unless it waits for its next
    /// (`Demand::Sated`); a placement that waits gets one. A request that
    /// needs more tokens than are free ends the hand-out, so that no younger
    /// job takes the tokens it waits for.
    fn hand_out(&mut self, now: Instant) {
        let mut free = self.free();
        // The jobs and the placements that wait, in one line by age.
        let mut line: Vec<(Age, bool)> = self
            .jobs
            .keys()
            .map(|age| (*age, false))
            .chain(
                self.placings
                    .iter()
                    .filter(|(_, placing)| placing.granted_at.is_none())
                    .map(|(age, _)| (*age, true)),
            )
            .collect();
        line.sort();
        for (age, placing) in line {
            if free == 0 {
                break;
            }
            if placing {
                let placing = self.placings.get_mut(&age).expect("listed above");
                placing.granted_at = Some(now);
                self.newly_placed.push(age);
                free -= 1;
                continue;
            }
            let job = self.jobs.get_mut(&age).expect("listed above");
            while let Some(request) = job.waiting.front().copied() {
                let asked = job
                    .requests
                    .get_mut(&request)
                    .expect("a waiting request is asked");
                let need = asked.own();
                if need > free {
                    return;
                }
                job.waiting.pop_front();
                asked.granted = true;
                self.newly_granted.push(request);
                self.recent.push_back((now, age, need));
                free -= need;
            }
            while free > 0
                && let Some(request) = job.trying.pop_front()
            {
                job.requests
                    .get_mut(&request)
                    .expect("a try is asked")
                    .granted = true;
                self.newly_granted.push(request);
                self.recent.push_back((now, age, 1));
                free -= 1;
            }
            for reader in job.readers.values_mut() {
                if free == 0 {
                    break;
                }
                if reader.unread {
                    continue;
                }
                let offer = match reader.demand {
                    Demand::Hungry => free,
                    Demand::Sated { next_offer, .. } if now >= next_offer => 1,
                    Demand::Sated { .. } => 0,
                };
                if offer == 0 {
                    continue;
                }
                reader.put = reader.pipe.give(offer);
                reader.handed += reader.put;
                free -= reader.put;
            }
        }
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
                for (_, age, took) in &self.recent {
                    *by_job.entry(*age).or_default() += took;
                }
                let took: Vec<String> = by_job
                    .iter()
                    .map(|(age, count)| {
                        let what = self
                            .jobs
                            .get(age)
                            .map_or("a job that has ended", |job| job.what.as_str());
                        format!("{count} by {what}")
                    })
                    .collect();
                let total: u32 = by_job.values().sum();
                Some(format!(
                    "memory pressure is {} (level {}): the pool hands out no token until it is normal; in the {} s before, jobs' processes took {} more than they gave back{}; they hold {} of {} tokens",
                    pressure.word(),
                    pressure as u8,
                    LOOK_BACK.as_secs(),
                    crate::text::counted(total as usize, "token", "tokens"),
                    if took.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", took.join(", "))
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

/// Moves the tokens that the kept request <borrower> of <job> says it
/// borrowed from <lender> back to <lender>, as many as <lender> has that no
/// other request borrows; the rest stay <borrower>'s own.
fn claim<P: Pipe>(job: &mut Job<P>, lender: Request, borrower: Request) {
    let asked = job.requests.get_mut(&borrower).expect("a kept request");
    let unkept = asked.borrowed();
    asked.loan = None;
    job.lend(lender, borrower, unkept);
}

/// <duration> as `12.3 s`.
fn seconds(duration: Duration) -> String {
    format!("{:.1} s", duration.as_secs_f64())
}

/// The host's memory pressure now.
pub fn pressure_now() -> Result<Pressure> {
    crate::host_memory::here()
}

#[cfg(test)]
#[path = "token_pool_tests.rs"]
mod tests;
