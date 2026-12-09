//! The clone store (rustc_wrapper/clone_store.rs) for the files an app step
//! writes in its checkout's build folders.
//!
//! Xcode writes each compile its cache answers as a new file, and the Android
//! bridge's strip and Gradle's build cache write new files too: the same bytes
//! in each checkout, each copy on its own blocks. When a step that `builds
//! programs hold` runs ends, `share` hands the store each file of at least
//! the store's least size that the step created or changed (its status-change
//! time is after the step started) in a folder of the checkout's
//! `.build-dirs`, and the store keeps one copy and makes the others clones of
//! it. Xcode and Gradle find such a file unchanged, since it keeps its bytes
//! and modification time: on Xcode 27.2, an object or a product replaced by a
//! clone with the same modification time made no compile or link run again.
//!
//! A file that a process holds open stays as written: the process would go
//! on reading and writing the file it opened, which is no longer the file at
//! that path, as a Gradle daemon does with its caches. A file a process maps
//! into memory with no descriptor open is not seen; no build tool keeps one
//! mapped past its build.

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::SystemTime;

use crate::checkout::Checkout;
use crate::fail::{Context, Result};
use crate::places::Places;
use crate::rustc_wrapper::clone_store::{self, Shared};

/// What `share` did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Summary {
    /// Files now clones of a stored file with the same bytes.
    pub replaced: u64,
    /// The bytes of those files.
    pub replaced_bytes: u64,
    /// Files the store had no copy of, which it now has.
    pub stored: u64,
    /// Files left as written because a process holds them open.
    pub open: u64,
}

impl Summary {
    /// The line a step's output gets, or None when the step wrote nothing to
    /// share.
    pub fn line(&self) -> Option<String> {
        if self.replaced + self.stored + self.open == 0 {
            return None;
        }
        Some(format!(
            "builds shared the step's build files through the clone store: {} files ({:.2} GiB) became clones of stored ones, {} went into the store, {} held open stayed as written",
            self.replaced,
            self.replaced_bytes as f64 / (1u64 << 30) as f64,
            self.stored,
            self.open
        ))
    }
}

/// Shares the files a step that began at <since> wrote in the build folders
/// of the checkout that <folder> is in. Nothing for a folder in no checkout,
/// a checkout with no `.build-dirs`, or a machine whose build volume has no
/// caches folder.
pub fn share(places: &Places, folder: &Path, since: SystemTime) -> Result<Summary> {
    let mut summary = Summary::default();
    let Some(checkout) = Checkout::at(folder)? else {
        return Ok(summary);
    };
    if !places.caches().is_dir() {
        return Ok(summary);
    }
    let store = clone_store::root(places);
    // Held while the files go into the store, so that the cleanup deletes
    // no temporary file this share is about to place (`clone_store::prune`).
    let _writing = crate::capped_store::writing(&store)?;
    let root = checkout.build_root(places);
    let mut written = Vec::new();
    for dir in crate::manifest::build_dirs(&checkout.top)? {
        collect(&root.join(&dir.path), since, &mut written)?;
    }
    if written.is_empty() {
        return Ok(summary);
    }
    let open = open_files()?;
    for (file, meta) in written {
        if open.contains(&(meta.dev() as u32, meta.ino())) {
            summary.open += 1;
            continue;
        }
        match clone_store::share_one(&store, &file) {
            Ok(Shared::Replaced) => {
                summary.replaced += 1;
                summary.replaced_bytes += meta.len();
            }
            Ok(Shared::Stored) => summary.stored += 1,
            Ok(Shared::Left) => {}
            Err(fail) => crate::output::note(format!(
                "builds kept {} as written: {}",
                file.display(),
                fail.text()
            )),
        }
    }
    Ok(summary)
}

/// Adds to <into> each regular file under <dir>, through no link, of at
/// least the store's least size whose status changed at or after <since>.
fn collect(
    dir: &Path,
    since: SystemTime,
    into: &mut Vec<(std::path::PathBuf, std::fs::Metadata)>,
) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => crate::fail!("reading {}: {error}", dir.display()),
    };
    for entry in entries {
        let entry = entry.context(|| format!("reading {}", dir.display()))?;
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            // A file another process deleted meanwhile.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => crate::fail!("reading {}: {error}", path.display()),
        };
        if meta.is_dir() {
            collect(&path, since, into)?;
        } else if meta.is_file()
            && meta.len() >= clone_store::MIN_BYTES
            && changed_at(&meta) >= since
        {
            into.push((path, meta));
        }
    }
    Ok(())
}

/// When <meta>'s file last changed status: written, created, renamed or given
/// new times. A tool that copies a file keeping its modification time, as an
/// unzip does, still changes it.
fn changed_at(meta: &std::fs::Metadata) -> SystemTime {
    let at = std::time::Duration::new(meta.ctime().max(0) as u64, meta.ctime_nsec() as u32);
    SystemTime::UNIX_EPOCH + at
}

/// sys/proc_info.h's `struct proc_fileinfo`.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: i64,
    fi_type: i32,
    fi_guardflags: u32,
}

/// sys/proc_info.h's `struct vnode_fdinfo`.
#[cfg(target_os = "macos")]
#[repr(C)]
struct VnodeFdInfo {
    pfi: ProcFileInfo,
    pvi: libc::vnode_info,
}

/// sys/proc_info.h's PROC_PIDFDVNODEINFO.
#[cfg(target_os = "macos")]
const PROC_PIDFDVNODEINFO: libc::c_int = 1;

/// The (device, inode) of each file that a process this user may inspect
/// holds open. Fails when macOS lists no processes, since every file would
/// then look closed.
#[cfg(target_os = "macos")]
fn open_files() -> Result<HashSet<(u32, u64)>> {
    let mut open = HashSet::new();
    // SAFETY: a null buffer asks for the count only.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        crate::fail!(
            "listing the processes that may hold build files open: {}",
            std::io::Error::last_os_error()
        );
    }
    // Room for processes that start meanwhile.
    let mut pids = vec![0 as libc::c_int; count as usize + 64];
    let size = (pids.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int;
    // SAFETY: <pids> holds <size> bytes.
    let found = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    if found <= 0 {
        crate::fail!(
            "listing the processes that may hold build files open: {}",
            std::io::Error::last_os_error()
        );
    }
    for &pid in &pids[..found as usize] {
        for fd in vnode_fds(pid) {
            // SAFETY: zeroed is a valid value of this plain C struct.
            let mut info: VnodeFdInfo = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<VnodeFdInfo>() as libc::c_int;
            // SAFETY: <info> holds <size> bytes.
            let got = unsafe {
                libc::proc_pidfdinfo(
                    pid,
                    fd,
                    PROC_PIDFDVNODEINFO,
                    (&mut info as *mut VnodeFdInfo).cast(),
                    size,
                )
            };
            if got == size {
                open.insert((info.pvi.vi_stat.vst_dev, info.pvi.vi_stat.vst_ino));
            }
        }
    }
    Ok(open)
}

/// The descriptors of <pid> that name files; none for a process this user may
/// not inspect, whose files are no build's, or one that ended.
#[cfg(target_os = "macos")]
fn vnode_fds(pid: libc::c_int) -> Vec<libc::c_int> {
    // SAFETY: a null buffer asks for the size only.
    let bytes =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if bytes <= 0 {
        return Vec::new();
    }
    let entry = std::mem::size_of::<libc::proc_fdinfo>();
    // Room for descriptors opened meanwhile.
    let mut fds: Vec<libc::proc_fdinfo> = (0..bytes as usize / entry + 32)
        .map(|_| libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        })
        .collect();
    let size = (fds.len() * entry) as libc::c_int;
    // SAFETY: <fds> holds <size> bytes.
    let got =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), size) };
    fds.truncate(got.max(0) as usize / entry);
    fds.into_iter()
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
        .map(|fd| fd.proc_fd)
        .collect()
}

/// Off macOS the store shares nothing (clone_store.rs), so no file is open to
/// it.
#[cfg(not(target_os = "macos"))]
fn open_files() -> Result<HashSet<(u32, u64)>> {
    Ok(HashSet::new())
}

#[cfg(test)]
#[path = "step_clones_tests.rs"]
mod tests;
