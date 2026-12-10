//! The program each builds service runs under the service manager: the token
//! pool (token_pool_service.rs), the cleanup (cleanup_service.rs) and
//! NativeLink (nativelink_service.rs).
//!
//! launchd keeps a code requirement for each job's program, which goes stale
//! when the file at the program's path is replaced: the job then fails to
//! start (exit 78, "Unable to get updated LWCR") until launchd loads it
//! again. So a service never runs `~/.local/bin/builds`, which `builds
//! install` replaces at every install. It runs a copy of builds in a folder
//! named for what the service runs,
//! `~/.local/lib/builds-services/<service>/<key>/builds`: the pool's code
//! (token_pool.rs `CODE`) for the pool, builds' version (`builds version`)
//! for the cleanup. Install writes each copy once, by a rename, and never
//! writes over it, so the requirement launchd keeps always matches the file.
//! The job's file names the copy's path, so the file's text changes exactly
//! when the key does, and install loads the job again exactly then.
//!
//! NativeLink's folder holds a program that is not builds, with the scripts
//! that run it (`Held::put_folder`), and its key names all of them.
//!
//! Each install of a service holds the service's lock from the copy to the
//! removal of every other key's folder (`Held`), so two installs at once
//! never remove the folder the other one loads.

use std::fs::File;
use std::path::{Path, PathBuf};

use crate::fail;
use crate::fail::{Context, Result};

/// The folder of the services' folders, relative to the home folder.
pub const FOLDER: &str = ".local/lib/builds-services";

/// The folder of <service>'s programs in <home>.
fn service_dir(home: &Path, service: &str) -> PathBuf {
    home.join(FOLDER).join(service)
}

/// The program of <service> for <key> in <home>.
pub fn path(home: &Path, service: &str, key: &str) -> PathBuf {
    folder(home, service, key).join("builds")
}

/// The folder of <service>'s programs for <key> in <home>.
pub fn folder(home: &Path, service: &str, key: &str) -> PathBuf {
    service_dir(home, service).join(key)
}

/// The folder of <service>'s programs' folders in <home>.
pub fn programs_dir(home: &Path, service: &str) -> PathBuf {
    service_dir(home, service)
}

/// The lock of one service's programs, which an install holds while it puts
/// the program in place, loads the job and removes the others.
pub struct Held {
    home: PathBuf,
    service: String,
    _lock: File,
}

/// Takes the lock of <service>'s programs in <home>, waiting while another
/// install holds it.
pub fn hold(home: &Path, service: &str) -> Result<Held> {
    let dir = service_dir(home, service);
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    let lock = crate::flock::lock_creating(&dir.join(".lock"), libc::LOCK_EX)?;
    Ok(Held {
        home: home.to_path_buf(),
        service: service.to_string(),
        _lock: lock,
    })
}

impl Held {
    /// The program for <key>: copies <program>, which must say `builds
    /// <version>` to `version`, to its path when nothing is there, and
    /// leaves a program that is there as it is.
    pub fn put(&self, key: &str, program: &Path, version: &str) -> Result<PathBuf> {
        let into = path(&self.home, &self.service, key);
        if into.is_file() {
            return Ok(into);
        }
        let folder = into.parent().expect("a program has a folder");
        std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
        let staged = folder.join(format!(".builds.{}", crate::text::staged_suffix()));
        std::fs::copy(program, &staged)
            .context(|| format!("copying {} to {}", program.display(), staged.display()))?;
        let wanted = format!("builds {version}");
        let said = crate::programs::says(&staged);
        if !matches!(&said, Ok(said) if *said == wanted) {
            let removed =
                std::fs::remove_file(&staged).context(|| format!("removing {}", staged.display()));
            let said = crate::fail::with_cleanup(said, removed)?;
            fail!(
                "{} says {said:?}, not {wanted:?}: it was replaced after this builds started",
                program.display()
            );
        }
        std::fs::rename(&staged, &into)
            .context(|| format!("moving {} to {}", staged.display(), into.display()))?;
        Ok(into)
    }

    /// The folder for <key>: when nothing is there, has <fill> write the
    /// folder's files into a staged folder and renames it into place; leaves
    /// a folder that is there as it is.
    pub fn put_folder(&self, key: &str, fill: impl FnOnce(&Path) -> Result<()>) -> Result<PathBuf> {
        let into = folder(&self.home, &self.service, key);
        if into.is_dir() {
            return Ok(into);
        }
        let dir = service_dir(&self.home, &self.service);
        let staged = dir.join(format!(".{key}.{}", crate::text::staged_suffix()));
        std::fs::create_dir_all(&staged).context(|| format!("creating {}", staged.display()))?;
        if let Err(error) = fill(&staged) {
            let removed = std::fs::remove_dir_all(&staged)
                .context(|| format!("removing {}", staged.display()));
            return crate::fail::with_cleanup(Err(error), removed);
        }
        std::fs::rename(&staged, &into)
            .context(|| format!("moving {} to {}", staged.display(), into.display()))?;
        Ok(into)
    }

    /// Removes the folder of each key but those in <keep>: the key the job
    /// files name once the jobs of it are loaded, and any folder a running
    /// process still runs from. A link among the folders, such as
    /// NativeLink's `current`, stays.
    pub fn remove_others(&self, keep: &[&str]) -> Result<()> {
        let dir = service_dir(&self.home, &self.service);
        let entries = std::fs::read_dir(&dir).context(|| format!("listing {}", dir.display()))?;
        for entry in entries {
            let entry = entry.context(|| format!("listing {}", dir.display()))?;
            let name = entry.file_name();
            let is_folder = entry
                .file_type()
                .context(|| format!("reading {}", entry.path().display()))?
                .is_dir();
            if keep.iter().any(|key| name == *key)
                || name.to_string_lossy().starts_with('.')
                || !is_folder
            {
                continue;
            }
            let old = entry.path();
            std::fs::remove_dir_all(&old).context(|| format!("removing {}", old.display()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "service_program_tests.rs"]
mod tests;
