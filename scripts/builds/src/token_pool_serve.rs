//! The process of the token pool (token_pool.rs): `builds token-pool
//! serve`, which the service manager runs on each host
//! (token_pool_service.rs), and what a job and the pool say to each other
//! over the pool's socket.
//!
//! A job sends one line, `join <protocol> <started_ms> <pid> <fifo>\t<what>`
//! (`join_line`), and the pool answers `joined <tokens>`, or `refused
//! <why>`; the job then keeps the connection open and sends nothing, and the
//! pool counts the job's tokens as free again once the connection closes.
//! A process of a joined job asks for its tokens with `take <protocol>
//! <count> <lends_as> <borrows_from> <fifo>` (`take_line`), naming the FIFO
//! of its job, the name by which it lends its tokens to the requests its
//! command makes and the name of the request it borrows from, each `-` for
//! none (token_pool.rs `Want`). The pool answers `granted <borrowed>`, the
//! tokens it borrowed, once it grants all of them, or `refused <why>`, and
//! the process keeps the connection open while it uses the tokens. They are
//! free again once the connection closes.
//! A process that holds tokens an earlier pool granted, as a compile does
//! when the pool starts again, says so with `keep <protocol> <count>
//! <lends_as> <borrows_from> <borrowed> <fifo>` (`keep_line`); the pool
//! counts them as the job's and answers `granted <borrowed>` at once.
//! A process of a joined job that can use as many tokens as it gets asks for
//! each extra one with `try <protocol> <fifo>` (`try_line`); the pool answers
//! `granted 0` at its next look when the job's turn has a token free, and
//! else `busy`, and closes the connection (`Pool::try_ask`).
//! A process of a joined job whose make-style tool reads tokens from a FIFO
//! of its own, as a compile's rustc does, joins that FIFO as a part of its
//! job with `part <protocol> <fifo>\t<part fifo>` (`part_line`); the pool
//! answers `joined`, serves the part's FIFO as it serves the job's, and
//! counts every token it handed through it as free again once the
//! connection closes, however the process ends.
//! A job that may start on several hosts asks each host's pool for a token
//! to start with: `place <protocol> <started_ms> <name>\t<what>`
//! (`place_line`). The pool answers `placed <free> <waiting>` at once, what it
//! had to give then (host_spare.rs `Spare`), with ` granted` after it when a
//! token was free for the placement then, else `granted` on a line of its own
//! when the placement's turn comes; or `refused <why>`. The placement holds
//! its token until its connection closes. The job's join on the host it starts on then
//! ends the placement with `release <protocol> <name>` (`release_line`) on a
//! connection of its own, which the pool answers `released`, closing the
//! placement's connection (token_place.rs).
//! A process of a joined job asks how long the job's processes held its
//! tokens with `held <protocol> <fifo>` (`held_line`), and the pool answers
//! `held <token_ms> <pid>`, the token-milliseconds they held since the job
//! joined it (`Pool::held_ms`) and the pool's own process, which tells one
//! pool from the next, or `refused <why>`, and closes the connection; the
//! hold of an app build's step and a cargo run ask it (step_tokens.rs,
//! cargo_run_cores.rs).
//! `hello` asks the pool who it is (`Hello`), which `builds install` asks
//! before it decides whether to start the pool again. `jobs` asks for its
//! tokens and joined jobs (`PoolNow`), which the pool answers as one line of
//! JSON, and which the dashboard asks (`jobs`).
//!
//! A pool that the service manager stops (SIGTERM) writes the tokens it
//! handed each joined job, in its FIFO or held by its processes, to the
//! handoff file in its folder (`handoff`), and the next pool reads the file
//! when it starts: a job that joins it again with the same FIFO and start
//! keeps those tokens counted as its own (`Pool::adopt`). The file also
//! names each job's lenders whose loans moved to another lender when they
//! ended, so the requests that still name them borrow from that lender
//! when they keep their tokens (`Pool::adopt_moved`). A pool that crashes writes no file, and the tokens its
//! jobs' processes held then count as no job's until they come back.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_memory::Pressure;
use crate::token_pool::{Age, CODE, Fifo, PROTOCOL, Part, Pool, Refused, Request, TICK, Want};

/// What a job asks the pool when it joins: `join <protocol> <started_ms>
/// <pid> <fifo>\t<what>`.
pub fn join_line(started_ms: i64, pid: u32, fifo: &Path, what: &str) -> String {
    format!(
        "join {PROTOCOL} {started_ms} {pid} {}\t{}\n",
        fifo.display(),
        crate::text::one_line(what).replace('\t', " ")
    )
}

/// A name of a request, or `-` for none.
fn name_word(name: &Option<String>) -> &str {
    name.as_deref().unwrap_or("-")
}

/// What a process of a joined job asks the pool for one token that the
/// pool grants only if it is free for the job at its next look: `try
/// <protocol> <fifo>`, naming the FIFO of its job.
#[cfg(test)]
pub fn try_line(fifo: &Path) -> String {
    format!("try {PROTOCOL} {}\n", fifo.display())
}

/// What a process of a joined job asks the pool for <want>'s tokens: `take
/// <protocol> <count> <lends_as> <borrows_from> <fifo>`, naming the FIFO of
/// its job.
pub fn take_line(fifo: &Path, want: &Want) -> String {
    format!(
        "take {PROTOCOL} {} {} {} {}\n",
        want.count,
        name_word(&want.lends_as),
        name_word(&want.borrows_from),
        fifo.display()
    )
}

/// What a process that holds <want>'s tokens, <borrowed> of them borrowed,
/// which an earlier pool granted, tells the pool: `keep <protocol> <count>
/// <lends_as> <borrows_from> <borrowed> <fifo>`, naming the FIFO of its job.
pub fn keep_line(fifo: &Path, want: &Want, borrowed: u32) -> String {
    format!(
        "keep {PROTOCOL} {} {} {} {borrowed} {}\n",
        want.count,
        name_word(&want.lends_as),
        name_word(&want.borrows_from),
        fifo.display()
    )
}

/// What a process of a joined job asks the pool to serve its FIFO <part>
/// as a part of the job whose FIFO is <fifo>: `part <protocol>
/// <fifo>\t<part>`.
#[cfg(test)]
pub fn part_line(fifo: &Path, part: &Path) -> String {
    format!("part {PROTOCOL} {}\t{}\n", fifo.display(), part.display())
}

/// Reads a line `part_line` wrote, and returns the job's FIFO and the
/// part's; fails, saying why, for any other line.
pub fn parse_part(line: &str) -> Result<(PathBuf, PathBuf)> {
    let line = line.trim_end_matches('\n');
    let Some((protocol, fifos)) = line
        .strip_prefix("part ")
        .and_then(|rest| rest.split_once(' '))
    else {
        fail!("a part is `part <protocol> <fifo>\\t<part>`: {line:?}");
    };
    if protocol != PROTOCOL.to_string() {
        fail!("the process speaks protocol {protocol} and this pool speaks {PROTOCOL}");
    }
    let Some((fifo, part)) = fifos.split_once('\t') else {
        fail!("a part is `part <protocol> <fifo>\\t<part>`: {line:?}");
    };
    Ok((PathBuf::from(fifo), PathBuf::from(part)))
}

/// What the pool answers a request it grants, which borrowed <borrowed> of
/// its tokens: `granted <borrowed>`.
pub fn granted_answer(borrowed: u32) -> String {
    format!("granted {borrowed}\n")
}

/// Reads the answer `granted_answer` wrote, and returns the tokens the
/// request borrowed.
pub fn parse_granted(answer: &str) -> Option<u32> {
    answer.strip_prefix("granted ")?.trim().parse().ok()
}

/// What a job that may start here asks the pool: `place <protocol>
/// <started_ms> <name>\t<what>`, naming its placement <name>.
pub fn place_line(started_ms: i64, name: &str, what: &str) -> String {
    format!(
        "place {PROTOCOL} {started_ms} {name}\t{}\n",
        crate::text::one_line(what).replace('\t', " ")
    )
}

/// What a job's join tells the pool of the host it joined, to end its
/// placement <name> there: `release <protocol> <name>`.
pub fn release_line(name: &str) -> String {
    format!("release {PROTOCOL} {name}\n")
}

/// What a process of a joined job asks the pool for the token time its
/// job held: `held <protocol> <fifo>`, naming the FIFO of its job.
pub fn held_line(fifo: &Path) -> String {
    format!("held {PROTOCOL} {}\n", fifo.display())
}

/// Reads a line `held_line` wrote, and returns the FIFO it names; fails,
/// saying why, for any other line.
pub fn parse_held(line: &str) -> Result<PathBuf> {
    let line = line.trim_end_matches('\n');
    let Some((protocol, fifo)) = line
        .strip_prefix("held ")
        .and_then(|rest| rest.split_once(' '))
    else {
        fail!("a question of held tokens is `held <protocol> <fifo>`: {line:?}");
    };
    if protocol != PROTOCOL.to_string() {
        fail!("the process speaks protocol {protocol} and this pool speaks {PROTOCOL}");
    }
    Ok(PathBuf::from(fifo))
}

/// What a pool said of the token time of a job: the token-milliseconds the
/// job's processes held since the job joined it, and the pool's process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldSoFar {
    pub ms: u64,
    pub pool: u32,
}

/// What the pool at <socket> says the processes of the job whose FIFO is
/// <fifo> held since the job joined it; None when no pool listens there.
/// Fails when the pool refuses, as when no job joined with the FIFO, or
/// answers something else.
pub fn held(socket: &Path, fifo: &Path) -> Result<Option<HeldSoFar>> {
    let line = held_line(fifo);
    let answer = match crate::token_pool_link::ask(socket, &line, Some(Duration::from_secs(5)))? {
        crate::token_pool_link::Answer::Answered(_, answer) => answer,
        crate::token_pool_link::Answer::Unreached(_) | crate::token_pool_link::Answer::Ended(_) => {
            return Ok(None);
        }
    };
    if let Some(why) = answer.strip_prefix("refused ") {
        fail!(
            "the token pool at {} refused to say what {} held: {}",
            socket.display(),
            fifo.display(),
            why.trim()
        );
    }
    let words: Vec<&str> = answer.split_whitespace().collect();
    let read = match words[..] {
        ["held", ms, pool] => ms
            .parse()
            .ok()
            .zip(pool.parse().ok())
            .map(|(ms, pool)| HeldSoFar { ms, pool }),
        _ => None,
    };
    match read {
        Some(held) => Ok(Some(held)),
        None => fail!(
            "the token pool at {} answered {answer:?} to a question of held tokens",
            socket.display()
        ),
    }
}

/// A placement, as the pool reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct PlaceAsk {
    pub started_ms: i64,
    pub name: String,
    pub what: String,
}

/// Reads a line `place_line` wrote; fails, saying why, for any other line.
pub fn parse_place(line: &str) -> Result<PlaceAsk> {
    let line = line.trim_end_matches('\n');
    let Some((head, what)) = line
        .strip_prefix("place ")
        .and_then(|rest| rest.split_once('\t'))
    else {
        fail!("a placement is `place <protocol> <started_ms> <name>\\t<what>`: {line:?}");
    };
    let words: Vec<&str> = head.split(' ').collect();
    let [protocol, started, name] = words[..] else {
        fail!("a placement is `place <protocol> <started_ms> <name>\\t<what>`: {line:?}");
    };
    if protocol != PROTOCOL.to_string() {
        fail!("the job speaks protocol {protocol} and this pool speaks {PROTOCOL}");
    }
    let Ok(started_ms) = started.parse() else {
        fail!("a placement's start is a number: {line:?}");
    };
    if name.is_empty() {
        fail!("a placement names itself: {line:?}");
    }
    Ok(PlaceAsk {
        started_ms,
        name: name.to_string(),
        what: what.to_string(),
    })
}

/// Reads a line `release_line` wrote, and returns the placement it names.
pub fn parse_release(line: &str) -> Result<String> {
    let line = line.trim_end_matches('\n');
    let Some((protocol, name)) = line
        .strip_prefix("release ")
        .and_then(|rest| rest.split_once(' '))
    else {
        fail!("a release is `release <protocol> <name>`: {line:?}");
    };
    if protocol != PROTOCOL.to_string() {
        fail!("the job speaks protocol {protocol} and this pool speaks {PROTOCOL}");
    }
    Ok(name.to_string())
}

/// What the pool answers a placement at once: what it had to give before
/// it, and `granted` after when it granted the placement its token then
/// (<at_once>), as `placed <free> <waiting> [granted]`.
pub fn placed_answer(spare: crate::host_spare::Spare, at_once: bool) -> String {
    format!(
        "placed {} {}{}\n",
        spare.free,
        spare.waiting,
        if at_once { " granted" } else { "" }
    )
}

/// Reads the answer `placed_answer` wrote: what the pool had to give, and
/// whether it granted the placement its token at once.
pub fn parse_placed(answer: &str) -> Option<(crate::host_spare::Spare, bool)> {
    let words: Vec<&str> = answer.split_whitespace().collect();
    let (free, waiting, at_once) = match words[..] {
        ["placed", free, waiting] => (free, waiting, false),
        ["placed", free, waiting, "granted"] => (free, waiting, true),
        _ => return None,
    };
    Some((
        crate::host_spare::Spare {
            free: free.parse().ok()?,
            waiting: waiting.parse().ok()?,
        },
        at_once,
    ))
}

/// Ends the placement <name> in the pool at <socket>, whose job has joined
/// the pool: the placement's token is free again, and the pool closes the
/// placement's connection. A pool that knows no such placement, as one that
/// started again since, has nothing to end.
pub fn release(socket: &Path, name: &str) -> Result<()> {
    let line = release_line(name);
    match crate::token_pool_link::ask(socket, &line, Some(Duration::from_secs(5)))? {
        crate::token_pool_link::Answer::Answered(_, answer) if answer == "released" => Ok(()),
        crate::token_pool_link::Answer::Answered(_, answer) => fail!(
            "the token pool at {} answered {answer:?} to the release of a placement",
            socket.display()
        ),
        // A pool that is away holds no placement of the job.
        crate::token_pool_link::Answer::Unreached(_) | crate::token_pool_link::Answer::Ended(_) => {
            Ok(())
        }
    }
}

/// Whether a process asks for tokens, tries for one, or keeps those it
/// holds, with the tokens it says it borrowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Take,
    Try,
    Keep { borrowed: u32 },
}

/// A request's line, as the pool reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct AskLine {
    pub ask: Ask,
    pub want: Want,
    pub fifo: PathBuf,
}

/// Reads a line `take_line`, `try_line` or `keep_line` wrote; fails,
/// saying why, for any other line. A try asks for one token, lent to no one
/// and borrowed from no one.
pub fn parse_ask(line: &str) -> Result<AskLine> {
    let line = line.trim_end_matches('\n');
    if let Some(rest) = line.strip_prefix("try ") {
        let Some((protocol, fifo)) = rest.split_once(' ') else {
            fail!("a try is `try <protocol> <fifo>`: {line:?}");
        };
        if protocol != PROTOCOL.to_string() {
            fail!("the process speaks protocol {protocol} and this pool speaks {PROTOCOL}");
        }
        return Ok(AskLine {
            ask: Ask::Try,
            want: Want::one(),
            fifo: PathBuf::from(fifo),
        });
    }
    let (keep, rest) = if let Some(rest) = line.strip_prefix("take ") {
        (false, rest)
    } else if let Some(rest) = line.strip_prefix("keep ") {
        (true, rest)
    } else {
        fail!(
            "the pool takes `join`, `take`, `try`, `keep`, `part`, `held`, `place`, `release`, `jobs` or `hello`, not {line:?}"
        );
    };
    let words = if keep { 6 } else { 5 };
    let parts: Vec<&str> = rest.splitn(words, ' ').collect();
    if parts.len() != words {
        fail!(
            "a take is `take <protocol> <count> <lends_as> <borrows_from> <fifo>`, and a keep `keep <protocol> <count> <lends_as> <borrows_from> <borrowed> <fifo>`: {line:?}"
        );
    }
    if parts[0] != PROTOCOL.to_string() {
        fail!(
            "the process speaks protocol {} and this pool speaks {PROTOCOL}",
            parts[0]
        );
    }
    let Ok(count) = parts[1].parse::<u32>() else {
        fail!("a request's count is a number: {line:?}");
    };
    if count == 0 {
        fail!("a request asks for at least one token: {line:?}");
    }
    let name = |word: &str| (word != "-").then(|| word.to_string());
    let ask = if keep {
        let Ok(borrowed) = parts[4].parse() else {
            fail!("a keep's borrowed tokens are a number: {line:?}");
        };
        Ask::Keep { borrowed }
    } else {
        Ask::Take
    };
    Ok(AskLine {
        ask,
        want: Want {
            count,
            lends_as: name(parts[2]),
            borrows_from: name(parts[3]),
        },
        fifo: PathBuf::from(parts[words - 1]),
    })
}

/// A job's ask to join, as the pool reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct JoinAsk {
    pub started_ms: i64,
    pub pid: u32,
    pub fifo: PathBuf,
    pub what: String,
}

/// Reads a line `join_line` wrote; fails, saying why, for any other line.
pub fn parse_join(line: &str) -> Result<JoinAsk> {
    let line = line.trim_end_matches('\n');
    let Some(rest) = line.strip_prefix("join ") else {
        fail!(
            "the pool takes `join`, `take`, `try`, `keep`, `part`, `held`, `place`, `release`, `jobs` or `hello`, not {line:?}"
        );
    };
    let Some((head, what)) = rest.split_once('\t') else {
        fail!("a join names its job after a tab: {line:?}");
    };
    let mut words = head.splitn(4, ' ');
    let (Some(protocol), Some(started), Some(pid), Some(fifo)) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        fail!("a join is `join <protocol> <started_ms> <pid> <fifo>`: {line:?}");
    };
    if protocol != PROTOCOL.to_string() {
        fail!("the job speaks protocol {protocol} and this pool speaks {PROTOCOL}");
    }
    let (Ok(started_ms), Ok(pid)) = (started.parse(), pid.parse()) else {
        fail!("a join's start and pid are numbers: {line:?}");
    };
    Ok(JoinAsk {
        started_ms,
        pid,
        fifo: PathBuf::from(fifo),
        what: what.to_string(),
    })
}

/// What the pool answers `hello`: `pool <protocol> <code> <pid> <tokens>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello {
    pub protocol: u32,
    pub code: u64,
    pub pid: u32,
    pub tokens: u32,
}

impl Hello {
    fn line(&self) -> String {
        format!(
            "pool {} {:016x} {} {}\n",
            self.protocol, self.code, self.pid, self.tokens
        )
    }

    /// Reads a line `line` wrote.
    pub fn parse(line: &str) -> Result<Hello> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let parsed = match words[..] {
            ["pool", protocol, code, pid, tokens] => (|| {
                Some(Hello {
                    protocol: protocol.parse().ok()?,
                    code: u64::from_str_radix(code, 16).ok()?,
                    pid: pid.parse().ok()?,
                    tokens: tokens.parse().ok()?,
                })
            })(),
            _ => None,
        };
        match parsed {
            Some(hello) => Ok(hello),
            None => fail!("the token pool answered {:?} to hello", line.trim()),
        }
    }
}

/// Asks the pool at <socket> who it is; None when no pool listens there.
pub fn hello(socket: &Path) -> Result<Option<Hello>> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(error) => fail!("connecting to {}: {error}", socket.display()),
    };
    let what = || format!("asking the token pool at {} who it is", socket.display());
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .context(what)?;
    stream.write_all(b"hello\n").context(what)?;
    let mut line = String::new();
    std::io::BufReader::new(&stream)
        .read_line(&mut line)
        .context(what)?;
    Hello::parse(&line).map(Some)
}

/// Asks the pool at <socket> for its tokens and joined jobs; None when no
/// pool listens there.
pub fn jobs(socket: &Path) -> Result<Option<crate::token_pool::PoolNow>> {
    let mut stream = match UnixStream::connect(socket) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(error) => fail!("connecting to {}: {error}", socket.display()),
    };
    let what = || format!("asking the token pool at {} for its jobs", socket.display());
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .context(what)?;
    stream.write_all(b"jobs\n").context(what)?;
    let mut line = String::new();
    std::io::BufReader::new(&stream)
        .read_line(&mut line)
        .context(what)?;
    match serde_json::from_str(&line) {
        Ok(now) => Ok(Some(now)),
        Err(error) => fail!("the token pool answered {:?} to jobs: {error}", line.trim()),
    }
}

/// `builds token-pool jobs`: prints this host's pool's tokens and joined jobs
/// as one line of JSON (`PoolNow`), which the dashboard reads over ssh.
pub fn cmd_jobs(places: &crate::places::Places) -> Result<()> {
    let socket = crate::token_pool::socket(&places.token_pool);
    match jobs(&socket)? {
        Some(now) => {
            crate::output::answer_line(
                serde_json::to_string(&now).expect("a pool state serializes"),
            );
            Ok(())
        }
        None => fail!("no token pool listens on {}", socket.display()),
    }
}

/// A joined job's connection, and its place in the pool's line.
struct Client {
    stream: UnixStream,
    age: Age,
    fifo: PathBuf,
}

/// A process's request for a token, and its connection, which it closes to
/// give the token back.
struct Asked {
    stream: UnixStream,
    request: Request,
}

/// A part of a job, its connection, which the process closes when the part
/// ends, and its FIFO.
struct PartClient {
    stream: UnixStream,
    part: Part,
    fifo: PathBuf,
}

/// A job's placement, and its connection, which it closes to give up its
/// place, and which the pool closes when the job's join ends it.
struct Placement {
    stream: UnixStream,
    age: Age,
}

/// What a new connection turned out to be.
enum Welcomed {
    Job(Client),
    Asked(Asked),
    Part(PartClient),
    Placed(Placement),
    /// A join's release of a placement, which names it, on a connection that
    /// waits for the answer.
    Release(UnixStream, String),
    Neither,
}

/// The size past which the pool starts a new log, keeping the last one
/// beside it as `<log>.old`.
const LOG_CAP: u64 = 16 << 20;

/// `builds token-pool serve`: runs the pool of this host, with the tokens
/// its size file sets (token_pool.rs `size`), one per core without one,
/// until it is stopped, writing its log lines to <log>.
pub fn serve(places: &crate::places::Places, log: &Path) -> Result<()> {
    crate::output::keep_every_line();
    places.require_volume()?;
    let mut log = Log::open(log)?;
    let total = crate::token_pool::size(&places.token_pool, crate::procs::cores() as u32)?;
    let jobs = crate::token_pool::jobs_dir(&places.token_pool);
    std::fs::create_dir_all(&jobs).context(|| format!("creating {}", jobs.display()))?;
    remove_ended_fifos(&jobs)?;
    let path = crate::token_pool::socket(&places.token_pool);
    let listener = listen(&path)?;
    log.line(&format!(
        "the pool of {total} tokens listens on {} (code {CODE:016x}, process {})",
        path.display(),
        std::process::id()
    ))?;
    for signal in STOP_SIGNALS {
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(signal, stop_on as *const () as libc::sighandler_t) };
    }
    run(
        &listener,
        &places.token_pool,
        total,
        &mut |line| log.line(line),
        &crate::token_pool::pressure_now,
        &STOPPED,
    )
}

/// The signals that stop the pool: the service manager stops it with
/// SIGTERM.
const STOP_SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// Whether a stop signal came (`stop_on`).
static STOPPED: AtomicBool = AtomicBool::new(false);

/// A stop signal's handler: the pool's loop ends at its next turn, which
/// the signal starts at once, as it ends the loop's wait.
extern "C" fn stop_on(_signal: libc::c_int) {
    STOPPED.store(true, Ordering::SeqCst);
}

/// The file a pool that stops writes the tokens it handed its jobs to, for
/// the next pool, in the pool's folder <dir>.
pub fn handoff(dir: &Path) -> PathBuf {
    dir.join("handed.json")
}

/// What a pool that stops hands the next pool in its handoff file.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Handoff {
    handed: Vec<Handed>,
    moved: Vec<Moved>,
}

/// The tokens a pool handed through the FIFO of one joined job or part,
/// which it hands the next pool.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Handed {
    fifo: PathBuf,
    started_ms: i64,
    tokens: u32,
}

/// The lenders of one joined job whose loans moved when they ended, by
/// name, with the name of the lender each one's moved to (token_pool.rs
/// `Pool::moved`), which a pool hands the next pool.
#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Moved {
    fifo: PathBuf,
    started_ms: i64,
    lenders: BTreeMap<String, String>,
}

/// What the last pool handed this one, by the FIFO and start of each job
/// or part, which a job or part that joins again adopts.
#[derive(Default)]
struct Adopted {
    tokens: BTreeMap<(PathBuf, i64), u32>,
    moved: BTreeMap<(PathBuf, i64), BTreeMap<String, String>>,
}

/// Reads and deletes the handoff file of the pool folder <dir>. None when
/// the last pool wrote none, as when it crashed; an error, with the file
/// deleted, when the file does not read.
fn take_handoff(dir: &Path) -> Result<Option<Adopted>> {
    let file = handoff(dir);
    let Some(text) =
        crate::whole_file::read_if_present(&file, |path| std::fs::read_to_string(path))?
    else {
        return Ok(None);
    };
    crate::whole_file::remove_if_present(&file)?;
    let handoff: Handoff = match serde_json::from_str(&text) {
        Ok(handoff) => handoff,
        Err(error) => fail!("{} does not read: {error}", file.display()),
    };
    Ok(Some(Adopted {
        tokens: handoff
            .handed
            .into_iter()
            .map(|one| ((one.fifo, one.started_ms), one.tokens))
            .collect(),
        moved: handoff
            .moved
            .into_iter()
            .map(|one| ((one.fifo, one.started_ms), one.lenders))
            .collect(),
    }))
}

/// Listens on the socket <path>, unless a pool answers there already. The
/// socket is bound beside the path and renamed onto it, so that a client
/// finds a socket at the path at every moment, as while the pool starts
/// again: a compile that finds none takes no token (token_request.rs).
pub fn listen(path: &Path) -> Result<UnixListener> {
    if let Some(running) = hello(path)? {
        fail!(
            "a token pool (process {}) already listens on {}",
            running.pid,
            path.display()
        );
    }
    let staged = path.with_extension(format!("{}.sock", crate::text::staged_suffix()));
    crate::whole_file::remove_if_present(&staged)?;
    let listener =
        UnixListener::bind(&staged).context(|| format!("listening on {}", staged.display()))?;
    std::fs::rename(&staged, path)
        .context(|| format!("moving {} to {}", staged.display(), path.display()))?;
    listener
        .set_nonblocking(true)
        .context(|| format!("listening on {}", path.display()))?;
    Ok(listener)
}

/// Runs a pool of <total> tokens on <listener> in the pool folder <dir>,
/// whose jobs' FIFOs are in its jobs folder, reading the memory pressure
/// with <pressure> at each look and writing each line to <log>, until
/// <stop> is set. It adopts the tokens of the jobs that the last pool's
/// handoff names when they join, and writes its own handoff when it stops.
pub fn run(
    listener: &UnixListener,
    dir: &Path,
    total: u32,
    log: &mut dyn FnMut(&str) -> Result<()>,
    pressure: &dyn Fn() -> Result<Pressure>,
    stop: &AtomicBool,
) -> Result<()> {
    let jobs = &crate::token_pool::jobs_dir(dir);
    let mut pool: Pool<Fifo> = Pool::new(total);
    let mut clients: Vec<Client> = Vec::new();
    let mut asked: Vec<Asked> = Vec::new();
    let mut parts: Vec<PartClient> = Vec::new();
    let mut placements: Vec<Placement> = Vec::new();
    let mut pressure_failed = false;
    let mut adopted = match take_handoff(dir) {
        Ok(handed) => handed.unwrap_or_default(),
        Err(error) => {
            log(&format!(
                "the pool counts none of the tokens the last pool handed its jobs: {}",
                error.text()
            ))?;
            Adopted::default()
        }
    };
    while !stop.load(Ordering::SeqCst) {
        let mut fds: Vec<libc::pollfd> = std::iter::once(listener.as_raw_fd())
            .chain(clients.iter().map(|client| client.stream.as_raw_fd()))
            .chain(asked.iter().map(|asked| asked.stream.as_raw_fd()))
            .chain(parts.iter().map(|part| part.stream.as_raw_fd()))
            .chain(placements.iter().map(|placed| placed.stream.as_raw_fd()))
            .chain(pool.drained())
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: <fds> holds pollfd entries for open descriptors. A poll
        // that a signal interrupts returns early, and the pool looks again.
        unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as libc::nfds_t,
                TICK.as_millis() as libc::c_int,
            )
        };
        let now = Instant::now();
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    match welcome(&mut pool, (&clients, &mut adopted), stream, jobs, now, log)? {
                        Welcomed::Job(client) => clients.push(client),
                        Welcomed::Asked(one) => asked.push(one),
                        Welcomed::Part(part) => parts.push(part),
                        Welcomed::Placed(placed) => placements.push(placed),
                        Welcomed::Release(stream, name) => {
                            release_named(&mut pool, &mut placements, stream, &name, now, log)?
                        }
                        Welcomed::Neither => {}
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => fail!("accepting a job: {error}"),
            }
        }
        let mut ended = Vec::new();
        for (at, client) in clients.iter().enumerate() {
            let fd = client.stream.as_raw_fd();
            if fds
                .iter()
                .any(|polled| polled.fd == fd && polled.revents != 0)
                && closed(&client.stream)
            {
                ended.push(at);
            }
        }
        for at in ended.into_iter().rev() {
            let client = clients.remove(at);
            if let Some(line) = pool.leave(client.age, now) {
                log(&line)?;
            }
            // The processes of an ended job that still wait or run get no
            // token of the pool: closing their connections tells those that
            // wait.
            asked.retain(|one| one.request.job != client.age);
            for part in parts.iter().filter(|part| part.part.job == client.age) {
                crate::whole_file::remove_if_present(&part.fifo)?;
            }
            parts.retain(|part| part.part.job != client.age);
            crate::whole_file::remove_if_present(&client.fifo)?;
        }
        asked.retain(|one| {
            let fd = one.stream.as_raw_fd();
            let ended = fds
                .iter()
                .any(|polled| polled.fd == fd && polled.revents != 0)
                && closed(&one.stream);
            if ended {
                pool.end(one.request);
            }
            !ended
        });
        let mut ended_parts = Vec::new();
        parts.retain(|part| {
            let fd = part.stream.as_raw_fd();
            let ended = fds
                .iter()
                .any(|polled| polled.fd == fd && polled.revents != 0)
                && closed(&part.stream);
            if ended {
                pool.leave_part(part.part);
                ended_parts.push(part.fifo.clone());
            }
            !ended
        });
        for fifo in ended_parts {
            crate::whole_file::remove_if_present(&fifo)?;
        }
        let mut gone = Vec::new();
        placements.retain(|placed| {
            let fd = placed.stream.as_raw_fd();
            let ended = fds
                .iter()
                .any(|polled| polled.fd == fd && polled.revents != 0)
                && closed(&placed.stream);
            if ended {
                gone.push(placed.age);
            }
            !ended
        });
        for age in gone {
            if let Some(line) = pool.unplace(age, now) {
                log(&line)?;
            }
        }
        let level = match pressure() {
            Ok(level) => {
                pressure_failed = false;
                level
            }
            Err(error) => {
                // A pool that cannot read the pressure hands out nothing,
                // and says so once each time reading starts to fail.
                if !pressure_failed {
                    log(&format!(
                        "the pool cannot read the memory pressure and hands out no token: {}",
                        error.text()
                    ))?;
                }
                pressure_failed = true;
                Pressure::Critical
            }
        };
        for line in pool.step(now, level) {
            log(&line)?;
        }
        for unlent in pool.unlent() {
            // The pool forgets an unlent request whose connection closes,
            // so each one it lists has its connection.
            let Some(at) = asked.iter().position(|one| one.request == unlent.request) else {
                log(&format!(
                    "the pool refused a waiting request of the job that started at {} ms when its lender ended, and holds no connection for it",
                    unlent.request.job.started_ms
                ))?;
                continue;
            };
            let one = asked.remove(at);
            refuse(
                one.stream,
                &format!(
                    "its lender ended while it waited, and it needs {} tokens beyond those it borrows, and the pool has {}",
                    unlent.need,
                    pool.total()
                ),
                log,
            )?;
        }
        for request in pool.granted() {
            let Some(one) = asked.iter_mut().find(|one| one.request == request) else {
                continue;
            };
            let borrowed = pool
                .borrowed(request)
                .expect("a request the pool just granted is asked");
            if let Err(error) = one.stream.write_all(granted_answer(borrowed).as_bytes()) {
                log(&format!("granting a request its tokens failed: {error}"))?;
                pool.end(request);
                one.stream.shutdown(std::net::Shutdown::Both).ok();
            }
        }
        let turned_down = pool.turned_down();
        asked.retain_mut(|one| {
            if !turned_down.contains(&one.request) {
                return true;
            }
            // The process learns from the answer, or from the closed
            // connection when the answer does not reach it.
            one.stream.write_all(b"busy\n").ok();
            false
        });
        for age in pool.placed() {
            // The pool ends each placement whose connection closes, so a
            // placement it granted has its connection.
            let Some(at) = placements.iter().position(|placed| placed.age == age) else {
                log(&format!(
                    "the pool granted a token to the placement of the job that started at {} ms, and holds no connection for it",
                    age.started_ms
                ))?;
                if let Some(line) = pool.unplace(age, now) {
                    log(&line)?;
                }
                continue;
            };
            if let Err(error) = placements[at].stream.write_all(b"granted\n") {
                log(&format!("granting a placement its token failed: {error}"))?;
                placements.remove(at);
                if let Some(line) = pool.unplace(age, now) {
                    log(&line)?;
                }
            }
        }
    }
    let moved: Vec<Moved> = clients
        .iter()
        .filter_map(|client| {
            let lenders = pool.moved(client.age)?;
            (!lenders.is_empty()).then(|| Moved {
                fifo: client.fifo.clone(),
                started_ms: client.age.started_ms,
                lenders: lenders.clone(),
            })
        })
        .collect();
    let handed: Vec<Handed> = clients
        .iter()
        .filter_map(|client| {
            Some(Handed {
                fifo: client.fifo.clone(),
                started_ms: client.age.started_ms,
                tokens: pool.handed(client.age)?,
            })
        })
        .chain(parts.iter().filter_map(|part| {
            Some(Handed {
                fifo: part.fifo.clone(),
                started_ms: part.part.job.started_ms,
                tokens: pool.handed_part(part.part)?,
            })
        }))
        .collect();
    let said = format!(
        "the pool stops and hands the next pool the {} it handed {}",
        crate::text::counted(
            handed.iter().map(|one| one.tokens as usize).sum(),
            "token",
            "tokens"
        ),
        crate::text::counted(handed.len(), "job", "jobs")
    );
    crate::whole_file::write(
        &handoff(dir),
        serde_json::to_string(&Handoff { handed, moved }).expect("a handoff serializes"),
    )?;
    log(&said)
}

/// Whether the job's connection <stream>, which poll found readable, has
/// closed: its process ended. A job sends nothing after it joins, so
/// anything else it sends is read and dropped.
fn closed(stream: &UnixStream) -> bool {
    let mut buffer = [0u8; 256];
    // SAFETY: reads into <buffer> from the job's socket without waiting.
    let got = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            libc::MSG_DONTWAIT,
        )
    };
    got == 0
        || (got < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock)
}

/// Reads the first line of a new connection and answers it: a `hello`, a
/// job's join, which the pool joins, or a process's request for a token,
/// which the pool adds to its job's requests, or keeps granted. A job that
/// joins with a FIFO and start that the last pool's handoff names (in
/// <adopted>) keeps the tokens the last pool handed it, and the lenders
/// whose loans moved. A connection that says nothing
/// readable within 2 seconds, or that closes before the answer, is logged and
/// dropped.
fn welcome(
    pool: &mut Pool<Fifo>,
    (clients, adopted): (&[Client], &mut Adopted),
    mut stream: UnixStream,
    jobs: &Path,
    now: Instant,
    log: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<Welcomed> {
    let mut line = String::new();
    let read = stream
        .set_nonblocking(false)
        .and_then(|()| stream.set_read_timeout(Some(Duration::from_secs(2))))
        .and_then(|()| std::io::BufReader::new(&stream).read_line(&mut line));
    if let Err(error) = read {
        log(&format!(
            "a connection said nothing the pool could read: {error}"
        ))?;
        return Ok(Welcomed::Neither);
    }
    if line.trim() == "hello" {
        let hello = Hello {
            protocol: PROTOCOL,
            code: CODE,
            pid: std::process::id(),
            tokens: pool.total(),
        };
        if let Err(error) = stream.write_all(hello.line().as_bytes()) {
            log(&format!("answering a hello failed: {error}"))?;
        }
        return Ok(Welcomed::Neither);
    }
    if line.trim() == "jobs" {
        let said = serde_json::to_string(&pool.now(now)).expect("a pool state serializes");
        if let Err(error) = stream.write_all(format!("{said}\n").as_bytes()) {
            log(&format!("answering a jobs failed: {error}"))?;
        }
        return Ok(Welcomed::Neither);
    }
    if line.starts_with("take ") || line.starts_with("try ") || line.starts_with("keep ") {
        return take(pool, clients, stream, &line, log);
    }
    if line.starts_with("part ") {
        return join_part(pool, (clients, adopted), stream, (&line, jobs), now, log);
    }
    if line.starts_with("held ") {
        let answer = parse_held(&line).and_then(|fifo| {
            let Some(client) = clients.iter().find(|client| client.fifo == fifo) else {
                fail!("no job joined with the FIFO {}", fifo.display());
            };
            match pool.held_ms(client.age) {
                Some(ms) => Ok(ms),
                None => fail!("the job of the FIFO {} has ended", fifo.display()),
            }
        });
        match answer {
            Ok(ms) => {
                if let Err(error) =
                    stream.write_all(format!("held {ms} {}\n", std::process::id()).as_bytes())
                {
                    log(&format!(
                        "answering a question of held tokens failed: {error}"
                    ))?;
                }
            }
            Err(error) => refuse(stream, &error.text(), log)?,
        }
        return Ok(Welcomed::Neither);
    }
    if line.starts_with("place ") {
        return place(pool, stream, &line, now, log);
    }
    if line.starts_with("release ") {
        return Ok(match parse_release(&line) {
            Ok(name) => Welcomed::Release(stream, name),
            Err(error) => {
                refuse(stream, &error.text(), log)?;
                Welcomed::Neither
            }
        });
    }
    let asked = parse_join(&line).and_then(|ask| {
        if ask.fifo.parent() != Some(jobs) {
            fail!(
                "a job's FIFO is in {}, and {} is not",
                jobs.display(),
                ask.fifo.display()
            );
        }
        let fifo = Fifo::open(&ask.fifo)?;
        Ok((ask, fifo))
    });
    let (ask, fifo) = match asked {
        Ok(asked) => asked,
        Err(error) => {
            let why = error.text();
            log(&format!("refused a job: {why}"))?;
            refuse(stream, &why, log)?;
            return Ok(Welcomed::Neither);
        }
    };
    let (age, said) = pool.join(ask.started_ms, &ask.what, fifo, now);
    let key = (ask.fifo.clone(), ask.started_ms);
    let adopts = adopted.tokens.remove(&key);
    if let Some(tokens) = adopts {
        pool.adopt(age, tokens);
    }
    if let Some(moved) = adopted.moved.remove(&key) {
        pool.adopt_moved(age, moved);
    }
    log(&format!(
        "{said} (process {}, {}){}",
        ask.pid,
        ask.fifo.display(),
        adopts.map_or(String::new(), |tokens| format!(
            ", with the {} the last pool handed it",
            crate::text::counted(tokens as usize, "token", "tokens")
        ))
    ))?;
    let answered = stream
        .write_all(format!("joined {}\n", pool.total()).as_bytes())
        .and_then(|()| stream.set_nonblocking(true));
    if let Err(error) = answered {
        log(&format!("answering {} failed: {error}", ask.what))?;
        if let Some(line) = pool.leave(age, now) {
            log(&line)?;
        }
        return Ok(Welcomed::Neither);
    }
    Ok(Welcomed::Job(Client {
        stream,
        age,
        fifo: ask.fifo,
    }))
}

/// Adds the request for tokens that <line> makes, for the joined job whose
/// FIFO it names, and keeps its connection <stream>. The pool answers
/// `granted` when the request's turn comes (`run`), or at once for a keep,
/// whose process holds its tokens already; a try it answers `granted 0` or
/// `busy` at its next look.
fn take(
    pool: &mut Pool<Fifo>,
    clients: &[Client],
    mut stream: UnixStream,
    line: &str,
    log: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<Welcomed> {
    let request = parse_ask(line).and_then(|asked| {
        let Some(client) = clients.iter().find(|client| client.fifo == asked.fifo) else {
            fail!("no job joined with the FIFO {}", asked.fifo.display());
        };
        let count = asked.want.count;
        let request = match asked.ask {
            Ask::Take => pool.ask(client.age, asked.want),
            Ask::Try => pool.try_ask(client.age),
            Ask::Keep { borrowed } => pool.keep(client.age, asked.want, borrowed),
        };
        match request {
            Ok(request) => Ok((asked.ask, request)),
            Err(Refused::Ended) => fail!("the job of the FIFO {} has ended", asked.fifo.display()),
            Err(Refused::TooMany { need }) => fail!(
                "the request asks for {count} tokens and needs {need} beyond those it borrows, and the pool has {}",
                pool.total()
            ),
        }
    });
    match request {
        Ok((ask, request)) => {
            let kept = match ask {
                Ask::Take | Ask::Try => Ok(()),
                Ask::Keep { .. } => {
                    let borrowed = pool
                        .borrowed(request)
                        .expect("a request the pool just kept is asked");
                    stream.write_all(granted_answer(borrowed).as_bytes())
                }
            }
            .and_then(|()| stream.set_nonblocking(true));
            match kept {
                Ok(()) => Ok(Welcomed::Asked(Asked { stream, request })),
                Err(error) => {
                    log(&format!("keeping a request for tokens failed: {error}"))?;
                    pool.end(request);
                    Ok(Welcomed::Neither)
                }
            }
        }
        Err(error) => {
            refuse(stream, &error.text(), log)?;
            Ok(Welcomed::Neither)
        }
    }
}

/// Adds the part that <line> names to the joined job whose FIFO it names,
/// with the tokens the last pool handed through the part's FIFO, when its
/// handoff (in <adopted>) names them, answers `joined`, and keeps its
/// connection <stream>. The part's FIFO is in the pool's jobs folder <jobs>.
fn join_part(
    pool: &mut Pool<Fifo>,
    (clients, adopted): (&[Client], &mut Adopted),
    mut stream: UnixStream,
    (line, jobs): (&str, &Path),
    now: Instant,
    log: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<Welcomed> {
    let joined = parse_part(line).and_then(|(fifo, path)| {
        let Some(client) = clients.iter().find(|client| client.fifo == fifo) else {
            fail!("no job joined with the FIFO {}", fifo.display());
        };
        if path.parent() != Some(jobs) {
            fail!(
                "a part's FIFO is in {}, and {} is not",
                jobs.display(),
                path.display()
            );
        }
        let pipe = Fifo::open(&path)?;
        match pool.join_part(client.age, pipe, now) {
            Some(part) => Ok((part, path)),
            None => fail!("the job of the FIFO {} has ended", fifo.display()),
        }
    });
    let (part, fifo) = match joined {
        Ok(joined) => joined,
        Err(error) => {
            refuse(stream, &error.text(), log)?;
            return Ok(Welcomed::Neither);
        }
    };
    if let Some(tokens) = adopted.tokens.remove(&(fifo.clone(), part.job.started_ms)) {
        pool.adopt_part(part, tokens);
    }
    let answered = stream
        .write_all(b"joined\n")
        .and_then(|()| stream.set_nonblocking(true));
    if let Err(error) = answered {
        log(&format!("answering a part of a job failed: {error}"))?;
        pool.leave_part(part);
        return Ok(Welcomed::Neither);
    }
    Ok(Welcomed::Part(PartClient { stream, part, fifo }))
}

/// Adds the placement that <line> makes, answers what the pool had to give
/// before it, and keeps its connection <stream>. The pool answers `granted`
/// when the placement's turn comes (`run`).
fn place(
    pool: &mut Pool<Fifo>,
    mut stream: UnixStream,
    line: &str,
    now: Instant,
    log: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<Welcomed> {
    let ask = match parse_place(line) {
        Ok(ask) => ask,
        Err(error) => {
            refuse(stream, &error.text(), log)?;
            return Ok(Welcomed::Neither);
        }
    };
    let spare = crate::host_spare::Spare::of(&pool.now(now));
    let Some((age, at_once, said)) = pool.place(ask.started_ms, &ask.name, &ask.what, now) else {
        refuse(
            stream,
            &format!("a placement named {} waits already", ask.name),
            log,
        )?;
        return Ok(Welcomed::Neither);
    };
    log(&said)?;
    let answered = stream
        .write_all(placed_answer(spare, at_once).as_bytes())
        .and_then(|()| stream.set_nonblocking(true));
    if let Err(error) = answered {
        log(&format!(
            "answering the placement of {} failed: {error}",
            ask.what
        ))?;
        if let Some(line) = pool.unplace(age, now) {
            log(&line)?;
        }
        return Ok(Welcomed::Neither);
    }
    Ok(Welcomed::Placed(Placement { stream, age }))
}

/// Ends the placement <name>, whose job has joined this pool, closes its
/// connection, and answers `released` on <stream>. A placement this pool
/// does not hold, as one its job gave up, has nothing to end.
fn release_named(
    pool: &mut Pool<Fifo>,
    placements: &mut Vec<Placement>,
    mut stream: UnixStream,
    name: &str,
    now: Instant,
    log: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<()> {
    if let Some(age) = pool.placing_named(name) {
        if let Some(at) = placements.iter().position(|placed| placed.age == age) {
            placements
                .remove(at)
                .stream
                .shutdown(std::net::Shutdown::Both)
                .ok();
        }
        if let Some(line) = pool.unplace(age, now) {
            log(&format!("{line}; its job joined"))?;
        }
    }
    if let Err(error) = stream.write_all(b"released\n") {
        log(&format!(
            "answering the release of a placement failed: {error}"
        ))?;
    }
    Ok(())
}

/// Answers `refused <why>` on <stream>, and logs a failure to.
fn refuse(
    mut stream: UnixStream,
    why: &str,
    log: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<()> {
    if let Err(error) = stream.write_all(format!("refused {why}\n").as_bytes()) {
        log(&format!("telling a process it was refused failed: {error}"))?;
    }
    Ok(())
}

/// Deletes the FIFO of each job whose process has ended, which a job that
/// was killed before the pool saw it join leaves behind: its name starts
/// with the pid of the process that made it. The pool deletes the FIFO of
/// every job it saw end.
fn remove_ended_fifos(jobs: &Path) -> Result<()> {
    let entries = match std::fs::read_dir(jobs) {
        Ok(entries) => entries,
        Err(error) if crate::fail::gone(&error) => return Ok(()),
        Err(error) => fail!("listing {}: {error}", jobs.display()),
    };
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", jobs.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let pid = crate::token_pool_job::pid_of_fifo(&name);
        if pid.is_none_or(|pid| !crate::procs::runs(pid)) {
            crate::whole_file::remove_if_present(&entry.path())?;
        }
    }
    Ok(())
}

/// The pool's log: the file that its stdout writes to, which it starts again
/// once it passes `LOG_CAP`.
struct Log {
    path: PathBuf,
}

impl Log {
    /// Points stdout at the log <path>, unless stdout is a terminal.
    fn open(path: &Path) -> Result<Log> {
        let log = Log {
            path: path.to_path_buf(),
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
        }
        log.point_stdout()?;
        Ok(log)
    }

    fn point_stdout(&self) -> Result<()> {
        // SAFETY: isatty reads nothing but the descriptor's kind.
        if unsafe { libc::isatty(1) } == 1 {
            return Ok(());
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .context(|| format!("opening the token pool's log {}", self.path.display()))?;
        // SAFETY: dup2 points stdout at the open log file.
        if unsafe { libc::dup2(file.as_raw_fd(), 1) } < 0 {
            fail!(
                "pointing the token pool's log at {}: {}",
                self.path.display(),
                std::io::Error::last_os_error()
            );
        }
        Ok(())
    }

    /// Writes <line> after the local time, and starts a new log once this
    /// one passes `LOG_CAP`.
    fn line(&mut self, line: &str) -> Result<()> {
        crate::output::say(format!(
            "{} {line}",
            crate::text::local_second(crate::app_timing::now())
        ));
        let size = match std::fs::metadata(&self.path) {
            Ok(meta) => meta.len(),
            Err(error) if crate::fail::gone(&error) => return Ok(()),
            Err(error) => fail!("reading {}: {error}", self.path.display()),
        };
        if size > LOG_CAP {
            let old = self.path.with_extension("log.old");
            std::fs::rename(&self.path, &old)
                .context(|| format!("moving {} aside", self.path.display()))?;
            self.point_stdout()?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "token_pool_serve_tests.rs"]
mod tests;
