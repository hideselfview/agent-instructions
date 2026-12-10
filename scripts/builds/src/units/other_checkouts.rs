//! Build script runs that a build folder holds from another checkout.
//!
//! A build script prints `cargo:` lines that cargo hands to every later
//! compile: `rustc-link-search`, `rustc-link-arg`, `rustc-env`. A script that
//! reads a path from its environment, as ffmpeg-sys-next reads FFMPEG_DIR,
//! prints that path, and cargo's record of the run does not name the
//! environment variable, so a folder cloned from another checkout still holds
//! that checkout's path in its printed lines and cargo calls the run up to
//! date. The folder's links then search the other checkout's folders, and fail
//! once that checkout is removed (and read another checkout's files until
//! then). A clone deletes each run whose lines name another checkout, so cargo runs
//! the script again where it now builds.
//!
//! A run's own OUT_DIR is the exception: a script that builds a C library
//! (aws-lc-sys, libsqlite3-sys) prints a `rustc-link-search` line into its
//! OUT_DIR, which in a clone is under the source checkout's folders. Cargo
//! records that OUT_DIR in the run's `root-output` file, and when it reads
//! the run's lines again it replaces it with the run's OUT_DIR where the
//! folder now is, so those lines name the clone without a new run.

use std::path::{Path, PathBuf};

use super::unit::{Unit, units_in};
use super::{profile_dirs, remove};
use crate::checkout::{Checkout, file_name, worktrees_folder};
use crate::fail::{Context, Result};
use crate::flock::lock_creating;
use crate::places::Places;

/// The paths of a repo's checkouts other than one of them: any folder below
/// the repo's worktrees folder or the repo's build roots but the checkout's
/// own, and the main checkout's own folder. A removed checkout's paths are
/// named the same way as a live one's.
pub struct OtherCheckouts {
    /// The folder holding the repo's worktrees, and the name of the
    /// checkout's own folder there (None for a checkout outside it).
    worktrees: Option<(PathBuf, Option<String>)>,
    /// The folder holding the repo's build roots, and the checkout's own.
    builds: (PathBuf, String),
    /// The main checkout's folder, unless it holds the checkout.
    main: Option<PathBuf>,
}

impl OtherCheckouts {
    pub fn of(places: &Places, checkout: &Checkout) -> OtherCheckouts {
        OtherCheckouts {
            worktrees: worktrees_folder(&checkout.main).map(|folder| {
                let own = (checkout.top.parent() == Some(folder.as_path()))
                    .then(|| file_name(&checkout.top));
                (folder, own)
            }),
            builds: (places.root.join(checkout.repo()), checkout.name()),
            main: (!checkout.top.starts_with(&checkout.main)).then(|| checkout.main.clone()),
        }
    }

    /// Deletes the fingerprint of each build script run in <folder>'s
    /// profiles whose `cargo:` lines name another checkout, while holding
    /// each profile's cargo lock, as a build does, so no cargo build of the
    /// folder reads a run as it goes.
    pub fn forget_runs_in(&self, folder: &Path) -> Result<()> {
        for profile in profile_dirs(folder)? {
            let _lock = lock_creating(&profile.join(".cargo-lock"), libc::LOCK_EX)?;
            for unit in units_in(&profile)?.list {
                if let Some(fingerprint) = &unit.fingerprint
                    && self.printed_by(&unit)?
                {
                    remove(fingerprint)?;
                }
            }
        }
        Ok(())
    }

    /// Do <unit>'s `cargo:` lines name another checkout anywhere but in the
    /// run's own OUT_DIR, which cargo replaces with the new one?
    fn printed_by(&self, unit: &Unit) -> Result<bool> {
        let (Some(printed), Some(root_output)) = (unit.printed(), unit.root_output()) else {
            return Ok(false);
        };
        let Some(bytes) = read_if_present(&printed)? else {
            return Ok(false);
        };
        let own_out_dir = read_if_present(&root_output)?.filter(|dir| !dir.is_empty());
        Ok(bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| line.starts_with(b"cargo:"))
            .any(|line| match &own_out_dir {
                Some(dir) => self.named_by(&without(line, dir)),
                None => self.named_by(line),
            }))
    }

    fn named_by(&self, line: &[u8]) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let inside = |folder: &Path, own: Option<&str>| {
            let mut prefix = folder.as_os_str().as_bytes().to_vec();
            prefix.push(b'/');
            line.windows(prefix.len())
                .enumerate()
                .filter(|(_, window)| *window == prefix.as_slice())
                .any(|(at, _)| {
                    let name = &line[at + prefix.len()..];
                    let name = &name[..name.iter().take_while(|b| continues_name(**b)).count()];
                    !name.is_empty() && Some(name) != own.map(str::as_bytes)
                })
        };
        self.worktrees
            .as_ref()
            .is_some_and(|(folder, own)| inside(folder, own.as_deref()))
            || inside(&self.builds.0, Some(&self.builds.1))
            || self.main.as_ref().is_some_and(|main| {
                let main = main.as_os_str().as_bytes();
                line.windows(main.len()).enumerate().any(|(at, window)| {
                    window == main
                        && line
                            .get(at + main.len())
                            .is_none_or(|b| !continues_name(*b))
                })
            })
    }
}

/// <path>'s bytes; None when there is no such file.
fn read_if_present(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context(|| format!("reading {}", path.display())),
    }
}

/// <line> with every occurrence of <part> taken out, as cargo replaces a
/// run's recorded OUT_DIR in its lines: by plain text, wherever it appears.
fn without(line: &[u8], part: &[u8]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(line.len());
    let mut at = 0;
    while at < line.len() {
        if line[at..].starts_with(part) {
            at += part.len();
        } else {
            kept.push(line[at]);
            at += 1;
        }
    }
    kept
}

/// Does <byte> go on a folder's name, so side-1 is not found in side-15?
fn continues_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')
}
