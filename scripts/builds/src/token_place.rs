//! `builds token-pool place`: a placement of a job in this host's token pool
//! (token_pool.rs `Pool::place`), which stands in the pool's line at the
//! job's start. The pool answers the placement at once with what it has to
//! give (`placed <free> <waiting>`), and grants it its token in that answer
//! when a token is free for it then, else later, when its turn comes. The
//! command prints each answer and holds the placement until its stdin closes
//! or the pool ends the placement. A placement is a connection of this
//! process to the pool's socket.
//!
//! A pool that stops while a placement waits, as when `builds install` starts
//! a pool of new code, ends the placement's connection: the placement asks
//! the new pool again for `AWAY_LIMIT`. A granted placement whose pool stops
//! holds nothing more, and its job starts there all the same.

use std::io::BufRead;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::Result;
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

/// A placement in this host's pool while it lasts: dropping it ends the
/// placement, and frees the token the pool granted it.
struct Waiter {
    /// The flag that ends the placement.
    ending: Arc<AtomicBool>,
    /// The placement's connection, which a drop shuts down.
    stream: Arc<Mutex<Option<UnixStream>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Waiter {
    /// Starts the placement <line> in the pool at <socket>, telling <tell>
    /// what it hears.
    fn start(socket: PathBuf, line: String, tell: impl Fn(Heard) + Send + 'static) -> Waiter {
        let ending = Arc::new(AtomicBool::new(false));
        let stream = Arc::new(Mutex::new(None));
        let (ending_there, stream_there) = (ending.clone(), stream.clone());
        let thread = std::thread::spawn(move || {
            on_socket(&socket, &line, &tell, &ending_there, &stream_there)
        });
        Waiter {
            ending,
            stream,
            thread: Some(thread),
        }
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        self.ending.store(true, Ordering::SeqCst);
        if let Some(stream) = self
            .stream
            .lock()
            .expect("no thread panicked holding it")
            .as_ref()
        {
            stream.shutdown(std::net::Shutdown::Both).ok();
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
    let _waiter = Waiter::start(socket, line, move |said| {
        tell.send(Some(said)).ok();
    });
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
