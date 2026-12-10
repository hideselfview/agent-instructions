//! A job's place in the token pool of the host its commands run on
//! (token_pool.rs): the FIFO its commands take core tokens from, and the
//! connection that keeps it joined while the job's process runs.
//!
//! The job's builds process makes the FIFO in the pool's jobs folder, holds
//! it open, and joins the pool over the pool's socket with the time the job
//! started (`Joined::join`). Its commands get the FIFO in `BUILDS_TOKENS`,
//! and as make's jobserver in `MAKEFLAGS` and `CARGO_MAKEFLAGS`, which cargo
//! and rustc read (`Joined::variables`). A command that runs inside a job
//! that has a FIFO already, such as a `builds cargo` a step runs, uses the
//! job's FIFO and joins nothing (`Tokens::of_env`).
//!
//! When the pool's connection closes while the job runs, as when `builds
//! token-pool size` starts the pool with another count, a thread of the job
//! joins the new pool with the same FIFO and start (token_pool_link.rs
//! `Kept`), so the job keeps its place in line. The old pool hands the new
//! one the tokens it handed each job (token_pool_serve.rs), so the new pool
//! counts the tokens the job's processes hold as the job's. `builds install`
//! never starts a pool of another code or protocol while a job is joined
//! (token_pool_service.rs), and a job that finds its lock held waits for the
//! install to end, then runs the installed builds (`Joined::open`).
//!
//! A job whose commands run on a host other than this Mac joins that host's
//! pool: it runs them there under `builds token-pool join` with its start
//! (`joined_there`, `cmd_join`).
//!
//! A process of a job whose make-style tool reads tokens from a FIFO, as a
//! compile's rustc does, gives the tool a FIFO of its own instead of the
//! job's, joined to the pool as a part of the job (`Joined::join_part`): the pool
//! serves it as it serves the job's FIFO, and counts every token it handed
//! through it as free again once the process's connection closes, so a tool
//! that is killed while it holds tokens it read loses none of them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::token_pool_link::{Again, Answer, Kept};

/// The variable that names a job's FIFO.
pub const VARIABLE: &str = "BUILDS_TOKENS";

/// How long a job tries to reach its host's pool before it fails: as long
/// as a pool that `builds install` starts again may be away.
const ANSWER_WITHIN: Duration = crate::token_pool_service::AWAY_LIMIT;

/// The variables that give a job's commands the FIFO at <fifo>: itself, and
/// make's jobserver for make-style tools.
pub fn variables_of(fifo: &Path) -> [(&'static str, String); 3] {
    let [first, second] = jobserver_variables_of(fifo);
    let path = fifo.display();
    [(VARIABLE, path.to_string()), first, second]
}

/// The variables that give make-style tools the FIFO at <fifo> as their
/// jobserver, which cargo reads, and rustc under it.
pub fn jobserver_variables_of(fifo: &Path) -> [(&'static str, String); 2] {
    let path = fifo.display();
    [
        ("MAKEFLAGS", format!("--jobserver-auth=fifo:{path}")),
        (
            "CARGO_MAKEFLAGS",
            format!("-j --jobserver-auth=fifo:{path}"),
        ),
    ]
}

/// The milliseconds since 1970 now.
pub fn now_ms() -> i64 {
    (crate::job_claim::now_nanos() / 1_000_000) as i64
}

/// The FIFO of the job that started this process, when one did: the path
/// in `VARIABLE`, as <env> reads the environment.
pub fn inherited(env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Result<Option<PathBuf>> {
    Ok(crate::cargo_place::text_variable(env, VARIABLE)?
        .filter(|path| !path.is_empty())
        .map(PathBuf::from))
}

/// A FIFO joined to its host's pool, until the value drops: a job's, or a
/// part's (`join_part`).
pub struct Joined {
    fifo: PathBuf,
    /// This process's descriptor of its FIFO, which keeps the tokens in it
    /// while the pool starts again.
    _own: std::fs::File,
    /// The connection to the pool, joined again whenever the pool closes it.
    _kept: Kept,
}

/// Each FIFO this process makes gets a number of its own.
static MADE: AtomicU64 = AtomicU64::new(0);

impl Joined {
    /// Joins the job <what>, which started at <started_ms>, to the pool of
    /// this host, whose folder is <pool> (`Places::token_pool`). Fails when
    /// no pool answers within `ANSWER_WITHIN`.
    pub fn join(pool: &Path, started_ms: i64, what: &str) -> Result<Joined> {
        let jobs = crate::token_pool::jobs_dir(pool);
        std::fs::create_dir_all(&jobs).context(|| format!("creating {}", jobs.display()))?;
        let socket = crate::token_pool::socket(pool);
        Joined::open(
            &jobs,
            socket,
            "this job",
            |fifo| crate::token_pool_serve::join_line(started_ms, std::process::id(), fifo, what),
            try_join,
            |socket, why| {
                format!(
                    "no token pool answers on {} ({why}): `builds install` on this Mac, and `builds host setup` for another host, start it",
                    socket.display()
                )
            },
        )
    }

    /// Makes a FIFO beside <job>, the FIFO of this process's job, and joins
    /// it to the job's pool as a part of the job (token_pool.rs `Part`).
    /// None when no pool listens beside the job's FIFO. Fails when the pool
    /// refuses the part, or when no pool takes it within `ANSWER_WITHIN`.
    pub fn join_part(job: &Path) -> Result<Option<Joined>> {
        let (Some(socket), Some(jobs)) = (crate::token_pool::socket_of_fifo(job), job.parent())
        else {
            return Ok(None);
        };
        if !socket.exists() {
            return Ok(None);
        }
        Joined::open(
            jobs,
            socket,
            "a part of a job",
            |fifo| crate::token_pool_serve::part_line(job, fifo),
            try_part,
            |socket, why| {
                format!(
                    "the token pool at {} did not take a part of the job of {}: {why}",
                    socket.display(),
                    job.display()
                )
            },
        )
        .map(Some)
    }

    /// Makes a FIFO in <jobs>, opens it, and joins it to the pool at
    /// <socket> for <what> with the line <line> gives for it, through
    /// <try_once>, trying again while no pool takes it until
    /// `ANSWER_WITHIN` has passed, and then failing with what <unanswered>
    /// says. Deletes the FIFO when the join fails.
    fn open(
        jobs: &Path,
        socket: PathBuf,
        what: &'static str,
        line: impl FnOnce(&Path) -> String,
        try_once: fn(&Path, &str) -> Result<Again>,
        unanswered: impl FnOnce(&Path, &str) -> String,
    ) -> Result<Joined> {
        let fifo = jobs.join(format!(
            "{}.{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::SeqCst)
        ));
        make_fifo(&fifo)?;
        let joined = (|| {
            let own = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&fifo)
                .context(|| format!("opening {}", fifo.display()))?;
            let line = line(&fifo);
            let deadline = Instant::now() + ANSWER_WITHIN;
            let stream = loop {
                match try_once(&socket, &line)? {
                    Again::Kept(stream) => break stream,
                    Again::Replacing(why) => {
                        // The pool of earlier builds ends its jobs first, which
                        // takes as long as they run: wait for the install's lock
                        // to end, then run the installed builds, which join the
                        // new pool.
                        note(format!("{what} waits: {why}"));
                        let lock = crate::token_pool::replacing_file(
                            socket.parent().expect("the socket has a folder"),
                        );
                        crate::flock::wait_for(
                            &lock,
                            libc::LOCK_SH,
                            "replaces the token pool",
                            &|line| note(line),
                        )?;
                        return Err(crate::install_gate::run_again());
                    }
                    Again::NotYet(_) if Instant::now() < deadline => {
                        std::thread::sleep(crate::token_pool_link::TRY_EVERY)
                    }
                    Again::NotYet(why) => fail!("{}", unanswered(&socket, &why)),
                }
            };
            let kept = Kept::new(stream, socket, what, move |socket| try_once(socket, &line))?;
            Ok((own, kept))
        })();
        match joined {
            Ok((own, kept)) => Ok(Joined {
                fifo,
                _own: own,
                _kept: kept,
            }),
            Err(error) => {
                crate::whole_file::remove_if_present(&fifo)?;
                Err(error)
            }
        }
    }

    /// The job's FIFO.
    pub fn fifo(&self) -> &Path {
        &self.fifo
    }

    /// The variables that give the job's commands its FIFO.
    pub fn variables(&self) -> [(&'static str, String); 3] {
        variables_of(&self.fifo)
    }
}

impl Drop for Joined {
    fn drop(&mut self) {
        // The fields drop after this, closing the connection; the pool,
        // which holds the FIFO open, deletes its file too when it sees the
        // job or part end, and this deletes it for a pool that never saw it.
        if let Err(error) = crate::whole_file::remove_if_present(&self.fifo) {
            note(format!(
                "builds could not delete the FIFO {}: {}",
                self.fifo.display(),
                error.text()
            ));
        }
    }
}

/// The process that made the job FIFO named <name>, `<pid>.<number>`
/// (`Joined::join`); None for a name of another form.
pub fn pid_of_fifo(name: &str) -> Option<i32> {
    name.split_once('.').and_then(|(pid, _)| pid.parse().ok())
}

/// The processes that joined the pool whose folder is <pool> as jobs, read
/// from the names of their FIFOs, `<pid>.<number>` (`Joined::join`). Fails
/// when the folder does not read or holds a file of another name.
pub fn joined_pids(pool: &Path) -> Result<std::collections::HashSet<i32>> {
    let jobs = crate::token_pool::jobs_dir(pool);
    let entries = std::fs::read_dir(&jobs).context(|| format!("listing {}", jobs.display()))?;
    let mut pids = std::collections::HashSet::new();
    for entry in entries {
        let name = entry
            .context(|| format!("listing {}", jobs.display()))?
            .file_name();
        match name.to_str().and_then(pid_of_fifo) {
            Some(pid) => pids.insert(pid),
            None => fail!("{} holds {name:?}, which is no job's FIFO", jobs.display()),
        };
    }
    Ok(pids)
}

/// Makes a FIFO at <path>, which only this user reads and writes.
fn make_fifo(path: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())
        .context(|| format!("naming {}", path.display()))?;
    // SAFETY: mkfifo reads the path, a C string that lives through the call.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
        fail!(
            "making the FIFO {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        );
    }
    Ok(())
}

/// Joins the pool at <socket> with <line>; `NotYet` when no pool answers
/// there, as while the pool starts again, and `Replacing` while `builds
/// install` holds the replacing lock beside the socket. Fails when the pool
/// refuses.
fn try_join(socket: &Path, line: &str) -> Result<Again> {
    let lock = crate::token_pool::replacing_file(socket.parent().expect("the socket has a folder"));
    if crate::flock::is_held(&lock)? {
        return Ok(Again::Replacing(format!(
            "`builds install` replaces the token pool at {} once its jobs end",
            socket.display()
        )));
    }
    let (stream, answer) = match crate::token_pool_link::ask(socket, line, Some(ANSWER_WITHIN))? {
        Answer::Answered(stream, answer) => (stream, answer),
        Answer::Unreached(why) | Answer::Ended(why) => return Ok(Again::NotYet(why)),
    };
    if let Some(why) = answer.strip_prefix("refused ") {
        fail!(
            "the token pool at {} refused this job: {}",
            socket.display(),
            why.trim()
        );
    }
    if !answer.starts_with("joined ") {
        fail!(
            "the token pool at {} answered {answer:?} to a join",
            socket.display()
        );
    }
    Ok(Again::Kept(stream))
}

/// Joins a part with <line> to the pool at <socket>; `NotYet` when no pool
/// answers there, or the pool has not seen the part's job join it yet, as
/// while the pool starts again. Fails when the pool refuses the part.
fn try_part(socket: &Path, line: &str) -> Result<Again> {
    let (stream, answer) = match crate::token_pool_link::ask(socket, line, Some(ANSWER_WITHIN))? {
        Answer::Answered(stream, answer) => (stream, answer),
        Answer::Unreached(why) | Answer::Ended(why) => return Ok(Again::NotYet(why)),
    };
    match answer.strip_prefix("refused ") {
        Some(why) if why.starts_with("no job joined") => Ok(Again::NotYet(why.to_string())),
        Some(why) => fail!(
            "the token pool at {} refused a part of a job: {}",
            socket.display(),
            why.trim()
        ),
        None if answer == "joined" => Ok(Again::Kept(stream)),
        None => fail!(
            "the token pool at {} answered {answer:?} to a part of a job",
            socket.display()
        ),
    }
}

/// Where a job's commands take their tokens from: a FIFO this process joined
/// to its host's pool, or the FIFO of the job that started this process.
pub enum Tokens {
    Joined(Joined),
    Inherited(PathBuf),
}

impl Tokens {
    /// The FIFO of the job that started this process, as <env> reads the
    /// environment, else a FIFO of the job <what>, which started at
    /// <started_ms>, joined to the pool of this host whose folder is <pool>.
    pub fn of_env(
        pool: &Path,
        env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
        started_ms: i64,
        what: &str,
    ) -> Result<Tokens> {
        match inherited(env)? {
            Some(fifo) => Ok(Tokens::Inherited(fifo)),
            None => Ok(Tokens::Joined(Joined::join(pool, started_ms, what)?)),
        }
    }

    /// The FIFO.
    pub fn fifo(&self) -> &Path {
        match self {
            Tokens::Joined(joined) => joined.fifo(),
            Tokens::Inherited(fifo) => fifo,
        }
    }

    /// The variables that give the job's commands the FIFO.
    pub fn variables(&self) -> [(&'static str, String); 3] {
        variables_of(self.fifo())
    }
}

/// The words that run <command> on a host joined to that host's pool, as
/// the job <what> that started at <started_ms> (`cmd_join`): a job whose
/// commands run on another host joins there, where they take their tokens.
/// The join ends the job's placement <placed> there, when it has one, whose
/// token held the core the job starts on (token_place.rs).
pub fn joined_there(
    started_ms: i64,
    what: &str,
    placed: Option<&str>,
    command: Vec<String>,
) -> Vec<String> {
    let mut words: Vec<String> = [
        "builds",
        "token-pool",
        "join",
        "--started",
        &started_ms.to_string(),
        "--what",
        &crate::text::one_line(what),
    ]
    .map(String::from)
    .into();
    if let Some(name) = placed {
        words.extend(["--placed".to_string(), name.to_string()]);
    }
    words.push("--".to_string());
    words.extend(command);
    words
}

/// `builds token-pool join --started <ms> --what <text> [--placed <name>]
/// -- <command>...`: joins this host's pool as the job <text> that started
/// at <ms>, ends the job's placement <name> in the pool once it has joined,
/// runs the command in its process group with the job's FIFO in its
/// environment, and exits with the command's status. The job leaves the pool
/// when this process ends.
pub fn cmd_join(places: &crate::places::Places, args: &crate::args::Args) -> Result<()> {
    let usage = || {
        crate::fail::Fail::Message(
            crate::command::Command::TokenPool(crate::command::pool::Join).usage_text(),
        )
    };
    let words = args.positional();
    let Some(("--", command)) = words
        .split_first()
        .map(|(first, rest)| (first.as_str(), rest))
    else {
        return Err(usage());
    };
    if command.is_empty() {
        return Err(usage());
    }
    let started = args.require("started")?;
    let Ok(started_ms) = started.parse() else {
        fail!("--started is {started:?}, not milliseconds since 1970");
    };
    crate::group_run::end_on_stop_signals();
    let joined = Joined::join(&places.token_pool, started_ms, args.require("what")?)?;
    if let Some(name) = args.value("placed")? {
        crate::token_pool_serve::release(&crate::token_pool::socket(&places.token_pool), name)?;
    }
    let mut start = std::process::Command::new(&command[0]);
    start.args(&command[1..]).envs(joined.variables());
    let ran = crate::group_run::run_in_group(start, &command[0]);
    drop(joined);
    ran
}

#[cfg(test)]
#[path = "token_pool_job_tests.rs"]
mod tests;
