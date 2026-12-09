//! The store that lets the files `builds-rustc` writes, and the files an app
//! step writes in its checkout's build folders (step_clones.rs), share disk
//! blocks. After a compile succeeds, `share` takes each output file of the
//! compile that is large enough and hashes it. When the store has a file with that
//! hash, `share` replaces the output with a clone of the stored file, and
//! otherwise it clones the output into the store. A clone shares its blocks
//! with the file it came from, so byte-identical outputs of different
//! checkouts and commits take disk once.
//!
//! The store is `caches/clones/<first two hex digits>/<sha256>` on the build
//! volume. A stored file that another file is a full clone of takes no disk
//! of its own: its blocks are the build folders' too. A stored file that no
//! other file is a clone of is the store's only cost, and it saves nothing
//! either, since the next output with its bytes would be stored in its place
//! and take the same room. So the store has no size cap: the cleanup deletes
//! each stored file that APFS counts no clone of (`prune`), after it has
//! removed the build folders it deletes, whose files may have been the last
//! clones. A writer that finds its stored file gone meanwhile stores its
//! output in its place.
//!
//! An output ends as either the file the compiler wrote or a clone with the
//! same bytes and the same modification time (cargo reads the time to decide
//! whether a crate is fresh). A step that fails leaves the written file and
//! says why on stderr. The store and the output must be on one volume, since
//! a clone cannot cross volumes.

use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::capped_store;
use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;
use crate::prune::Run;
use crate::tool::Tool;

/// The store's folder in the build volume's `caches`.
pub const FOLDER: &str = "clones";

/// A file smaller than this is not shared: it saves too little to be worth
/// hashing and storing.
pub const MIN_BYTES: u64 = 64 * 1024;

/// The store's folder on the volume of <places>.
pub fn root(places: &Places) -> PathBuf {
    places.caches().join(FOLDER)
}

/// What `share_one` did with a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Shared {
    /// The file is too small, is not a regular file or is on another volume
    /// than the store.
    Left,
    /// The store had no file with the same bytes: the store now has a clone
    /// of this one.
    Stored,
    /// The store had a file with the same bytes: this one is a clone of it.
    Replaced,
}

/// Shares each of <files>, the output files of one compile, through the
/// store at <store>. A file whose sharing fails stays as written, and a line
/// on stderr says why.
pub fn share(store: &Path, files: &[PathBuf]) {
    if files.is_empty() {
        return;
    }
    let _writing = match capped_store::writing(store) {
        Ok(lock) => lock,
        Err(fail) => {
            crate::output::note(format!("builds-rustc: no clone sharing: {}", fail.text()));
            return;
        }
    };
    for file in files {
        if let Err(fail) = share_one(store, file) {
            crate::output::note(format!(
                "builds-rustc: kept {} as written: {}",
                file.display(),
                fail.text()
            ));
        }
    }
}

/// Whether a file on the volume with device number <file_dev> can be a clone
/// of a file on the volume with <store_dev>.
pub fn can_clone(store_dev: u64, file_dev: u64) -> bool {
    store_dev == file_dev
}

/// Shares <file> through the store at <store>.
pub fn share_one(store: &Path, file: &Path) -> Result<Shared> {
    if !cfg!(target_os = "macos") {
        return Ok(Shared::Left);
    }
    let meta = std::fs::symlink_metadata(file).context(|| format!("reading {}", file.display()))?;
    if !meta.is_file() || meta.len() < MIN_BYTES {
        return Ok(Shared::Left);
    }
    let store_meta = std::fs::metadata(store).context(|| format!("reading {}", store.display()))?;
    if !can_clone(store_meta.dev(), meta.dev()) {
        return Ok(Shared::Left);
    }
    let hash = hash_file(file)?;
    let folder = store.join(&hash[..2]);
    std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
    let entry = folder.join(&hash);
    let suffix = crate::text::staged_suffix();
    let stored = std::fs::metadata(&entry)
        .map(|stored| stored.is_file() && stored.len() == meta.len())
        .unwrap_or(false);
    if stored {
        let name = file.file_name().unwrap_or(OsStr::new("output"));
        let temp = file.with_file_name(format!(".{}.clone-{suffix}", name.to_string_lossy()));
        let placed = clone(&entry, &temp).and_then(|()| {
            let cloned =
                std::fs::metadata(&temp).context(|| format!("reading {}", temp.display()))?;
            if cloned.len() != meta.len() {
                fail!("the clone {} has another size", temp.display());
            }
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(meta.mode()))
                .context(|| format!("setting the mode of {}", temp.display()))?;
            set_modified(&temp, meta.mtime(), meta.mtime_nsec())?;
            std::fs::rename(&temp, file)
                .context(|| format!("moving {} over {}", temp.display(), file.display()))
        });
        match placed {
            Ok(()) => return Ok(Shared::Replaced),
            Err(fail) => {
                let _ = std::fs::remove_file(&temp);
                // The cleanup deleted the stored file meanwhile (`prune`):
                // this output takes its place.
                if entry.exists() {
                    return Err(fail);
                }
            }
        }
    }
    let temp = folder.join(format!(".{hash}.{suffix}"));
    let placed = clone(file, &temp).and_then(|()| {
        std::fs::rename(&temp, &entry)
            .context(|| format!("moving {} to {}", temp.display(), entry.display()))
    });
    if let Err(fail) = placed {
        let _ = std::fs::remove_file(&temp);
        return Err(fail);
    }
    Ok(Shared::Stored)
}

/// The lowercase hex SHA-256 of the bytes of <file>.
pub(super) fn hash_file(file: &Path) -> Result<String> {
    use std::io::Read;
    let mut open = std::fs::File::open(file).context(|| format!("opening {}", file.display()))?;
    let mut hasher = Sha256::new();
    let mut block = vec![0u8; 1 << 20];
    loop {
        let read = open
            .read(&mut block)
            .context(|| format!("reading {}", file.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&block[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Makes <to>, which does not exist, a clone of <from>. A file system that
/// cannot clone is an error: the caller keeps the original.
pub(super) fn clone(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let (src, dst) = (c_path(from)?, c_path(to)?);
        // SAFETY: both are NUL-terminated paths that live through the call.
        if unsafe { libc::clonefile(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        fail!("cloning {} to {}: {error}", from.display(), to.display());
    }
    #[cfg(not(target_os = "macos"))]
    fail!(
        "cloning {} to {}: not supported here",
        from.display(),
        to.display()
    )
}

fn c_path(path: &Path) -> Result<CString> {
    match CString::new(path.as_os_str().as_bytes()) {
        Ok(path) => Ok(path),
        Err(_) => fail!("{} has a NUL in its name", path.display()),
    }
}

/// Sets the modification time of <path> to <secs> and <nanos> since 1970,
/// leaving the access time alone and needing no write access to the file.
fn set_modified(path: &Path, secs: i64, nanos: i64) -> Result<()> {
    set_times(
        path,
        libc::timespec {
            tv_sec: secs as libc::time_t,
            tv_nsec: nanos as _,
        },
    )
}

pub(super) fn set_modified_now(path: &Path) -> Result<()> {
    set_times(
        path,
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_NOW as _,
        },
    )
}

fn set_times(path: &Path, modified: libc::timespec) -> Result<()> {
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT as _,
        },
        modified,
    ];
    let c = c_path(path)?;
    // SAFETY: <c> is a NUL-terminated path and <times> two timespecs, both
    // alive through the call.
    if unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    fail!("setting the time of {}: {error}", path.display())
}

/// Deletes each stored file that APFS counts no clone of (module doc), and
/// says what that freed. While no writer holds the store (`share` and
/// step_clones.rs hold its `.writing` lock shared), it first deletes each
/// temporary file, named with a dot, that a writer which ended left; it walks
/// the stored files with the lock released, so no compile waits for the
/// walk. A file whose clones the volume does not report stays, and so does
/// one whose clones cannot be read, which the prune names.
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    let root = root(&tool.places);
    if !root.is_dir() {
        return Ok(());
    }
    let mut freed = Freed::default();
    if let Some(_alone) = capped_store::alone(&root)? {
        for (_, prefix) in capped_store::tops_in(&root)? {
            for (name, file) in capped_store::entries_in(&prefix)? {
                if name.starts_with('.') {
                    freed.delete(run, &file, capped_store::file_kib(&file)? * 1024)?;
                }
            }
        }
    }
    let mut unread = Vec::new();
    for (_, prefix) in capped_store::tops_in(&root)? {
        for (name, file) in capped_store::entries_in(&prefix)? {
            if name.starts_with('.') {
                continue;
            }
            match crate::usage::clones_of(&file) {
                Ok(Some(clones)) if clones.count <= 1 => {
                    freed.delete(run, &file, clones.private)?
                }
                Ok(_) => {}
                Err(fail) => unread.push(fail.text()),
            }
        }
    }
    if freed.files > 0 {
        crate::output::note(format!(
            "{} {} in {} that no other file is a clone of or that a writer which ended left, which {} {}",
            run.deleted(),
            crate::text::counted(freed.files, "file", "files"),
            root.display(),
            if run.dry() { "would free" } else { "freed" },
            crate::text::human(freed.bytes / 1024)
        ));
    }
    if let Some(first) = unread.first() {
        crate::output::note(format!(
            "kept {} in {} whose clones could not be read, the first: {first}",
            crate::text::counted(unread.len(), "file", "files"),
            root.display()
        ));
    }
    Ok(())
}

/// What `prune` deleted.
#[derive(Default)]
struct Freed {
    files: usize,
    bytes: u64,
}

impl Freed {
    fn delete(&mut self, run: Run, file: &Path, bytes: u64) -> Result<()> {
        if !run.dry() {
            crate::whole_file::remove_if_present(file)?;
        }
        self.files += 1;
        self.bytes += bytes;
        Ok(())
    }
}

#[cfg(test)]
#[path = "clone_store_tests.rs"]
mod tests;
