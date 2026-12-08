//! An install that moves a store to another schema (migrate.rs) or changes
//! the format of the stored state (install_gate.rs `FORMAT`), pending until
//! no app build of the earlier builds runs or waits.
//!
//! `builds install` of a program whose schemas or format differ from the
//! stored ones moves nothing and returns at once: every command goes on with the earlier
//! builds on PATH, and every app build that started on it, running or
//! queued, ends on it. The install copies its program into its version's
//! folder (programs.rs), records the version in the install folder's
//! `pending-install` under the install lock (`record`), and starts a waiter:
//! that version's `builds install --after-app-builds`, in a process group of
//! its own, which outlives the landing that ran the install, holds the
//! version's folder for its life, and writes what it says to
//! `pending-install.log` in the install folder (`start_waiter`).
//!
//! One waiter runs at a time: it holds the lock of `pending-install.waiter`,
//! and the waiters of later installs wait for it in turn (`take_waiter`).
//! The waiter that holds it closes the app builds gate, so that a new app
//! build waits, and waits for every app build (install_gate.rs
//! `wait_for_app_builds`). Then it takes the install lock and reads the
//! record: when it names this version, the waiter runs the install, which
//! clears the record; otherwise it ends, since the record names a later
//! install, whose waiter waits for the lock, or none, when an install that
//! kept the schemas and format put its own program on PATH meanwhile. Every install that
//! puts a program on PATH clears the record.

use std::path::PathBuf;

use crate::fail::{Context, Result};
use crate::places::Places;

fn record_file(places: &Places) -> PathBuf {
    places.install_dir().join("pending-install")
}

fn waiter_lock(places: &Places) -> PathBuf {
    places.install_dir().join("pending-install.waiter")
}

/// The file the waiter writes what it says to.
pub fn log_file(places: &Places) -> PathBuf {
    places.install_dir().join("pending-install.log")
}

/// The version the record names, None when no install is pending.
pub fn pending(places: &Places) -> Result<Option<String>> {
    let path = record_file(places);
    match read_text(&path)? {
        Some(version) if version.is_empty() => {
            crate::fail!("{} names no version", path.display())
        }
        read => Ok(read),
    }
}

/// The trimmed text of <path>, None when it does not exist.
fn read_text(path: &std::path::Path) -> Result<Option<String>> {
    let read = crate::whole_file::read_if_present(path, |path| std::fs::read_to_string(path))?;
    Ok(read.map(|text| text.trim().to_string()))
}

/// The variable that names the descriptor of the waiter's hold of its
/// version's folder (`start_waiter`).
const FOLDER_HOLD: &str = "BUILDS_PENDING_INSTALL_FOLDER_HOLD";

/// The waiter's hold of its version's folder, which `start_waiter` passed
/// on, set to close on exec so that no process the waiter starts, such as a
/// dashboard that the install restarts, keeps the folder.
pub fn adopt_folder_hold() -> Result<std::fs::File> {
    let Some(value) = std::env::var_os(FOLDER_HOLD) else {
        crate::fail!("{FOLDER_HOLD} is unset: only `builds install` starts its waiter");
    };
    match value.to_str().and_then(|text| text.parse().ok()) {
        Some(fd) => crate::flock::adopt(fd),
        None => crate::fail!("{FOLDER_HOLD} names no descriptor: {value:?}"),
    }
}

/// Records <version> as the pending install. The caller holds the install
/// lock (install_gate.rs `begin`).
pub fn record(places: &Places, version: &str) -> Result<()> {
    crate::whole_file::write(&record_file(places), format!("{version}\n"))
}

/// Clears the record and the failure of a waiter, for an install that puts
/// its program on PATH. The caller holds the install lock.
pub fn clear(places: &Places) -> Result<()> {
    crate::whole_file::remove_if_present(&record_file(places))?;
    crate::whole_file::remove_if_present(&failure_file(places)).map(drop)
}

fn failure_file(places: &Places) -> PathBuf {
    places.install_dir().join("pending-install.failed")
}

/// How a waiter failed, which `builds land` says, since no caller waits for
/// the waiter.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// It failed before it put its program on PATH, so the earlier builds
    /// stays there, with why.
    EarlierOnPath(String),
    /// It put its program on PATH, then failed at the rest of the install
    /// (install.rs `install_the_rest`), with why.
    AfterPath(String),
}

impl Failure {
    /// The word of the record's first line.
    fn word(&self) -> &'static str {
        match self {
            Failure::EarlierOnPath(_) => "earlier-on-path",
            Failure::AfterPath(_) => "after-path",
        }
    }

    pub fn why(&self) -> &str {
        match self {
            Failure::EarlierOnPath(why) | Failure::AfterPath(why) => why,
        }
    }
}

/// Records how the waiter failed, for `builds land` to say (`failure`),
/// until an install that puts its program on PATH clears it.
pub fn record_failure(places: &Places, failure: &Failure) -> Result<()> {
    let text = format!("{}\n{}\n", failure.word(), failure.why());
    crate::whole_file::write(&failure_file(places), text)
}

/// How the last waiter failed, when no install has put its program on PATH
/// since.
pub fn failure(places: &Places) -> Result<Option<Failure>> {
    let path = failure_file(places);
    let Some(text) = read_text(&path)? else {
        return Ok(None);
    };
    let (word, why) = text.split_once('\n').unwrap_or((&text, ""));
    let why = why.to_string();
    Ok(Some(match word {
        "earlier-on-path" => Failure::EarlierOnPath(why),
        "after-path" => Failure::AfterPath(why),
        _ => crate::fail!("{} names no kind of failure: {text:?}", path.display()),
    }))
}

/// The waiter's hold of the waiter lock, waiting while another waiter holds
/// it. The lock's file names the holder's process, for `waiter`.
pub fn take_waiter(places: &Places) -> Result<std::fs::File> {
    use std::io::Write;
    let path = waiter_lock(places);
    let mut file = crate::flock::open_creating(&path)?;
    if !crate::flock::try_lock(&file, libc::LOCK_EX, &path)? {
        crate::output::note("the waiter of an earlier pending builds install runs: waiting for it");
        crate::flock::lock(&file, libc::LOCK_EX, &path)?;
    }
    file.set_len(0)
        .and_then(|()| write!(file, "{}", std::process::id()))
        .context(|| format!("writing {}", path.display()))?;
    Ok(file)
}

/// The process of the waiter that holds the waiter lock, None when no
/// waiter holds it.
pub fn waiter(places: &Places) -> Result<Option<i32>> {
    let path = waiter_lock(places);
    if !crate::flock::is_held(&path)? {
        return Ok(None);
    }
    let Some(text) = read_text(&path)? else {
        return Ok(None);
    };
    match text.parse() {
        Ok(pid) => Ok(Some(pid)),
        Err(_) => crate::fail!("{} holds {text:?}, not a process", path.display()),
    }
}

/// Starts the waiter of <version>, the pending install, in a process group
/// of its own with no input, writing to `log_file`. The waiter holds the
/// version's folder for its life through <folder_hold>, the descriptor of a
/// shared lock on the folder's `.in-use`, which it inherits and adopts
/// (`adopt_folder_hold`).
pub fn start_waiter(places: &Places, version: &str, folder_hold: std::fs::File) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let program = crate::programs::folder(&places.home, version).join("builds");
    let log = log_file(places);
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .context(|| format!("opening {}", log.display()))?;
    let err = out
        .try_clone()
        .context(|| format!("opening {}", log.display()))?;
    // `Pinned::for_exec` made the descriptor stay open across exec.
    let fd = std::os::fd::AsRawFd::as_raw_fd(&folder_hold);
    std::process::Command::new(&program)
        .args(["install", "--after-app-builds"])
        .env(FOLDER_HOLD, fd.to_string())
        .env_remove(crate::install_gate::VARIABLE)
        .env_remove(crate::install_gate::STATE_VARIABLE)
        .stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0)
        .spawn()
        .context(|| format!("starting {} install --after-app-builds", program.display()))?;
    crate::output::note(format!(
        "builds install of version {version} moves the stores and the stored state to its schemas and format once no app build of the earlier builds runs or waits; until then every command runs the earlier builds, and a new app build waits for the move. {} says how the wait goes",
        log.display()
    ));
    Ok(())
}
