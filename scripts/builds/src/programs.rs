//! The folders of builds' versions, `~/.local/lib/builds/<version>/`, named by
//! `builds version`'s hash, which covers the shots checker's sources too
//! (build.rs). App builds ran from the folder of the version they started
//! with, so an install never replaced the program under a running build; the
//! installed builds pins its own folder (`pin_this`), and the pending install's
//! waiter runs the program there.
//!
//! `builds install` removes each other version's folder here that no build
//! holds, then has each host remove each version's folder there that it does
//! not name: it names the folders left here, which a build here holds or
//! the installed builds is, so no host loses a folder a build here still
//! runs steps from.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::path::{Path, PathBuf};

use crate::fail;
use crate::fail::{Context, Result};
use crate::flock::{lock, names, open_creating, try_lock};

/// The folder of the versions' folders, relative to the home folder.
pub const FOLDER: &str = ".local/lib/builds";

/// The file in a version's folder that each build using it holds a shared
/// lock on.
pub const IN_USE: &str = ".in-use";

/// The folder of the versions' folders in <home>.
pub fn root(home: &Path) -> PathBuf {
    home.join(FOLDER)
}

/// The folder of <version>'s builds in <home>.
pub fn folder(home: &Path, version: &str) -> PathBuf {
    root(home).join(version)
}

/// <path>, a PATH, with <folder> first.
pub fn path_with_first(folder: &Path, path: Option<&OsStr>) -> OsString {
    let mut joined = OsString::from(folder);
    if let Some(rest) = path.filter(|rest| !rest.is_empty()) {
        joined.push(":");
        joined.push(rest);
    }
    joined
}

/// A version's folder that this process holds.
pub struct Pinned {
    version: String,
    dir: PathBuf,
    in_use: File,
}

impl Pinned {
    /// The version, as `builds version` says it after `builds `.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// <path>, a PATH, with the folder first.
    pub fn path(&self, path: Option<&OsStr>) -> OsString {
        path_with_first(&self.dir, path)
    }

    /// The lock's file, set to stay open across exec, and <path> with the
    /// folder first, for a program that runs in this one's place.
    pub fn for_exec(self, path: Option<&OsStr>) -> Result<(File, OsString)> {
        use std::os::fd::AsRawFd;
        let joined = self.path(path);
        let fd = self.in_use.as_raw_fd();
        if let Err(error) = crate::flock::inherit(fd) {
            fail!(
                "keeping {} open for the command: {error}",
                self.dir.join(IN_USE).display()
            );
        }
        Ok((self.in_use, joined))
    }
}

/// What `pin` found.
pub enum Pin {
    Pinned(Pinned),
    /// The program this build started from says another version: an
    /// install replaced it after this build started. Why, for the caller,
    /// which runs the installed builds in its place.
    Replaced(String),
}

/// What <program> says when it is run with `version`; fails when it cannot
/// run or exits with an error.
pub(crate) fn says(program: &Path) -> Result<String> {
    let ran = std::process::Command::new(program)
        .arg("version")
        .stdin(std::process::Stdio::null())
        .output()
        .context(|| format!("running {} version", program.display()))?;
    if !ran.status.success() {
        fail!(
            "{} version failed ({}): {}",
            program.display(),
            ran.status,
            String::from_utf8_lossy(&ran.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&ran.stdout).trim().to_string())
}

/// Holds the folder of <version> in <home>, and copies <builds>, the builds
/// this build started from, into it first when the folder lacks it. Returns
/// `Replaced`, and copies nothing, when <builds> says another version than
/// `builds <version>`.
pub fn pin(home: &Path, builds: &Path, version: &str) -> Result<Pin> {
    let dir = folder(home, version);
    let in_use_path = dir.join(IN_USE);
    let in_use = loop {
        std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
        let file = match open_creating(&in_use_path) {
            Ok(file) => file,
            // An install removed the folder after this build made it.
            Err(_) if !dir.is_dir() => continue,
            Err(error) => return Err(error),
        };
        lock(&file, libc::LOCK_SH, &in_use_path)?;
        if names(&file, &in_use_path)? {
            break file;
        }
    };
    let into = dir.join("builds");
    if !into.is_file() {
        let wanted = format!("builds {version}");
        let staged = dir.join(format!(".builds.{}", crate::text::staged_suffix()));
        std::fs::copy(builds, &staged)
            .context(|| format!("copying {} to {}", builds.display(), staged.display()))?;
        let said = match says(&staged) {
            Ok(said) if said == wanted => None,
            Ok(said) => Some(Ok(said)),
            Err(error) => Some(Err(error)),
        };
        if let Some(said) = said {
            let removed =
                std::fs::remove_file(&staged).context(|| format!("removing {}", staged.display()));
            let said = crate::fail::with_cleanup(said, removed)?;
            return Ok(Pin::Replaced(format!(
                "{} says {said:?}, not {wanted:?}: builds install replaced it after this build started",
                builds.display()
            )));
        }
        std::fs::rename(&staged, &into)
            .context(|| format!("moving {} to {}", staged.display(), into.display()))?;
    }
    Ok(Pin::Pinned(Pinned {
        version: version.to_string(),
        dir,
        in_use,
    }))
}

/// `pin` with this program, of this program's version.
pub fn pin_this(home: &Path) -> Result<Pin> {
    pin(home, &crate::this_program()?, env!("BUILDS_SOURCE"))
}

/// The versions whose folders <home> holds, in the order of their names.
pub fn versions(home: &Path) -> Result<Vec<String>> {
    let root = root(home);
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", root.display()),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", root.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.path().is_dir() && !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Removes each version's folder in <home> that <keep> does not name and
/// that no build holds; returns the versions it removed, in the order of
/// their names.
pub fn remove_unused(home: &Path, keep: &[&str]) -> Result<Vec<String>> {
    let mut removed = Vec::new();
    for name in versions(home)? {
        if keep.contains(&name.as_str()) {
            continue;
        }
        let dir = folder(home, &name);
        let in_use = dir.join(IN_USE);
        // Held while the folder goes: a build that opened the file waits,
        // then finds that the path names no file and makes the folder again.
        let _alone = match File::open(&in_use) {
            Ok(file) => {
                if !try_lock(&file, libc::LOCK_EX, &in_use)? {
                    continue;
                }
                Some(file)
            }
            // A build that made the folder and not yet the file finds the
            // folder gone when it opens the file, and makes it again.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => fail!("opening {}: {error}", in_use.display()),
        };
        std::fs::remove_dir_all(&dir).context(|| format!("removing {}", dir.display()))?;
        removed.push(name);
    }
    Ok(removed)
}

/// `remove_unused` keeping this program's version and <also>, saying each
/// version it removed: `builds install` here, with nothing in <also>, and
/// `builds host setup-here` on each host, with the versions left on the Mac
/// that installs it.
pub fn remove_others(home: &Path, also: &[String]) -> Result<()> {
    let mut keep = vec![env!("BUILDS_SOURCE")];
    keep.extend(also.iter().map(String::as_str));
    for version in remove_unused(home, &keep)? {
        crate::output::note(format!(
            "removed {}, which no app build uses",
            folder(home, &version).display()
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "programs_tests.rs"]
mod tests;
