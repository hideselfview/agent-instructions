//! Where a job that may run on several hosts starts: on the host whose token
//! pool frees a core token for it first (`place_among`).
//!
//! The job places itself in the pool of every host it may use at once
//! (token_pool.rs `Pool::place`), each placement standing in that pool's
//! line at the job's start, so that the oldest job gets the first token any
//! host frees. Each pool answers the placement at once with what it has to
//! give (`placed <free> <waiting>`), and grants it its token in that answer
//! when a token is free for it then, else later, when its turn comes. The
//! job starts on the host where it would finish first: the moment that host
//! granted the token, plus what starting there adds to the job's time
//! (`Extra`), such as a build folder that is cold for it there, which
//! compiles again everything, and copying its files there and back. While a
//! host that has not granted could still finish the job sooner, were its
//! pool to grant now, the job keeps waiting on it, holding the best token it
//! has; once none could, it starts on the best. On a tie it goes to the host
//! that had the most to give, the free tokens less those that hungry jobs
//! waited for (host_spare.rs `Spare::score`), then the first in the caller's
//! order. The job's placements on the other hosts end, which frees any
//! token they were granted.
//!
//! The winning placement keeps its token (`Placed`) while the job sets up
//! on the host, so no younger job takes that core meanwhile. The job's join
//! to the pool there ends the placement (`Placed::joined`, and `builds
//! token-pool join --placed` on another host), and the pool counts the job's
//! own tokens from then on.
//!
//! A placement in this Mac's pool is a connection of this process
//! (`Way::Socket`). A placement in another host's pool is a `builds
//! token-pool place` there over ssh (`Way::Command`, `cmd_place`), which
//! prints what the pool answers and holds the placement until its stdin
//! closes or the pool ends the placement.
//!
//! A pool that stops while a placement waits, as when `builds install` starts
//! a pool of new code, ends the placement's connection: the placement asks
//! the new pool again for `AWAY_LIMIT`. A granted placement whose pool stops
//! holds nothing more, and its job starts there all the same.

use std::io::BufRead;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_spare::Spare;
use crate::token_pool_link::{Answer, TRY_EVERY};

/// How long a placement asks again while no pool takes it: as long as a pool
/// that `builds install` starts again may be away.
const AWAY_LIMIT: Duration = crate::token_pool_service::AWAY_LIMIT;

/// What one host's placement said.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Heard {
    /// The pool took the placement and had this to give, and whether it
    /// granted the placement its token at once.
    Placed(Spare, bool),
    /// The pool granted the placement its token after it answered.
    Granted,
    /// The placement ended, for this reason: before its grant, the host takes
    /// no part in the wait; after it, the pool holds the token no more.
    Gone(String),
}

/// How a job places itself on one host.
pub enum Way {
    /// In the pool that listens on this socket, from this process.
    Socket(PathBuf),
    /// With this command, `builds token-pool place` on another host, whose
    /// output says what the pool answered.
    Command(Command),
    /// As a request for what the `Want` asks of the joined job whose FIFO
    /// this is, in this Mac's pool, which had this to give
    /// (token_request.rs): a crate's compile that may go to another host
    /// waits for its own job's token here, which the job keeps once granted
    /// (`Placed::held`).
    Request(PathBuf, crate::token_pool::Want, Spare),
}

/// One host's placement while it lasts: dropping it ends the placement, and
/// frees the token the pool granted it.
struct Waiter {
    side: Side,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// What a placement holds, by its way.
enum Side {
    /// A placement in this Mac's pool: the flag that ends it, and its
    /// connection, which a drop shuts down.
    Socket {
        ending: Arc<AtomicBool>,
        stream: Arc<Mutex<Option<UnixStream>>>,
    },
    /// The `builds token-pool place` on another host, which a drop kills.
    Command(Child),
    /// A job's request in this Mac's pool, which a drop stops, and the token
    /// the pool granted it.
    Request(Arc<Requested>),
}

/// A job's request for a token in this Mac's pool, as a placement's
/// waiter keeps it.
struct Requested {
    stop: crate::token_request::Stop,
    held: Mutex<Option<crate::token_request::Held>>,
}

impl Waiter {
    /// Starts the placement <line> by <way>, telling <tell> what it hears.
    fn start(way: Way, line: String, tell: impl Fn(Heard) + Send + 'static) -> Result<Waiter> {
        match way {
            Way::Socket(socket) => {
                let ending = Arc::new(AtomicBool::new(false));
                let stream = Arc::new(Mutex::new(None));
                let (ending_there, stream_there) = (ending.clone(), stream.clone());
                let thread = std::thread::spawn(move || {
                    on_socket(&socket, &line, &tell, &ending_there, &stream_there)
                });
                Ok(Waiter {
                    side: Side::Socket { ending, stream },
                    thread: Some(thread),
                })
            }
            Way::Request(fifo, want, spare) => {
                let request = Arc::new(Requested {
                    stop: crate::token_request::Stop::new()?,
                    held: Mutex::new(None),
                });
                let there = request.clone();
                let thread = std::thread::spawn(move || {
                    tell(Heard::Placed(spare, false));
                    match crate::token_request::take_unless_stopped(&fifo, &want, &there.stop) {
                        Ok(crate::token_request::Taken::Held(held)) => {
                            *there.held.lock().expect("no thread panicked holding it") = Some(held);
                            tell(Heard::Granted);
                        }
                        Ok(crate::token_request::Taken::NoPool) => tell(Heard::Gone(format!(
                            "no token pool listens beside {}",
                            fifo.display()
                        ))),
                        Ok(crate::token_request::Taken::Stopped) => {}
                        Err(error) => tell(Heard::Gone(error.text())),
                    }
                });
                Ok(Waiter {
                    side: Side::Request(request),
                    thread: Some(thread),
                })
            }
            Way::Command(mut command) => {
                let mut child = command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .context(|| "starting a placement on another host".to_string())?;
                let stdout = child.stdout.take().expect("piped above");
                let stderr = child.stderr.take().expect("piped above");
                let thread = std::thread::spawn(move || from_command(stdout, stderr, &tell));
                Ok(Waiter {
                    side: Side::Command(child),
                    thread: Some(thread),
                })
            }
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        match &mut self.side {
            Side::Socket { ending, stream } => {
                ending.store(true, Ordering::SeqCst);
                if let Some(stream) = stream
                    .lock()
                    .expect("no thread panicked holding it")
                    .as_ref()
                {
                    stream.shutdown(std::net::Shutdown::Both).ok();
                }
            }
            Side::Request(request) => request.stop.stop(),
            Side::Command(child) => {
                // Its stdin closes with the kill, and the host's placement
                // ends with its process there.
                child.kill().ok();
                child.wait().ok();
            }
        }
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            crate::output::note("the thread of a placement in a token pool panicked");
        }
    }
}

/// Places a job with <line> in the pool at <socket>, telling <tell> what the
/// pool answers, and holds the placement until <ending> or until the pool
/// ends it. A pool that ends the placement before its grant, as one that
/// stops, gets it again; a pool that takes it for none of `AWAY_LIMIT` ends
/// the wait. <current> holds the connection, which a drop shuts down.
fn on_socket(
    socket: &Path,
    line: &str,
    tell: &dyn Fn(Heard),
    ending: &AtomicBool,
    current: &Mutex<Option<UnixStream>>,
) {
    // A pool binds its socket beside its path and renames it there, so a
    // pool that starts again leaves the path in place: with none, no pool
    // runs here.
    if !socket.exists() {
        tell(Heard::Gone(format!(
            "no token pool listens on {}",
            socket.display()
        )));
        return;
    }
    // `builds install` replaces the pool once its jobs end, and the new pool
    // takes no placement of the earlier builds: this host takes none, and the
    // job starts where one does, or on the first host, where it joins the new
    // pool once it runs.
    match crate::flock::is_held(&crate::token_pool::replacing_file(
        socket.parent().expect("the socket has a folder"),
    )) {
        Ok(false) => {}
        Ok(true) => {
            tell(Heard::Gone(format!(
                "`builds install` replaces the token pool at {} once its jobs end",
                socket.display()
            )));
            return;
        }
        Err(error) => {
            tell(Heard::Gone(error.text()));
            return;
        }
    }
    let mut away = crate::token_pool_link::Away::default();
    loop {
        if ending.load(Ordering::SeqCst) {
            return;
        }
        let why = match crate::token_pool_link::ask(socket, line, None) {
            Err(error) => {
                tell(Heard::Gone(error.text()));
                return;
            }
            Ok(Answer::Answered(stream, answer)) => {
                let Some((spare, at_once)) = crate::token_pool_serve::parse_placed(&answer) else {
                    tell(Heard::Gone(format!(
                        "the token pool at {} answered {answer:?} to a placement",
                        socket.display()
                    )));
                    return;
                };
                away.back();
                match stream.try_clone() {
                    Ok(clone) => {
                        *current.lock().expect("no thread panicked holding it") = Some(clone)
                    }
                    Err(error) => {
                        tell(Heard::Gone(format!("keeping a placement: {error}")));
                        return;
                    }
                }
                if ending.load(Ordering::SeqCst) {
                    stream.shutdown(std::net::Shutdown::Both).ok();
                    return;
                }
                tell(Heard::Placed(spare, at_once));
                let mut reader = std::io::BufReader::new(stream);
                let mut granted = String::new();
                let later = if at_once {
                    None
                } else {
                    Some(reader.read_line(&mut granted))
                };
                match later {
                    None => {
                        tell(Heard::Gone(hold(&mut reader)));
                        return;
                    }
                    Some(Ok(got)) if got > 0 && granted.trim() == "granted" => {
                        tell(Heard::Granted);
                        tell(Heard::Gone(hold(&mut reader)));
                        return;
                    }
                    Some(Ok(got)) if got > 0 => {
                        tell(Heard::Gone(format!(
                            "the token pool at {} answered {:?} to a placement",
                            socket.display(),
                            granted.trim()
                        )));
                        return;
                    }
                    _ => {
                        away.lost(Instant::now());
                        "the pool ended the placement before its grant".to_string()
                    }
                }
            }
            Ok(Answer::Ended(why)) => {
                away.lost(Instant::now());
                why
            }
            Ok(Answer::Unreached(why)) => {
                away.unreached(Instant::now());
                why
            }
        };
        if away.too_long(Instant::now()) {
            tell(Heard::Gone(format!(
                "no token pool at {} took the placement for {} s: {why}",
                socket.display(),
                AWAY_LIMIT.as_secs()
            )));
            return;
        }
        std::thread::sleep(TRY_EVERY);
    }
}

/// Holds a granted placement on its connection <reader> until the pool ends
/// it or a drop shuts it down, the pool sending nothing more on it, and says
/// why the placement ended.
fn hold(reader: &mut std::io::BufReader<UnixStream>) -> String {
    let mut rest = Vec::new();
    match std::io::Read::read_to_end(reader, &mut rest) {
        Ok(_) => "the pool ended the placement".to_string(),
        Err(error) => format!("reading the placement's connection: {error}"),
    }
}

/// Reads what `cmd_place` on another host prints on <stdout>, telling <tell>
/// each answer, until the command ends; then tells why from <stderr>.
fn from_command(
    stdout: std::process::ChildStdout,
    stderr: std::process::ChildStderr,
    tell: &dyn Fn(Heard),
) {
    let mut ended = None;
    for line in std::io::BufReader::new(stdout).lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                ended = Some(format!(
                    "reading what the host's placement printed: {error}"
                ));
                break;
            }
        };
        if line == "granted" {
            tell(Heard::Granted);
        } else if let Some((spare, at_once)) = crate::token_pool_serve::parse_placed(&line) {
            tell(Heard::Placed(spare, at_once));
        } else {
            ended = Some(format!(
                "the host's placement printed {line:?}, which is no answer of a placement"
            ));
            break;
        }
    }
    let mut said = String::new();
    let read = std::io::Read::read_to_string(&mut std::io::BufReader::new(stderr), &mut said);
    let said = match (ended, read, said.trim()) {
        (Some(why), _, _) => why,
        (None, Err(error), _) => format!("reading the host's placement's stderr: {error}"),
        (None, Ok(_), "") => "the placement ended".to_string(),
        (None, Ok(_), said) => said.to_string(),
    };
    tell(Heard::Gone(said));
}

/// The placement that won, holding its token until the job joins the pool
/// of its host (`joined`) or the value drops.
pub struct Placed {
    /// The host whose pool granted the token, by its index in the caller's
    /// list.
    pub at: usize,
    /// The name of the placement, by which the job's join ends it.
    pub name: String,
    /// What each host had to give when the job placed itself there, in the
    /// caller's order; None for a host that did not answer.
    pub spares: Vec<Option<Spare>>,
    waiter: Waiter,
}

impl Placed {
    /// Ends the placement once the job has joined the pool at <socket>,
    /// which then counts the job's own tokens.
    pub fn joined(self, socket: &Path) -> Result<()> {
        crate::token_pool_serve::release(socket, &self.name)
    }

    /// The token the pool granted a `Way::Request` that won, which the job
    /// holds from now on; None for a placement of any other way.
    pub fn held(self) -> Option<crate::token_request::Held> {
        match &self.waiter.side {
            Side::Request(request) => request
                .held
                .lock()
                .expect("no thread panicked holding it")
                .take(),
            Side::Socket { .. } | Side::Command(_) => None,
        }
    }
}

/// Each placement this process makes gets a number of its own.
static MADE: AtomicU64 = AtomicU64::new(0);

/// A name for a new placement, which no other placement of any process
/// shares.
pub fn new_name() -> String {
    format!(
        "{}.{}.{}",
        std::process::id(),
        MADE.fetch_add(1, Ordering::SeqCst),
        crate::job_claim::now_nanos()
    )
}

/// Places the job <what>, which started at <started_ms>, in the pool of each
/// host by its way in <ways>, at once, with the placement <name>, and
/// returns the placement of the host where the job would finish first. Each
/// way comes with what starting there adds to the job's time (`Extra`): a
/// cold build folder's compiles and the copies of the job's files. The job
/// would finish on a host at the moment its pool grants the token, plus that
/// extra: a token granted in the pool's answer counts from the moment the
/// job placed itself. The wait ends once no host still waiting could grant
/// soon enough to finish before the best granted host; on a tie, the host
/// that had the most to give wins, then the first in <ways>. The others'
/// placements end. None when no host's placement could wait, with why each
/// could not. <say> says that the job waits, once every host answered and
/// none granted. Fails when a stop signal reaches the wait.
pub fn place_among(
    ways: Vec<(Way, Extra)>,
    (name, started_ms, what): (&str, i64, &str),
    say: &dyn Fn(String),
) -> Result<std::result::Result<Placed, Vec<String>>> {
    let line = crate::token_pool_serve::place_line(started_ms, name, what);
    let (tell, heard) = mpsc::channel::<(usize, Heard)>();
    let count = ways.len();
    let mut waiters: Vec<Option<Waiter>> = Vec::with_capacity(count);
    let mut hosts: Vec<Host> = Vec::with_capacity(count);
    let placed_at = Instant::now();
    for (at, (way, extra)) in ways.into_iter().enumerate() {
        let tell = tell.clone();
        waiters.push(Some(Waiter::start(way, line.clone(), move |said| {
            tell.send((at, said)).ok();
        })?));
        hosts.push(Host::new(extra.0));
    }
    drop(tell);
    let mut said = false;
    let winner = loop {
        let now = Instant::now();
        let (best, wait) = best_and_until(&hosts, placed_at, now);
        if let (Some(best), Wait::Done) = (best, wait) {
            break best;
        }
        if hosts.iter().all(|host| host.gone.is_some()) {
            return Ok(Err(hosts
                .into_iter()
                .filter_map(|host| host.gone)
                .collect()));
        }
        if !said && best.is_none() && hosts.iter().all(Host::answered) {
            say(format!(
                "{what} waits for a core on {} hosts, and starts on the one where it would finish first",
                hosts.iter().filter(|host| host.gone.is_none()).count()
            ));
            said = true;
        }
        if let Some(signal) = crate::group_run::stop_signal() {
            fail!(
                "{what} stopped on {} while it waited for a core",
                crate::group_run::signal_name(signal)
            );
        }
        // A stop signal's handler only records the signal, so the wait reads
        // it between answers; and a host still waiting stops counting once
        // it could no longer finish first.
        let wait = match wait {
            Wait::Until(until) => until.saturating_duration_since(now).min(TRY_EVERY),
            Wait::Done | Wait::Answers => TRY_EVERY,
        };
        match heard.recv_timeout(wait) {
            Ok((at, Heard::Placed(spare, at_once))) => {
                hosts[at].spare = Some(spare);
                if at_once && hosts[at].granted_at.is_none() {
                    hosts[at].granted_at = Some(placed_at);
                }
            }
            Ok((at, Heard::Granted)) => {
                hosts[at].granted_at.get_or_insert_with(Instant::now);
            }
            Ok((at, Heard::Gone(why))) => hosts[at].gone = Some(why),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Ok(Err(hosts
                    .into_iter()
                    .filter_map(|host| host.gone)
                    .collect()));
            }
        }
    };
    let waiter = waiters[winner].take().expect("each waiter is there once");
    // The others' placements end here, which frees a token one was granted.
    drop(waiters);
    Ok(Ok(Placed {
        at: winner,
        name: name.to_string(),
        spares: hosts.iter().map(|host| host.spare).collect(),
        waiter,
    }))
}

/// What starting a job on a host adds to its time there, beyond the time
/// its work takes on any host: the compiles of a build folder that is cold
/// for it there, and the copies of its files to the host and back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Extra(pub Duration);

/// What the wait heard from one host's placement.
#[derive(Clone, Debug)]
struct Host {
    extra: Duration,
    /// What the pool had to give when it took the placement.
    spare: Option<Spare>,
    /// When the pool granted the token: the moment the job placed itself for
    /// a token granted in the pool's answer.
    granted_at: Option<Instant>,
    /// Why the placement ended, when it did.
    gone: Option<String>,
}

impl Host {
    fn new(extra: Duration) -> Host {
        Host {
            extra,
            spare: None,
            granted_at: None,
            gone: None,
        }
    }

    /// Whether the host answered the placement, or it ended.
    fn answered(&self) -> bool {
        self.spare.is_some() || self.gone.is_some()
    }

    /// When the job would finish here, less the time its work takes on any
    /// host, once the pool granted the token.
    fn finish(&self) -> Option<Instant> {
        Some(self.granted_at? + self.extra)
    }
}

/// Whether a host that has not granted could still be where the job
/// finishes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wait {
    /// No such host: the job takes the best granted one.
    Done,
    /// A host still to answer could grant at once, and finish as soon as the
    /// best or sooner.
    Answers,
    /// A host that answered could finish sooner, were it to grant before this
    /// moment.
    Until(Instant),
}

/// The granted host, by its index in <hosts>, where the job, which placed
/// itself at <placed_at>, would finish first, the one that had the most to
/// give on a tie, then the first; and, at <now>, whether a host that has not
/// granted could still beat it (`Wait`).
fn best_and_until(hosts: &[Host], placed_at: Instant, now: Instant) -> (Option<usize>, Wait) {
    let best = hosts
        .iter()
        .enumerate()
        .filter(|(_, host)| host.gone.is_none())
        .filter_map(|(at, host)| Some((host.finish()?, at, host)))
        .min_by_key(|(finish, at, host)| {
            (*finish, -host.spare.map_or(0, |spare| spare.score()), *at)
        });
    let Some((finish, at, _)) = best else {
        return (None, Wait::Answers);
    };
    let pending = || {
        hosts
            .iter()
            .filter(|host| host.gone.is_none() && host.granted_at.is_none())
    };
    // A token granted in a pool's answer counts from the placement, so a host
    // still to answer could tie.
    if pending().any(|host| host.spare.is_none() && placed_at + host.extra <= finish) {
        return (Some(at), Wait::Answers);
    }
    let until = pending()
        .filter_map(|host| finish.checked_sub(host.extra))
        .filter(|until| *until > now)
        .max();
    (Some(at), until.map_or(Wait::Done, Wait::Until))
}

/// How a job places itself in the pool of <host> as the placement <name>
/// of the job <what> that started at <started_ms>: this Mac's pool over its
/// socket, another host's through `builds token-pool place` there over ssh.
pub fn way_on(
    places: &crate::places::Places,
    ssh: &crate::host::Ssh,
    host: &crate::host::Host,
    placement: (&str, i64, &str),
) -> Result<Way> {
    if host.target.is_none() {
        return Ok(Way::Socket(crate::token_pool::socket(&places.token_pool)));
    }
    let script = format!(
        "\"$HOME/.local/bin/builds\" {}",
        crate::app_remote::shell_line(&place_args(placement))
    );
    Ok(Way::Command(crate::host::command_at(
        ssh,
        host,
        &script,
        crate::host::Terminal::None,
    )?))
}

/// What each of <hosts> had to give when the job placed itself there, by
/// <spares> in the same order, for the line that says where it went.
pub fn spares_words(hosts: &[crate::host::Host], spares: &[Option<Spare>]) -> String {
    hosts
        .iter()
        .zip(spares)
        .map(|(host, spare)| match spare {
            Some(spare) => format!(
                "{} had {} free and {} waiting",
                host.name, spare.free, spare.waiting
            ),
            None => format!("{} did not answer", host.name),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The words after `builds` that run `builds token-pool place` for the
/// placement <name> of the job <what> that started at <started_ms>.
fn place_args((name, started_ms, what): (&str, i64, &str)) -> Vec<String> {
    vec![
        "token-pool".to_string(),
        "place".to_string(),
        "--started".to_string(),
        started_ms.to_string(),
        "--name".to_string(),
        name.to_string(),
        "--what".to_string(),
        crate::text::one_line(what),
    ]
}

/// `builds token-pool place --started <ms> --name <name> --what <text>`:
/// places the job <text> that started at <ms> in this host's pool as <name>,
/// prints what the pool answers, `placed <free> <waiting>` and then `granted`,
/// and holds the placement until its stdin closes or the pool ends the
/// placement, as when the job's join here ends it. Fails when the pool takes
/// no placement.
pub fn cmd_place(places: &crate::places::Places, args: &crate::args::Args) -> Result<()> {
    let started = args.require("started")?;
    let Ok(started_ms) = started.parse() else {
        fail!("--started is {started:?}, not milliseconds since 1970");
    };
    let name = args.require("name")?;
    let line = crate::token_pool_serve::place_line(started_ms, name, args.require("what")?);
    let socket = crate::token_pool::socket(&places.token_pool);
    // The answers of the pool, then the end of stdin, as one stream of what
    // happened.
    let (tell, heard) = mpsc::channel::<Option<Heard>>();
    let closed = tell.clone();
    std::thread::spawn(move || {
        let mut rest = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut rest).ok();
        closed.send(None).ok();
    });
    let _waiter = Waiter::start(Way::Socket(socket), line, move |said| {
        tell.send(Some(said)).ok();
    })?;
    let mut granted = false;
    loop {
        let said = match heard.recv() {
            Ok(Some(said)) => said,
            // Stdin closed: the job gave the placement up.
            Ok(None) | Err(_) => return Ok(()),
        };
        let answer = match said {
            Heard::Placed(spare, at_once) => {
                granted |= at_once;
                crate::token_pool_serve::placed_answer(spare, at_once)
            }
            Heard::Granted => {
                granted = true;
                "granted\n".to_string()
            }
            Heard::Gone(_) if granted => return Ok(()),
            Heard::Gone(why) => fail!("{why}"),
        };
        // Each answer is one line, which stdout passes on as it ends.
        crate::output::answer(answer);
    }
}

#[cfg(test)]
#[path = "token_place_tests.rs"]
mod tests;
