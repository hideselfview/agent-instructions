//! The process of the token pool (token_pool.rs): `builds token-pool
//! serve`, which the service manager runs on each host
//! (token_pool_service.rs), and what a job and the pool say to each other
//! over the pool's socket.
//!
//! A job sends one line, `join <protocol> <started_ms> <pid> <fifo>\t<what>`
//! (`join_line`), and the pool answers `joined <tokens>`, or `refused
//! <why>`; the job then keeps the connection open and sends nothing, and the
//! pool counts the job's tokens as free again once the connection closes.
//! A process of a joined job asks for one token with `take <protocol> <fifo>`
//! (`take_line`), naming the FIFO of its job; the pool answers `granted` when
//! the job's turn comes, or `refused <why>`, and the process keeps the
//! connection open while it uses the token. The token is free again once the
//! connection closes.
//! `hello` asks the pool who it is (`Hello`), which `builds install` asks
//! before it decides whether to start the pool again. `jobs` asks for its
//! tokens and joined jobs (`PoolNow`), which the pool answers as one line of
//! JSON, and which the dashboard asks (`jobs`).

use std::io::{BufRead, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_memory::Pressure;
use crate::token_pool::{Age, CODE, Fifo, PROTOCOL, Pool, Request, TICK};

/// What a job asks the pool when it joins: `join <protocol> <started_ms>
/// <pid> <fifo>\t<what>`.
pub fn join_line(started_ms: i64, pid: u32, fifo: &Path, what: &str) -> String {
    format!(
        "join {PROTOCOL} {started_ms} {pid} {}\t{}\n",
        fifo.display(),
        crate::text::one_line(what).replace('\t', " ")
    )
}

/// What a process of a joined job asks the pool for one token: `take
/// <protocol> <fifo>`, naming the FIFO of its job.
pub fn take_line(fifo: &Path) -> String {
    format!("take {PROTOCOL} {}\n", fifo.display())
}

/// Reads a line `take_line` wrote, and returns the FIFO it names; fails,
/// saying why, for any other line.
pub fn parse_take(line: &str) -> Result<PathBuf> {
    let line = line.trim_end_matches('\n');
    let Some(rest) = line.strip_prefix("take ") else {
        fail!("the pool takes `join`, `take`, `jobs` or `hello`, not {line:?}");
    };
    let Some((protocol, fifo)) = rest.split_once(' ') else {
        fail!("a take is `take <protocol> <fifo>`: {line:?}");
    };
    if protocol != PROTOCOL.to_string() {
        fail!("the process speaks protocol {protocol} and this pool speaks {PROTOCOL}");
    }
    Ok(PathBuf::from(fifo))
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
        fail!("the pool takes `join`, `take`, `jobs` or `hello`, not {line:?}");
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

/// What a new connection turned out to be.
enum Welcomed {
    Job(Client),
    Asked(Asked),
    Neither,
}

/// The size past which the pool starts a new log, keeping the last one
/// beside it as `<log>.old`.
const LOG_CAP: u64 = 16 << 20;

/// `builds token-pool serve`: runs the pool of this host, with one token per
/// core, until it is stopped, writing its log lines to <log>.
pub fn serve(places: &crate::places::Places, log: &Path) -> Result<()> {
    crate::output::keep_every_line();
    places.require_volume()?;
    let mut log = Log::open(log)?;
    let total = crate::procs::cores() as u32;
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
    run(
        &listener,
        &jobs,
        total,
        &mut |line| log.line(line),
        &crate::token_pool::pressure_now,
        &AtomicBool::new(false),
    )
}

/// Listens on the socket <path>, unless a pool answers there already.
pub fn listen(path: &Path) -> Result<UnixListener> {
    if let Some(running) = hello(path)? {
        fail!(
            "a token pool (process {}) already listens on {}",
            running.pid,
            path.display()
        );
    }
    crate::whole_file::remove_if_present(path)?;
    let listener =
        UnixListener::bind(path).context(|| format!("listening on {}", path.display()))?;
    listener
        .set_nonblocking(true)
        .context(|| format!("listening on {}", path.display()))?;
    Ok(listener)
}

/// Runs a pool of <total> tokens on <listener> for jobs whose FIFOs are in
/// <jobs>, reading the memory pressure with <pressure> at each look and
/// writing each line to <log>, until <stop> is set.
pub fn run(
    listener: &UnixListener,
    jobs: &Path,
    total: u32,
    log: &mut dyn FnMut(&str) -> Result<()>,
    pressure: &dyn Fn() -> Result<Pressure>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut pool: Pool<Fifo> = Pool::new(total);
    let mut clients: Vec<Client> = Vec::new();
    let mut asked: Vec<Asked> = Vec::new();
    let mut pressure_failed = false;
    while !stop.load(Ordering::SeqCst) {
        let mut fds: Vec<libc::pollfd> = std::iter::once(listener.as_raw_fd())
            .chain(clients.iter().map(|client| client.stream.as_raw_fd()))
            .chain(asked.iter().map(|asked| asked.stream.as_raw_fd()))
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
                Ok((stream, _)) => match welcome(&mut pool, &clients, stream, jobs, now, log)? {
                    Welcomed::Job(client) => clients.push(client),
                    Welcomed::Asked(one) => asked.push(one),
                    Welcomed::Neither => {}
                },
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
        for request in pool.granted() {
            let Some(one) = asked.iter_mut().find(|one| one.request == request) else {
                continue;
            };
            if let Err(error) = one.stream.write_all(b"granted\n") {
                log(&format!("granting a token failed: {error}"))?;
                pool.end(request);
                one.stream.shutdown(std::net::Shutdown::Both).ok();
            }
        }
    }
    Ok(())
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
/// which the pool adds to its job's requests. A connection that says nothing
/// readable within 2 seconds, or that closes before the answer, is logged and
/// dropped.
fn welcome(
    pool: &mut Pool<Fifo>,
    clients: &[Client],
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
    if line.starts_with("take ") {
        return take(pool, clients, stream, &line, log);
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
            if let Err(error) = stream.write_all(format!("refused {why}\n").as_bytes()) {
                log(&format!("telling the job it was refused failed: {error}"))?;
            }
            return Ok(Welcomed::Neither);
        }
    };
    let (age, said) = pool.join(ask.started_ms, &ask.what, fifo, now);
    log(&format!(
        "{said} (process {}, {})",
        ask.pid,
        ask.fifo.display()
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

/// Adds the request for a token that <line> makes, for the joined job whose
/// FIFO it names, and keeps its connection <stream>. The pool answers
/// `granted` when the request's turn comes (`run`).
fn take(
    pool: &mut Pool<Fifo>,
    clients: &[Client],
    mut stream: UnixStream,
    line: &str,
    log: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<Welcomed> {
    let request = parse_take(line).and_then(|fifo| {
        let Some(client) = clients.iter().find(|client| client.fifo == fifo) else {
            fail!("no job joined with the FIFO {}", fifo.display());
        };
        match pool.ask(client.age) {
            Some(request) => Ok(request),
            None => fail!("the job of the FIFO {} has ended", fifo.display()),
        }
    });
    match request {
        Ok(request) => match stream.set_nonblocking(true) {
            Ok(()) => Ok(Welcomed::Asked(Asked { stream, request })),
            Err(error) => {
                log(&format!("keeping a request for a token failed: {error}"))?;
                pool.end(request);
                Ok(Welcomed::Neither)
            }
        },
        Err(error) => {
            let why = error.text();
            if let Err(error) = stream.write_all(format!("refused {why}\n").as_bytes()) {
                log(&format!("telling a process it was refused failed: {error}"))?;
            }
            Ok(Welcomed::Neither)
        }
    }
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
        let pid = name
            .split('.')
            .next()
            .and_then(|pid| pid.parse::<i32>().ok());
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
