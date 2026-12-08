//! The gates that keep a builds program off a store of another schema.
//!
//! `builds install` moves each store to its program's schema and puts that
//! program on PATH. A builds program refuses a store of another schema
//! (db.rs), so a command that started before an install could not write a
//! store after the install moved it. The gates make install wait for each
//! such command first. When every store already has the new program's
//! schema and the stored state has its format, install moves nothing and
//! closes no gate: a command that started before the install still writes
//! the shapes that the new program reads.
//!
//! A command uses the stores in one of three ways. A use is a locked file of
//! its own in its kind's folder that says which process runs what and since
//! when.
//! - A command that writes a store after long work, with what it measured
//!   since it started (`Command::stores` gives `Stores::ForLife` for them: a hook
//!   run and a review that asks reviewers), holds a command use for its life.
//! - A landing (`builds land`) holds a command use (`hold`) from its start
//!   until it has written the record of its run, then ends it before it
//!   fast-forwards the main checkout, whose
//!   post-merge hook in agent-instructions runs install: install would wait
//!   forever for a use the landing still held. A landing ends its use while
//!   it waits for its turn among the landings that change the apps, and
//!   while it waits for an app build of its result, and takes it again
//!   before it pushes; when install ran meanwhile, the landing runs the
//!   installed builds in its place.
//! - Every other command takes a connection use while each store connection
//!   it opens is open. Its writes are each one short transaction, so a
//!   command such as `builds cargo test` holds no use while it builds. An
//!   app build's lane is such a command. The lane hands its run to the
//!   installed builds if the generation changed since its parent started
//!   (handed_runs.rs).
//!
//! A command that reads the files that builds processes write for each
//! other (the core ledger and the hosts file, the `.run` and lock files of
//! the app lanes) also holds a state use for its life (`enter_state`). An
//! app build and a `builds lock` hold an app build's use instead, for their
//! whole lives, their waits in the queue included (`enter_app_build`), and
//! an app build's lanes run under its use.
//!
//! Install first takes the install lock, which it holds until its program
//! is on PATH, so a second install waits for it, and no install moves a
//! store or replaces the program while another reads the stores' schemas. Then it
//! reads each store's schema (migrate.rs) and, when every store has its
//! program's and the state its format, puts the program on PATH with every
//! gate open. Otherwise the install is pending and returns, and its waiter
//! (install_pending.rs) runs it once no app build of the earlier builds is
//! left (`wait_for_app_builds`), since an app build reads the stores and the
//! state from its start to its end.
//!
//! Each kind of use has a gate: a file that a use holds a shared lock on
//! while it starts and that install locks exclusively. The waiter of an
//! install that moves a store, or that finds no store with a schema, closes
//! the app builds gate and waits for every app build, then closes the
//! commands gate, waits for every command use, then closes the connections
//! gate and waits
//! for every connection use, then counts one more install in the generation
//! file, moves the stores, puts its program on PATH and opens the gates. So
//! while install waits for a long command, only a command that would hold a
//! command use waits at the gate; the others keep working.
//!
//! The state has one stamp for all of it, `FORMAT`: the file `format` in the
//! install folder, which names the shapes of the records and files in that
//! state, and a folder with no such file is in format 1. An install that
//! changes `FORMAT` or moves a store returns at once and leaves the earlier
//! builds on PATH: a waiter of its own (install_pending.rs) closes the app
//! builds gate alone and waits for every app build's use
//! (`wait_for_app_builds`), since an app build can run for an hour.
//! Meanwhile every command but a new app build starts and runs on the
//! earlier builds, stores and format, and every app build that started
//! before, running or queued, ends on them; a new app build waits. An app build whose lane holds a step because its host cannot show
//! windows waits for a person, not for its own work: the waiter wakes each
//! app build once it has closed the gate (`LANES_WAKE`), and a held lane
//! then ends and lets its checkout go (lock.rs `Held::hold_display`). Once
//! no app build of the earlier builds is left, the waiter runs the install:
//! it closes the commands gate as any install does, then, when it changes
//! `FORMAT`, the state gate, before the connections gate, and waits for
//! every state use. One that keeps every store's schema and `FORMAT` waits
//! for no app build, so an ordinary install waits for no lane or job. A command that waited at the state gate or the app builds
//! gate runs the installed builds in its place when the format changed
//! meanwhile, and a command that passes an open gate fails when the stamp
//! differs from its program's `FORMAT`, so no process reads a stored file in
//! a shape it does not know.
//!
//! A command that finds a gate closed when it starts waits until the gate
//! opens. A lane started by an app build waits at the connections gate too,
//! then goes on whatever the generation: it runs the programs its parent
//! started with and counts
//! the installs from its parent's generation, so a write it makes after an
//! install moved the stores goes to the installed builds (handed_runs.rs).
//! An app build holds no connection while it waits for its lanes, so a lane
//! at the gate never waits for an install that waits for the lane's parent.
//! Other commands run the program at their own path in their place. A connection that finds the gate closed waits too,
//! then opens the store; when install moved it to another schema, db.rs
//! refuses it and says to run the command again.
//!
//! A builds command that runs under a parent's use (`BUILDS_USE` in its
//! environment names the holder) takes none of its own, and one that runs
//! under a parent's state use (`BUILDS_STATE_USE`, or an ancestor's use that
//! a closed gate finds when a script cleared the environment) takes no state
//! use.
//! Waiting at a gate would deadlock: install waits for the holder, which
//! waits for its child. A holder removes the variable from any child it does
//! not wait for. For the same reason install refuses to run under a holder.

use std::convert::Infallible;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::flock::{lock, names, try_lock};
use crate::places::Places;

/// The variable that names the process whose use covers a builds command.
pub const VARIABLE: &str = "BUILDS_USE";

/// The variable that names the process whose state use covers a builds
/// command.
pub const STATE_VARIABLE: &str = "BUILDS_STATE_USE";

/// The format of the state that builds processes write for each other: the
/// shapes of the core ledger's records, the hosts file, the `.run` and lock
/// files of the app lanes, the lanes' sets of app checkouts and the other
/// files a running builds reads that another builds process writes. A change
/// of any raises it, and `builds install` then waits for every state use
/// before it moves them. Format 10 records a checkout's disk booking in its
/// line of the lane's set (lane_size.rs `move_format_9_bookings`), and format
/// 11 gives each record of the core ledger no count of its tools' cores
/// apart from its cores.
pub const FORMAT: u32 = 11;

/// The install generation an app build passes to each lane it starts.
const LANE_GENERATION: &str = "BUILDS_APP_BUILD_GENERATION";

/// Runs the program at this program's path with this process's arguments in
/// its place; returns only when it cannot, with the error that says why.
pub fn run_again() -> Fail {
    use std::os::unix::process::CommandExt;
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(error) => return Fail::Message(format!("finding this program: {error}")),
    };
    // The program takes its own use. A process that holds a use (`hold`)
    // names itself in VARIABLE, and the exec closes the use's file, which
    // ends that use.
    crate::output::finish();
    let error = std::process::Command::new(&program)
        .args(std::env::args_os().skip(1))
        .env_remove(VARIABLE)
        .env_remove(STATE_VARIABLE)
        .exec();
    Fail::Message(format!("running {} again: {error}", program.display()))
}

/// The file that counts the installs that closed the gates.
fn generation_file(places: &Places) -> PathBuf {
    places.install_dir().join("generation")
}

/// How many installs closed the gates: 0 before the first.
fn generation(places: &Places) -> Result<u64> {
    let path = generation_file(places);
    match std::fs::read_to_string(&path) {
        Ok(text) => match text.trim().parse() {
            Ok(count) => Ok(count),
            Err(_) => fail!("{} holds {text:?}, not a count", path.display()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => fail!("reading {}: {error}", path.display()),
    }
}

/// Counts one more install, in one rename. Only install calls it, with both
/// gates closed.
fn advance_generation(places: &Places) -> Result<()> {
    let next = generation(places)? + 1;
    crate::whole_file::write(&generation_file(places), format!("{next}\n"))
}

fn format_file(places: &Places) -> PathBuf {
    places.install_dir().join("format")
}

/// The format of the stored state: 1 for an install folder with no stamp,
/// which builds made before it stamped the state.
fn format_of(places: &Places) -> Result<u32> {
    let path = format_file(places);
    match std::fs::read_to_string(&path) {
        Ok(text) => match text.trim().parse() {
            Ok(format) => Ok(format),
            Err(_) => fail!("{} holds {text:?}, not a format", path.display()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(1),
        Err(error) => fail!("reading {}: {error}", path.display()),
    }
}

/// Whether the stored state has this program's format, so that install need
/// not wait for the state uses.
pub fn has_this_format(places: &Places) -> Result<bool> {
    Ok(format_of(places)? == FORMAT)
}

/// Stamps the stored state with this program's format, once install has moved
/// it, with the gates closed.
pub fn stamp_this_format(places: &Places) -> Result<()> {
    crate::whole_file::write(&format_file(places), format!("{FORMAT}\n"))
}

/// Fails unless the stored state has this program's format.
pub fn require_this_format(places: &Places) -> Result<()> {
    let found = format_of(places)?;
    if found != FORMAT {
        fail!(
            "the stored state of builds is in format {found}, and this builds reads format {FORMAT}: a builds install moves it; run the command again once it finishes"
        );
    }
    Ok(())
}

/// What a use spans.
#[derive(Clone, Copy)]
enum Kind {
    /// A command's life, or the stretch of it that writes the stores after
    /// long work. Install waits for it to end.
    Command,
    /// An open store connection.
    Connection,
    /// A command's life, for a command that reads the stored state
    /// (`FORMAT`). Install waits for it only when it changes `FORMAT`.
    State,
    /// An app build's or a `builds lock`'s hold of the stored state, from its
    /// start to its end, its waits in the queue included; an app build's
    /// lanes run under it. An install that changes `FORMAT` waits for these
    /// first, with only their gate closed (`wait_for_app_builds`), since an
    /// app build can run for an hour. Its files keep the names `lanes`, which
    /// every builds that reads the gates looks for.
    Lane,
}

impl Kind {
    fn gate(self, places: &Places) -> PathBuf {
        places.install_dir().join(match self {
            Kind::Command => "commands.gate",
            Kind::Connection => "connections.gate",
            Kind::State => "state.gate",
            Kind::Lane => "lanes.gate",
        })
    }

    fn uses(self, places: &Places) -> PathBuf {
        places.install_dir().join(match self {
            Kind::Command => "commands",
            Kind::Connection => "connections",
            Kind::State => "state",
            Kind::Lane => "lanes",
        })
    }

    fn waiters(self, places: &Places) -> PathBuf {
        places.install_dir().join(match self {
            Kind::Command => "commands-waiting",
            Kind::Connection => "connections-waiting",
            Kind::State => "state-waiting",
            Kind::Lane => "lanes-waiting",
        })
    }
}

fn open(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).context(|| format!("creating {}", dir.display()))?;
    }
    crate::flock::open_creating(path)
}

/// A use of the stores: its file, which the use holds locked until the
/// process drops the use and the use removes the file. Install removes the
/// file of a use whose process ended without dropping it.
///
/// Only a process that holds a use file's lock removes the file, and only
/// after it checks that the path still names the file it locked, since
/// another process may have made a new file there. A process that takes a
/// use checks the same once it holds the lock, and starts again when the
/// path names another file or none: a file removed while it waited for the
/// lock is no use install can see.
#[derive(Debug)]
pub struct Use {
    _file: File,
    path: PathBuf,
    pid: u32,
}

impl Drop for Use {
    fn drop(&mut self) {
        // The use holds the lock, so the path names its file. A file that
        // stays is one that install removes later, since its lock is free.
        if let Err(error) = std::fs::remove_file(&self.path) {
            crate::output::note(format!(
                "removing {}: {error}; the next builds install removes it",
                self.path.display()
            ));
        }
    }
}

/// Removes the use file at <path>, whose lock <file> holds, when the path
/// still names that file.
fn remove_use_file(file: &File, path: &Path) -> Result<()> {
    if names(file, path)? {
        std::fs::remove_file(path).context(|| format!("removing {}", path.display()))?;
    }
    Ok(())
}

/// Passes <kind>'s gate: returns its file, holding a shared lock, and
/// whether the gate was open. When it is closed, gives <say> the line
/// <waiting> and waits until it opens.
fn pass(
    places: &Places,
    kind: Kind,
    pid: u32,
    waiting: &str,
    say: &mut dyn FnMut(&str),
) -> Result<(File, bool)> {
    let Ok(passed) =
        pass_unless_covered::<Infallible>(places, kind, pid, (waiting, say), || Ok(None))?;
    Ok(passed)
}

/// `pass`, unless the gate is closed and <covered> gives what covers this
/// process, such as the pid of an ancestor whose use covers it: then it
/// returns that, holding no lock and waiting for nothing.
fn pass_unless_covered<C>(
    places: &Places,
    kind: Kind,
    pid: u32,
    (waiting, say): (&str, &mut dyn FnMut(&str)),
    covered: impl FnOnce() -> Result<Option<C>>,
) -> Result<std::result::Result<(File, bool), C>> {
    let path = kind.gate(places);
    let gate = open(&path)?;
    let passed = pass_lock(&gate, &path, libc::LOCK_SH, || {
        if let Some(cover) = covered()? {
            return Ok(Err(cover));
        }
        let waiter = locked_use(kind.waiters(places), pid)?;
        say(waiting);
        Ok(Ok(waiter))
    })?;
    Ok(passed.map(|was_open| (gate, was_open)))
}

/// Takes <how> on <file>, the lock at <path>: at once when it is free, and
/// otherwise after <register_waiter> registers the wait, holding the use it
/// returns while it waits. Returns whether the lock was free, or, holding no
/// lock, what <register_waiter> returned in place of a use.
fn pass_lock<C>(
    file: &File,
    path: &Path,
    how: libc::c_int,
    register_waiter: impl FnOnce() -> Result<std::result::Result<Use, C>>,
) -> Result<std::result::Result<bool, C>> {
    if try_lock(file, how, path)? {
        return Ok(Ok(true));
    }
    let _waiter = match register_waiter()? {
        Ok(waiter) => waiter,
        Err(cover) => return Ok(Err(cover)),
    };
    lock(file, how, path)?;
    Ok(Ok(false))
}

/// Takes a use of <kind> for process <pid>, which runs `builds <what>` since
/// the local time <since>, while the gate held open by <gate> stays open.
fn take(places: &Places, kind: Kind, gate: File, pid: u32, what: &str, since: &str) -> Result<Use> {
    let mut usage = locked_use(kind.uses(places), pid)?;
    usage
        ._file
        .set_len(0)
        .context(|| format!("writing {}", usage.path.display()))?;
    usage
        ._file
        .write_all(format!("process {pid}, builds {what}, since {since}\n").as_bytes())
        .context(|| format!("writing {}", usage.path.display()))?;
    // Closing the gate's file releases the shared lock; the use is in place.
    drop(gate);
    Ok(usage)
}

fn locked_use(dir: PathBuf, pid: u32) -> Result<Use> {
    let path = dir.join(pid.to_string());
    loop {
        let file = open(&path)?;
        lock(&file, libc::LOCK_EX, &path)?;
        if names(&file, &path)? {
            return Ok(Use {
                _file: file,
                path,
                pid,
            });
        }
    }
}

const RUNS_AGAIN: &str =
    "builds install runs: this command waits until it finishes, then runs the installed builds";

const WAITS_FOR_STATE: &str =
    "builds install moves the stored state: this command waits until it finishes";

const WAITS_FOR_MOVE: &str =
    "builds install moves the stores: this command waits until it finishes";

/// How a command enters the stores.
pub enum Entered<T> {
    /// The command starts with its use or the state for its connection uses.
    Start(T),
    /// The command waited while an install ran, and must run the installed
    /// program in its place.
    RunAgain,
}

/// Passes the commands gate and takes a use for the life of the command
/// <what> of process <pid>, started at the local time <since>; gives <say>
/// the line that says it waits at the closed gate.
pub fn enter_for_life(
    places: &Places,
    pid: u32,
    what: &str,
    since: &str,
    say: &mut dyn FnMut(&str),
) -> Result<Entered<Use>> {
    match pass(places, Kind::Command, pid, RUNS_AGAIN, say)? {
        (gate, true) => Ok(Entered::Start(take(
            places,
            Kind::Command,
            gate,
            pid,
            what,
            since,
        )?)),
        (_, false) => Ok(Entered::RunAgain),
    }
}

/// How a command that reads the stored state entered it: a command with a
/// state use (`enter_state`), or an app build or `builds lock` with an app
/// build's use (`enter_app_build`).
#[derive(Debug)]
pub enum StateEntry {
    /// It holds a use of its own.
    Use(Use),
    /// It found its gate closed while the process named here, one of its
    /// ancestors, held a state use or an app build's use: it runs under that
    /// use.
    Covered(i32),
}

/// Passes the state gate and takes a use for the life of the command <what>
/// of process <pid>, started at the local time <since>, which reads the stored
/// state; gives <say> the line that says it waits at the closed gate. When
/// the command waited and the install moved the state to another format
/// than this program's (`FORMAT`) meanwhile, the command runs the installed
/// builds in its place (`RunAgain`): it has done nothing yet. Fails when the
/// state has another format with the gate open.
///
/// A command that finds the gate closed while one of its ancestors holds a
/// state use runs under that use and waits for nothing: the install waits for
/// the ancestor, which waits for the command. An ancestor names its use in
/// `STATE_VARIABLE` too, but a script that a step runs may clear the
/// environment, as bae's Mac build does before its `builds cargo`.
pub fn enter_state(
    places: &Places,
    pid: u32,
    what: &str,
    since: &str,
    say: &mut dyn FnMut(&str),
) -> Result<Entered<StateEntry>> {
    let covered = || ancestor_state_use(places, pid);
    let (gate, was_open) =
        match pass_unless_covered(places, Kind::State, pid, (WAITS_FOR_STATE, say), covered)? {
            Ok(passed) => passed,
            Err(holder) => return Ok(Entered::Start(StateEntry::Covered(holder))),
        };
    if !was_open && !has_this_format(places)? {
        return Ok(Entered::RunAgain);
    }
    require_this_format(places)?;
    Ok(Entered::Start(StateEntry::Use(take(
        places,
        Kind::State,
        gate,
        pid,
        what,
        since,
    )?)))
}

/// The first ancestor of process <pid> that holds a state use or an app
/// build's use.
fn ancestor_state_use(places: &Places, pid: u32) -> Result<Option<i32>> {
    let processes = crate::procs::Processes::read()?;
    let ancestors: Vec<i32> = processes
        .ancestry(pid as i32)
        .iter()
        .skip(1)
        .map(|process| process.pid)
        .collect();
    state_use_of(places, &ancestors)
}

/// The first of <pids> that holds a state use or an app build's use.
fn state_use_of(places: &Places, pids: &[i32]) -> Result<Option<i32>> {
    let dirs = [Kind::State.uses(places), Kind::Lane.uses(places)];
    for pid in pids {
        for dir in &dirs {
            if crate::flock::is_held(&dir.join(pid.to_string()))? {
                return Ok(Some(*pid));
            }
        }
    }
    Ok(None)
}

/// Passes the app builds gate and takes a use for the life of the app build
/// or `builds lock` <what> of process <pid>, started at the local time
/// <since>: its lanes, its waits in the queue and its steps run under it.
/// When the gate was closed, an install that changes the format waited for
/// the app builds of the earlier builds and moved the state meanwhile, so
/// the command runs the installed builds in its place (`RunAgain`): it has
/// done nothing yet. Fails when the state has another format than this
/// program's with the gate open, as `require_this_format` says.
pub fn enter_app_build(
    places: &Places,
    pid: u32,
    what: &str,
    since: &str,
) -> Result<Entered<StateEntry>> {
    let covered = || ancestor_state_use(places, pid);
    let passed = pass_unless_covered(
        places,
        Kind::Lane,
        pid,
        (RUNS_AGAIN, &mut |line| crate::output::note(line)),
        covered,
    )?;
    match passed {
        Err(holder) => Ok(Entered::Start(StateEntry::Covered(holder))),
        Ok((_, false)) => Ok(Entered::RunAgain),
        Ok((gate, true)) => {
            require_this_format(places)?;
            Ok(Entered::Start(StateEntry::Use(take(
                places,
                Kind::Lane,
                gate,
                pid,
                what,
                since,
            )?)))
        }
    }
}

/// The connection uses of one process: the first open connection takes the
/// process's use, and the last one to close ends it, except while the process
/// holds a command use (`hold`).
pub struct PerConnection {
    places: Places,
    pid: u32,
    what: String,
    since: String,
    /// The installs counted when this process started. An install that
    /// closes the gates counts one more before it moves the stores and
    /// replaces the program, so a count that differs says such an install
    /// ran since. An install that closes no gate moves no store and counts
    /// none.
    generation: u64,
    /// The use that the process's open connections share. It ends when the
    /// last of them closes and drops it.
    shared: Mutex<Weak<Use>>,
    /// Whether the process holds a command use (`hold`) now.
    holding: AtomicBool,
}

impl PerConnection {
    /// Captures the starting generation while holding the connections gate.
    /// A lane compares it with its parent's generation to check that it can
    /// start on the program its parent selected. Other commands get RunAgain
    /// if they had to wait.
    pub fn enter(
        places: Places,
        pid: u32,
        what: &str,
        since: &str,
        parent_generation: Option<u64>,
        say: &mut dyn FnMut(&str),
    ) -> Result<Entered<Self>> {
        let waiting = if parent_generation.is_some() {
            WAITS_FOR_MOVE
        } else {
            RUNS_AGAIN
        };
        let (_gate, was_open) = pass(&places, Kind::Connection, pid, waiting, say)?;
        if !was_open && parent_generation.is_none() {
            return Ok(Entered::RunAgain);
        }
        Ok(Entered::Start(match parent_generation {
            Some(parent) => Self::counting_from(places, pid, what, since, parent),
            None => Self::new(places, pid, what, since)?,
        }))
    }

    pub fn new(places: Places, pid: u32, what: &str, since: &str) -> Result<PerConnection> {
        let installs = generation(&places)?;
        Ok(Self::counting_from(places, pid, what, since, installs))
    }

    /// A process that counts the installs from <generation>: a lane counts
    /// from the generation of the app build that started it, since it runs
    /// the programs that build started with.
    fn counting_from(
        places: Places,
        pid: u32,
        what: &str,
        since: &str,
        generation: u64,
    ) -> PerConnection {
        PerConnection {
            generation,
            places,
            pid,
            what: what.to_string(),
            since: since.to_string(),
            shared: Mutex::new(Weak::new()),
            holding: AtomicBool::new(false),
        }
    }

    /// Takes a command use that the process holds until it drops the value
    /// returned, which a running install waits for, waiting at the gate while
    /// an install runs. No connection of the process may be open: install
    /// waits for it before it opens the gate.
    pub fn hold(&self) -> Result<Holding<'_>> {
        let (gate, _) = pass(
            &self.places,
            Kind::Command,
            self.pid,
            "builds install runs: this command waits until it finishes",
            &mut |line| crate::output::note(line),
        )?;
        let taken = take(
            &self.places,
            Kind::Command,
            gate,
            self.pid,
            &self.what,
            &self.since,
        )?;
        self.holding.store(true, Ordering::SeqCst);
        Ok(Holding {
            per_connection: self,
            named: false,
            _use: taken,
        })
    }

    /// A use for one connection, waiting at the gate while an install runs;
    /// none while the process holds a command use.
    pub fn take(&self) -> Result<Option<ConnectionUse>> {
        self.take_saying(&mut |line| crate::output::note(line))
    }

    /// `take`, giving <say> the line that says it waits at the closed gate.
    fn take_saying(&self, say: &mut dyn FnMut(&str)) -> Result<Option<ConnectionUse>> {
        if self.holding.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let mut shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = shared.upgrade() {
            return Ok(Some(ConnectionUse { held }));
        }
        let (gate, _) = pass(
            &self.places,
            Kind::Connection,
            self.pid,
            WAITS_FOR_MOVE,
            say,
        )?;
        let held = Arc::new(take(
            &self.places,
            Kind::Connection,
            gate,
            self.pid,
            &self.what,
            &self.since,
        )?);
        *shared = Arc::downgrade(&held);
        Ok(Some(ConnectionUse { held }))
    }

    /// Fails when this process has a store connection open. A command that
    /// waits for builds commands it started, such as an app build waiting for
    /// its lanes, holds none: install waits for every open connection, and
    /// those commands may wait at the gate install closed.
    pub fn require_no_connection(&self, waiting_for: &str) -> Result<()> {
        let shared = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.strong_count() > 0 {
            fail!("this command holds a store connection open while it waits for {waiting_for}");
        }
        Ok(())
    }

    /// Whether an install that closed the gates ran since this process
    /// started.
    fn install_ran(&self) -> Result<bool> {
        Ok(generation(&self.places)? != self.generation)
    }
}

/// A command use that a process holds for a stretch of its life
/// (`PerConnection::hold`). While it lasts, the process's connections take no
/// use of their own; once it ends, they take theirs again.
pub struct Holding<'a> {
    per_connection: &'a PerConnection,
    /// Whether `hold` named this process in VARIABLE, which the end of the
    /// use removes.
    named: bool,
    _use: Use,
}

impl Drop for Holding<'_> {
    // Rust drops the fields after this runs, so the use ends after the
    // connections may take theirs again.
    fn drop(&mut self) {
        self.per_connection.holding.store(false, Ordering::SeqCst);
        if self.named {
            // SAFETY: as in `hold`: the other threads an app build's lane runs
            // here read no environment.
            unsafe { std::env::remove_var(VARIABLE) };
        }
    }
}

/// A share of the process's use of the stores.
pub struct ConnectionUse {
    held: Arc<Use>,
}

impl ConnectionUse {
    /// Covers a child for which the holder waits. Taking a separate use in
    /// the child could deadlock if install already waits for this use.
    pub fn cover(&self, child: &mut std::process::Command) {
        child.env(VARIABLE, self.held.pid.to_string());
    }
}

/// This process's connection uses, when it takes them. `use_per_connection`
/// sets it once, when the process starts.
static PER_CONNECTION: OnceLock<PerConnection> = OnceLock::new();

/// Gives a lane the install generation of the app build that starts it.
/// A parent covered by another command's use needs no generation to compare.
pub fn set_lane_generation(child: &mut std::process::Command) {
    if let Some(uses) = PER_CONNECTION.get() {
        child.env(LANE_GENERATION, uses.generation.to_string());
    }
}

/// Reads the parent app build's generation at process startup and removes it
/// from the environment before the lane starts any children.
pub fn take_lane_generation() -> Result<Option<u64>> {
    let word = match std::env::var(LANE_GENERATION) {
        Ok(word) => word,
        Err(std::env::VarError::NotPresent) => return Ok(None),
        Err(error) => fail!("Builds could not read {LANE_GENERATION}: {error}"),
    };
    // SAFETY: the command reads the variable before starting any thread.
    unsafe { std::env::remove_var(LANE_GENERATION) };
    let generation = word
        .parse()
        .context(|| format!("Builds could not read the install generation in {LANE_GENERATION}"))?;
    Ok(Some(generation))
}

/// This process's connection uses (`use_per_connection`), None for a process
/// that takes none. The command's start passes it down to what needs it.
pub fn this_process() -> Option<&'static PerConnection> {
    PER_CONNECTION.get()
}

/// Has this process take a use for each store connection it opens.
pub fn use_per_connection(per_connection: PerConnection) {
    if let Err(second) = PER_CONNECTION.set(per_connection) {
        let first = PER_CONNECTION.get().expect("set returned the second");
        panic!(
            "use_per_connection ran twice in this process: for process {}, builds {}, then for process {}, builds {}",
            first.pid, first.what, second.pid, second.what
        );
    }
}

/// The use of the stores that a store connection this process opens takes:
/// None while the process holds a command use, a holder's use covers it,
/// or it takes none (install, the dashboard, tests).
pub fn for_connection() -> Result<Option<ConnectionUse>> {
    match PER_CONNECTION.get() {
        Some(per_connection) => per_connection.take(),
        None => Ok(None),
    }
}

/// Takes a use of the stores that this process holds until it drops the
/// value returned, which a running install waits for, for a command that
/// holds none at start (`PerConnection::hold`). Every builds command the
/// process starts while it holds the use runs under it. None for a process
/// that takes no use per connection: a holder's use covers it, or it runs in
/// a test.
fn hold() -> Result<Option<Holding<'static>>> {
    let Some(per_connection) = PER_CONNECTION.get() else {
        return Ok(None);
    };
    let mut holding = per_connection.hold()?;
    // SAFETY: a landing, the one command that takes this use, runs on one
    // thread, so no other thread reads the environment.
    unsafe { std::env::set_var(VARIABLE, per_connection.pid.to_string()) };
    holding.named = true;
    Ok(Some(holding))
}

/// What `hold_current` found.
pub enum Hold {
    /// The process holds this use until it drops it; None for a process that
    /// takes no use per connection.
    Holds(Option<Holding<'static>>),
    /// An install that closed the gates ran since this process started, so
    /// this program writes a store of another schema. The use has ended: the
    /// caller undoes what it must, then runs the installed program in its
    /// place (`run_installed`).
    InstallRan,
}

/// Takes a use (`hold`), which a running install waits for, for a command
/// that writes the stores after long work from here on, unless an install
/// that closed the gates ran since this process started.
pub fn hold_current() -> Result<Hold> {
    let held = hold()?;
    if install_ran()? {
        drop(held);
        return Ok(Hold::InstallRan);
    }
    Ok(Hold::Holds(held))
}

/// Says <why> and runs the installed program in this one's place
/// (`run_again`), for a command that `hold_current` found an install ran
/// under.
pub fn run_installed(why: &str) -> Fail {
    crate::output::note(why);
    run_again()
}

/// The one path of a write that a command makes to the store at <database>
/// after it started. A store of this program's schema takes <write>. A store
/// that an install moved to another schema while the command ran
/// (<install_ran>) is one this program cannot write, so <hand_off> gives the
/// write to the installed program (`hand_to_installed`), which writes it
/// under the new schema. A store of another schema that no install moved
/// fails when <write> opens it.
pub fn write_after_start(
    database: &Path,
    install_ran: impl FnOnce() -> Result<bool>,
    write: impl FnOnce() -> Result<()>,
    hand_off: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if crate::db::stamp_at(database)? != crate::db::stamp() && install_ran()? {
        return hand_off();
    }
    write()
}

/// Runs the builds that install put on PATH with the subcommand <command>
/// and <arguments>, covered by <using_stores> when the caller holds a use,
/// and fails with <what> when it exits with a status other than 0. A command
/// hands a write to the installed builds this way when an install moved the
/// stores to a schema this program cannot write.
pub fn hand_to_installed(
    places: &Places,
    command: crate::command::Command,
    arguments: &[std::ffi::OsString],
    using_stores: Option<&ConnectionUse>,
    what: &str,
) -> Result<()> {
    let installed = crate::links::path(&places.home, "builds");
    let mut child = std::process::Command::new(&installed);
    child
        .args(command.words()[0])
        .args(arguments)
        .stdin(std::process::Stdio::null());
    if let Some(using_stores) = using_stores {
        using_stores.cover(&mut child);
    }
    let status = child
        .status()
        .context(|| format!("running {}", installed.display()))?;
    if !status.success() {
        fail!("{} could not record {what} ({status})", installed.display());
    }
    Ok(())
}

/// Whether an install that moves a store or the state waits for the app
/// builds of the earlier builds (`wait_for_app_builds`). A lane that holds a step for
/// windows ends when it does (lock.rs `Held::hold_display`): only the person
/// ends that hold, and the install must not wait for the person.
pub fn waits_for_app_builds(places: &Places) -> Result<bool> {
    gate_closed(&Kind::Lane.gate(places))
}

/// The signal an install that moves a store or the state sends each app build that
/// holds a use once it has closed the app builds gate (`wake_app_build`).
/// The app build passes it on to its lanes (app_build.rs `run_lanes`), and a
/// lane that waits for a host's display reads the gate at once (lock.rs
/// `wake_for_install`). Its default action is to do nothing, so a process of
/// an earlier builds, which has no handler for it, goes on as it was.
pub const LANES_WAKE: libc::c_int = libc::SIGURG;

/// Sends <pid>, an app build or `builds lock` that holds a use,
/// `LANES_WAKE`. A process that ended meanwhile needs no wake.
pub fn wake_app_build(pid: i32) {
    if unsafe { libc::kill(pid, LANES_WAKE) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            crate::output::note(format!(
                "could not wake app build process {pid} to read the app builds gate: {error}; a lane of it that waits for a host's display reads the gate at its next reading of the display"
            ));
        }
    }
}

/// The app builds gate, closed by an install that moves a store or the state
/// once no app build of the earlier builds runs or waits
/// (`wait_for_app_builds`): each app build that starts meanwhile waits at the
/// gate, and the install closes the other gates (`Installing::close`) and
/// moves the stores and the state before it opens this one.
pub struct AppBuildsEnded {
    gate: File,
}

/// The app builds gate, closed with no app build to wait for, for a test of
/// an install that moves a store while none runs.
#[cfg(test)]
pub fn no_app_builds(places: &Places) -> AppBuildsEnded {
    wait_for_app_builds(places, &|pid| panic!("app build {pid} runs"), &mut |line| {
        panic!("the install waited: {line}")
    })
    .unwrap()
}

/// Closes the app builds gate, gives <wake> the pid of each app build that
/// holds a use, and waits for every app build's use, telling <say> each one
/// it waits on, with every other gate open: hook runs, reviews, landings and
/// every other command start and run on the earlier builds meanwhile, and
/// only a new app build waits. The caller holds no install lock, so a second
/// install meanwhile records itself as pending and returns
/// (install_pending.rs); one waiter at a time calls this.
pub fn wait_for_app_builds(
    places: &Places,
    wake: &dyn Fn(i32),
    say: &mut dyn FnMut(String),
) -> Result<AppBuildsEnded> {
    let gate = close_gate(places, Kind::Lane)?;
    for pid in held_pids(&Kind::Lane.uses(places))? {
        wake(pid);
    }
    wait_for_uses(places, Kind::Lane, say)?;
    Ok(AppBuildsEnded { gate })
}

/// Whether some process holds the lock of the gate or lock file at <path>
/// exclusively. Asks for a shared lock without waiting and lets it go at
/// once, so it takes no use and holds up no install.
fn gate_closed(path: &Path) -> Result<bool> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => fail!("opening {}: {error}", path.display()),
    };
    Ok(!try_lock(&file, libc::LOCK_SH, path)?)
}

/// Whether an install that closed the gates ran since this process started;
/// false for a process that takes no use per connection.
pub fn install_ran() -> Result<bool> {
    match PER_CONNECTION.get() {
        Some(per_connection) => per_connection.install_ran(),
        None => Ok(false),
    }
}

fn install_lock(places: &Places) -> PathBuf {
    places.install_dir().join("install.lock")
}

fn installers(places: &Places) -> PathBuf {
    places.install_dir().join("installer")
}

fn install_waiters(places: &Places) -> PathBuf {
    places.install_dir().join("install-waiting")
}

/// The install lock, held by one install from before it reads the stores'
/// schemas until its program is on PATH.
pub struct Installing {
    places: Places,
    // Drop the owner record before the lock admits another installer.
    owner: Use,
    lock: File,
}

/// Takes the install lock, waiting while another install holds it, and gives
/// <say> the line that says it waits.
pub fn begin(places: &Places, say: &mut dyn FnMut(String)) -> Result<Installing> {
    let path = install_lock(places);
    let pid = std::process::id();
    let file = open(&path)?;
    let Ok(_was_free) = pass_lock(&file, &path, libc::LOCK_EX, || {
        let waiter = locked_use(install_waiters(places), pid)?;
        say("another builds install runs: waiting for it".to_string());
        Ok(Ok::<_, Infallible>(waiter))
    })?;
    let owner_records = installers(places);
    // Health reads Handoff between taking the lock and registering its owner.
    let owner = locked_use(owner_records.clone(), pid)?;
    remove_ended_uses(&owner_records)?;
    remove_ended_uses(&install_waiters(places))?;
    Ok(Installing {
        places: places.clone(),
        owner,
        lock: file,
    })
}

impl Installing {
    /// Removes the file of each use whose process ended without removing it,
    /// with both gates open: for an install that waits for no use.
    pub fn remove_ended_uses(&self) -> Result<()> {
        for kind in [Kind::Lane, Kind::Command, Kind::State, Kind::Connection] {
            remove_ended_uses(&kind.uses(&self.places))?;
            remove_ended_uses(&kind.waiters(&self.places))?;
        }
        Ok(())
    }

    /// With <app_builds>, the app builds gate that the install closed once no
    /// app build of the earlier builds was left (`wait_for_app_builds`),
    /// closes the commands gate and waits for every command use, then, when
    /// <changes_format>, closes the state gate and waits for every state use,
    /// then closes the connections gate and waits for every connection use,
    /// telling <say> each use it waits on; then counts one more install. The
    /// state uses come before the connection uses because a command that
    /// holds a state use opens connections while it runs.
    pub fn close(
        self,
        app_builds: AppBuildsEnded,
        changes_format: bool,
        say: &mut dyn FnMut(String),
    ) -> Result<Closed> {
        let mut gates = vec![app_builds.gate];
        gates.push(close_gate(&self.places, Kind::Command)?);
        wait_for_uses(&self.places, Kind::Command, say)?;
        if changes_format {
            gates.push(close_gate(&self.places, Kind::State)?);
            wait_for_uses(&self.places, Kind::State, say)?;
        }
        gates.push(close_gate(&self.places, Kind::Connection)?);
        wait_for_uses(&self.places, Kind::Connection, say)?;
        advance_generation(&self.places)?;
        Ok(Closed {
            _gates: gates,
            _owner: self.owner,
            _install: self.lock,
        })
    }
}

/// The closed gates and the install lock: no use starts and no other install
/// begins until install drops this value, which releases their locks.
pub struct Closed {
    _gates: Vec<File>,
    _owner: Use,
    _install: File,
}

/// Closes <kind>'s gate. The install lock keeps every other install out of
/// each gate but the app builds gate, and one waiter at a time closes that
/// one (`wait_for_app_builds`), so only a command that passes the gate holds
/// a lock on it: a shared lock,
/// held while the command takes its use. A child process that another thread
/// of the command starts holds the same lock until the child calls exec,
/// which closes the gate's file in the child.
fn close_gate(places: &Places, kind: Kind) -> Result<File> {
    let path = kind.gate(places);
    let gate = open(&path)?;
    lock(&gate, libc::LOCK_EX, &path)?;
    Ok(gate)
}

/// The use files of <kind>, each open, in the order of their names. The list
/// skips a file that its use removed after the listing.
fn use_files(dir: &Path) -> Result<Vec<(File, PathBuf)>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", dir.display()),
    };
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", dir.display()))?;
        paths.push(entry.path());
    }
    paths.sort();
    let mut files = Vec::new();
    for path in paths {
        match OpenOptions::new().read(true).open(&path) {
            Ok(file) => files.push((file, path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => fail!("opening {}: {error}", path.display()),
        }
    }
    Ok(files)
}

/// Waits until every use of <kind> ends, telling <say> each use it waits
/// on, and removes the file of each use whose process ended without
/// removing it.
fn wait_for_uses(places: &Places, kind: Kind, say: &mut dyn FnMut(String)) -> Result<()> {
    for (mut file, path) in use_files(&kind.uses(places))? {
        if !try_lock(&file, libc::LOCK_EX, &path)? {
            let mut text = String::new();
            file.read_to_string(&mut text)
                .context(|| format!("reading which process holds {}", path.display()))?;
            say(format!("waiting for {}", text.trim()));
            lock(&file, libc::LOCK_EX, &path)?;
        }
        remove_use_file(&file, &path)?;
    }
    Ok(())
}

/// Each use of <kind> that holds its lock, read by asking for a shared lock
/// without waiting and letting it go at once.
fn held_pids(dir: &Path) -> Result<Vec<i32>> {
    let mut held = Vec::new();
    for (file, path) in use_files(dir)? {
        if try_lock(&file, libc::LOCK_SH, &path)? {
            continue;
        }
        let pid = crate::checkout::file_name(&path)
            .parse()
            .context(|| format!("reading the process ID from {}", path.display()))?;
        held.push(pid);
    }
    Ok(held)
}

/// Removes the file of each use of <kind> whose lock is free: its process
/// ended without removing it, so nothing reads the file. Leaves the file of
/// each use that holds its lock.
fn remove_ended_uses(dir: &Path) -> Result<()> {
    for (file, path) in use_files(dir)? {
        if try_lock(&file, libc::LOCK_EX, &path)? {
            remove_use_file(&file, &path)?;
        }
    }
    Ok(())
}

/// Processes on either side of an install's closed gates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub installer: i32,
    pub held: Vec<i32>,
    pub blocked: Vec<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallRead {
    Idle,
    Handoff,
    Active(Waiting),
    /// The waiter of a pending install (install_pending.rs) closed the app
    /// builds gate and waits for the app builds of the earlier builds,
    /// holding no install lock.
    Pending(Waiting),
}

/// Reads the install that holds the lock, or the waiter of a pending install
/// that closed the app builds gate, and the processes that wait on either
/// side of it, without waiting on a lock.
pub fn waiting(places: &Places) -> Result<InstallRead> {
    if !gate_closed(&install_lock(places))? {
        if gate_closed(&Kind::Lane.gate(places))?
            && let Some(waiter) = crate::install_pending::waiter(places)?
        {
            return Ok(InstallRead::Pending(Waiting {
                installer: waiter,
                held: held_pids(&Kind::Lane.uses(places))?,
                blocked: held_pids(&Kind::Lane.waiters(places))?,
            }));
        }
        return Ok(InstallRead::Idle);
    }
    let owner_records = installers(places);
    let installer = match held_pids(&owner_records)?.as_slice() {
        [pid] => *pid,
        // Install is taking or releasing the lock.
        [] => return Ok(InstallRead::Handoff),
        pids => fail!("health found these processes holding the install lock: {pids:?}"),
    };
    let lanes_closed = gate_closed(&Kind::Lane.gate(places))?;
    let commands_closed = gate_closed(&Kind::Command.gate(places))?;
    let state_closed = gate_closed(&Kind::State.gate(places))?;
    let connections_closed = gate_closed(&Kind::Connection.gate(places))?;
    let mut held = Vec::new();
    let mut blocked = held_pids(&install_waiters(places))?;
    for (kind, closed) in [
        (Kind::Lane, lanes_closed),
        (Kind::Command, commands_closed),
        (Kind::State, state_closed),
        (Kind::Connection, connections_closed),
    ] {
        if closed {
            held.extend(held_pids(&kind.uses(places))?);
            blocked.extend(held_pids(&kind.waiters(places))?);
        }
    }
    if held_pids(&owner_records)? != [installer] {
        return Ok(InstallRead::Handoff);
    }
    Ok(InstallRead::Active(Waiting {
        installer,
        held,
        blocked,
    }))
}

/// How a command uses the stores (install_gate.rs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stores {
    /// It takes no use of the stores: install, which migrates them, and the
    /// commands that read none.
    Storeless,
    /// It takes a use for each store connection it opens.
    PerConnection,
    /// It holds one use from its start to its end: it writes a store after
    /// long work, with what it measured since it started.
    ForLife,
}

impl crate::command::Command {
    /// Whether the command reads the stored state (`FORMAT`) that builds
    /// processes write for each other: the core ledger and the hosts file, the
    /// `.run` and lock files of the app lanes. It holds a state use for its
    /// life. A diagnostic that reads it (`health`, `status`, `du`) holds
    /// none, so it can show what an install waits for, and fails on a state
    /// of another format (`require_this_format`). An app build reads it too,
    /// though its command does not say so, and holds an app build's use in
    /// place of a state use (main.rs `enter_stores`), as does `builds lock`;
    /// an app build's lanes run under its use.
    pub fn reads_state(self) -> bool {
        use crate::command::Command::*;
        use crate::command::*;
        // `host setup-here` is how a host moves to the format: it stamps the
        // format before it reads any state. `host memory-here` reads the
        // host's memory and processes, none of the state.
        if matches!(self, Host(host::SetupHere | host::MemoryHere)) {
            return false;
        }
        matches!(
            self,
            Cargo
                | Lake
                | Lock
                | Pause
                | Resume
                | BuildApp
                | Queue
                | Takeover
                | Setup
                | New
                | Retire
                | Release
                | Discard
                | Prune
                | Cleanup
                | AppClone
                | AppCheckout(_)
                | Host(_)
                | Remote(remote::Run | remote::Step)
                | Replay
        )
    }

    /// How the command uses the stores.
    pub fn stores(self) -> Stores {
        use crate::command::Command::*;
        use crate::command::*;
        match self {
            Help
            | Brief
            | Version
            | Install
            | Programs
            | Simulator
            | SccacheTmpdir
            | Toolchain
            | Agent(agent::Start)
            | Host(host::SetupHere | host::MemoryHere)
            | Dashboard(dashboard::Serve | dashboard::Stage)
            | Shots(shots::Checker)
            | Web(web::Picture) => Stores::Storeless,
            // A hook run records its run once its checks end (hook_stats.rs).
            // A review records what the reviewers answered once they answer
            // (review/mod.rs).
            Checks(checks::Run)
            | Review(review::Run | review::Copy | review::Replay | review::Audit) => {
                Stores::ForLife
            }
            Ack
            | RulesOnEdit
            | Setup
            | Lake
            | Tool
            | New
            | Claim
            | Note
            | Release
            | Retire
            | Discard
            | Main(main_sync::Sync)
            | Cargo
            | AppBuild(
                app_build::Build
                | app_build::LandingCoverage
                | app_build::DropShots
                | app_build::RecordHanded,
            )
            | BuildApp
            | Lock
            | Pause
            | Resume
            | Queue
            | Takeover
            | AppClone
            | Prune
            | Cleanup
            | Du
            | Status
            | Health
            | InstallHook
            | Waits
            | Replay
            | Land
            | Next
            | Agent(agent::Run | agent::Resume | agent::List | agent::Show | agent::Record)
            | Shots(
                shots::Findings
                | shots::WarningCall
                | shots::WarningCalls
                | shots::Picture
                | shots::CheckProgram,
            )
            | AppCheckout(app_checkout::Add | app_checkout::Remove | app_checkout::Reset)
            | Host(
                host::Add
                | host::Setup
                | host::List
                | host::Cache
                | host::Remove
                | host::ClearXcode
                | host::Simulators
                | host::AlertsEnd,
            )
            | Remote(remote::Run | remote::Step)
            | Units(units::GitCheckouts)
            | Checks(
                checks::Whole | checks::Stats | checks::List | checks::Tests | checks::Changelog,
            )
            | Review(
                review::Settle
                | review::Wait
                | review::Dispute
                | review::Keep
                | review::Show
                | review::Key
                | review::CheckLanding
                | review::Landed
                | review::Groups
                | review::Misses
                | review::Rates
                | review::Scores
                | review::CasePropose
                | review::CaseAdd,
            )
            | Judge(judge::Listen)
            | Coordinator(coordinator::Listen)
            | Question(
                question::Ask
                | question::Answer
                | question::Settle
                | question::Done
                | question::Drop
                | question::Place
                | question::Edit
                | question::Show
                | question::List,
            )
            | Item(
                item::Add
                | item::Edit
                | item::Note
                | item::Changes
                | item::Wait
                | item::Backlog
                | item::Start
                | item::Take
                | item::CheckBrief
                | item::Handoff
                | item::Stop
                | item::Finished
                | item::Drop
                | item::Place
                | item::CheckLanding
                | item::Landed
                | item::Show
                | item::List
                | item::Times,
            )
            | Area(area::Add | area::Rename | area::Move | area::Remove)
            | Decision(
                decision::Add | decision::Edit | decision::Find | decision::Show | decision::List,
            )
            | Design(
                design::Render
                | design::TokensCss
                | design::PublishFind
                | design::PublishFiles
                | design::PublishLast
                | design::Listen
                | design::PublishTake
                | design::PublishDone
                | design::PublishFailed,
            )
            | Lists(
                lists::Init | lists::DesignGlobs | lists::AddRepo | lists::Show | lists::ProjectOf,
            ) => Stores::PerConnection,
        }
    }
}

#[cfg(test)]
#[path = "install_gate_tests.rs"]
mod tests;
