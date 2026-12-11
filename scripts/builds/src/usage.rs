//! The disk space a folder takes, counting each block once, and when anything
//! inside it was last written.
//!
//! `du` counts a block once per file that holds it unless the files are hard
//! links of one inode. APFS clones are separate inodes sharing blocks: cargo
//! uplifts a unit's libbae_bridge.a to debug/libbae_bridge.a as a clone, and
//! `du` read bae's target-macos as 9.3 GB where it took 7.3 GB. A file of at least
//! `CLONE_MIN` is measured by its physical extents (fcntl F_LOG2PHYS_EXT),
//! each counted once; a clone of a smaller file would shift a total by too
//! little to look for. Hard-linked inodes (rustc links a unit's output files
//! into incremental/) count once.

use std::collections::HashSet;
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};

mod bulk;

use crate::fail;
use crate::fail::{Result, gone};

pub const BLOCK: u64 = 4096;
pub const CLONE_MIN: u64 = 1 << 20;
const WORKERS: usize = 8;

/// What a folder takes and its newest write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Measure {
    pub kib: u64,
    /// The newest modification time of the folder and anything inside it,
    /// seconds since 1970; None when the path is missing.
    pub newest: Option<i64>,
}

impl Measure {
    /// Did anything inside get written after <since> (seconds)?
    pub fn written_since(&self, since: i64) -> bool {
        self.newest.is_some_and(|newest| newest > since)
    }
}

/// F_LOG2PHYS_EXT's struct log2phys from <sys/fcntl.h>, packed.
#[repr(C, packed(4))]
struct Log2Phys {
    flags: u32,
    contigbytes: i64,
    devoffset: i64,
}
const F_LOG2PHYS_EXT: libc::c_int = 65;

/// (device offset, bytes) of each physical extent of the file at <path>;
/// None when the file has no plain extent map (compressed, holed) or can't
/// be opened.
pub fn extents(path: &Path, size: u64) -> Option<Vec<(i64, u64)>> {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::File::open(path).ok()?;
    let mut found = Vec::new();
    let mut offset: u64 = 0;
    while offset < size {
        let mut query = Log2Phys {
            flags: 0,
            contigbytes: (size - offset) as i64,
            devoffset: offset as i64,
        };
        let rc = unsafe {
            libc::fcntl(
                file.as_raw_fd(),
                F_LOG2PHYS_EXT,
                &mut query as *mut Log2Phys,
            )
        };
        if rc == -1 {
            return None;
        }
        let contiguous = query.contigbytes;
        if contiguous <= 0 {
            break;
        }
        found.push((query.devoffset, contiguous as u64));
        offset += contiguous as u64;
    }
    if found.is_empty() { None } else { Some(found) }
}

/// What an entry is, with what only that kind has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File {
        /// The length of the data.
        size: u64,
        nlink: u64,
        /// The bytes of disk blocks the file takes, shared or not.
        allocated: u64,
    },
    /// A symlink, device, socket or pipe.
    Other {
        nlink: u64,
        allocated: u64,
    },
}

/// What a measurement reads of one directory entry, which `lstat` or
/// `getattrlistbulk` gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    /// Seconds since 1970.
    pub mtime: i64,
    pub dev: u64,
    pub ino: u64,
}

impl Entry {
    pub fn of(meta: &Metadata) -> Entry {
        Entry {
            kind: if meta.is_dir() {
                Kind::Dir
            } else if meta.is_file() {
                Kind::File {
                    size: meta.size(),
                    nlink: meta.nlink(),
                    allocated: meta.blocks() * 512,
                }
            } else {
                Kind::Other {
                    nlink: meta.nlink(),
                    allocated: meta.blocks() * 512,
                }
            },
            mtime: meta.mtime(),
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    /// The hard links of the inode; None for a folder.
    pub fn nlink(&self) -> Option<u64> {
        match self.kind {
            Kind::Dir => None,
            Kind::File { nlink, .. } | Kind::Other { nlink, .. } => Some(nlink),
        }
    }

    /// The bytes of disk blocks the entry takes, shared or not; None for a
    /// folder, whose own blocks a measurement does not count (APFS gives a
    /// folder none).
    pub fn allocated(&self) -> Option<u64> {
        match self.kind {
            Kind::Dir => None,
            Kind::File { allocated, .. } | Kind::Other { allocated, .. } => Some(allocated),
        }
    }
}

/// Runs the calling thread, and the threads `walk` starts from it, at macOS's
/// background QoS class: the kernel puts them on the efficiency cores and
/// throttles their disk reads while other work needs the machine.
pub fn run_in_background() -> std::io::Result<()> {
    set_class(libc::qos_class_t::QOS_CLASS_BACKGROUND)
}

fn set_class(class: libc::qos_class_t) -> std::io::Result<()> {
    match unsafe { libc::pthread_set_qos_class_self_np(class, 0) } {
        0 => Ok(()),
        code => Err(std::io::Error::from_raw_os_error(code)),
    }
}

/// The QoS class of the calling thread. A thread that Rust starts does not
/// take its parent's class, so `walk` gives it to its workers.
fn current_class() -> std::io::Result<libc::qos_class_t> {
    let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
    let mut priority = 0;
    match unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut priority) }
    {
        0 => Ok(class),
        code => Err(std::io::Error::from_raw_os_error(code)),
    }
}

/// The sets one measurement counts each inode and extent once across.
#[derive(Default)]
pub struct Seen {
    inodes: Mutex<HashSet<(u64, u64)>>,
    extents: Mutex<HashSet<(u64, i64)>>,
}

impl Seen {
    /// Bytes the entry at <path> adds, given what was counted before.
    pub fn bytes(&self, path: &Path, entry: &Entry) -> u64 {
        if entry.nlink().is_some_and(|links| links > 1) {
            let key = (entry.dev, entry.ino);
            if !self.inodes.lock().expect("no panic holding it").insert(key) {
                return 0;
            }
        }
        let Some(allocated) = entry.allocated() else {
            return 0;
        };
        if let Kind::File { size, .. } = entry.kind
            && allocated >= CLONE_MIN
            && let Some(found) = extents(path, size)
        {
            let mut seen = self.extents.lock().expect("no panic holding it");
            return found
                .into_iter()
                .filter(|(device, _)| seen.insert((entry.dev, *device)))
                .map(|(_, bytes)| bytes.div_ceil(BLOCK) * BLOCK)
                .sum();
        }
        allocated
    }
}

/// Measures <path>, a file or a whole folder; a missing path takes 0. The
/// walk stays on <path>'s device and never follows a link.
#[cfg(test)]
pub fn measure(path: &Path) -> Result<Measure> {
    measure_with(path, WORKERS)
}

/// Measures each of <paths> on its own (a block two of them share counts in
/// both): one path walked several folders at a time, several paths each
/// walked by one thread.
pub fn measure_many(paths: &[PathBuf]) -> Result<Vec<Measure>> {
    if let [path] = paths {
        return Ok(vec![measure_with(path, WORKERS)?]);
    }
    crate::checkout::parallel_map(paths, |path| measure_with(path, 1))
        .into_iter()
        .collect()
}

fn measure_with(path: &Path, workers: usize) -> Result<Measure> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if gone(&error) => return Ok(Measure::default()),
        Err(error) => fail!("reading {}: {error}", path.display()),
    };
    let root = Entry::of(&meta);
    let seen = Seen::default();
    let bytes = AtomicU64::new(seen.bytes(path, &root));
    let newest = AtomicI64::new(root.mtime);
    if root.is_dir() {
        walk(path, root.dev, workers, &|entry_path, entry| {
            bytes.fetch_add(seen.bytes(entry_path, entry), Ordering::Relaxed);
            newest.fetch_max(entry.mtime, Ordering::Relaxed);
        })?;
    }
    Ok(Measure {
        kib: bytes.into_inner() / 1024,
        newest: Some(newest.into_inner()),
    })
}

/// Calls <visit> with every entry under the folder <root> (not <root>
/// itself), <workers> folders at a time, descending into folders on <dev>.
/// An entry that vanishes while it is listed is skipped: it takes nothing
/// now.
pub fn walk(
    root: &Path,
    dev: u64,
    workers: usize,
    visit: &(dyn Fn(&Path, &Entry) + Sync),
) -> Result<()> {
    struct Queue {
        folders: Vec<PathBuf>,
        busy: usize,
        error: Option<String>,
    }
    let queue = Mutex::new(Queue {
        folders: vec![root.to_path_buf()],
        busy: 0,
        error: None,
    });
    let ready = Condvar::new();
    let work = || {
        loop {
            let folder = {
                let mut q = queue.lock().expect("no panic holding it");
                loop {
                    if q.error.is_some() {
                        return;
                    }
                    if let Some(folder) = q.folders.pop() {
                        q.busy += 1;
                        break folder;
                    }
                    if q.busy == 0 {
                        ready.notify_all();
                        return;
                    }
                    q = ready.wait(q).expect("no panic holding it");
                }
            };
            let mut found = Vec::new();
            let listed = list(&folder, dev, visit, &mut found);
            let mut q = queue.lock().expect("no panic holding it");
            q.busy -= 1;
            if let Err(error) = listed {
                q.error.get_or_insert(error);
            }
            q.folders.extend(found);
            ready.notify_all();
        }
    };
    let class = match current_class() {
        Ok(class) => class,
        Err(error) => fail!("reading the QoS class: {error}"),
    };
    std::thread::scope(|scope| {
        for _ in 1..workers.max(1) {
            scope.spawn(|| {
                // An unspecified class is none to give.
                let set = match class {
                    libc::qos_class_t::QOS_CLASS_UNSPECIFIED => Ok(()),
                    class => set_class(class),
                };
                match set {
                    Ok(()) => work(),
                    Err(error) => {
                        let mut q = queue.lock().expect("no panic holding it");
                        q.error
                            .get_or_insert(format!("setting the QoS class: {error}"));
                        ready.notify_all();
                    }
                }
            });
        }
        work();
    });
    match queue.into_inner().expect("no panic holding it").error {
        Some(error) => fail!("{error}"),
        None => Ok(()),
    }
}

fn list(
    folder: &Path,
    dev: u64,
    visit: &(dyn Fn(&Path, &Entry) + Sync),
    found: &mut Vec<PathBuf>,
) -> std::result::Result<(), String> {
    let listed = bulk::each_entry(folder, |name, entry| {
        let path = folder.join(name);
        visit(&path, &entry);
        if entry.is_dir() && entry.dev == dev {
            found.push(path);
        }
    });
    match listed {
        Ok(()) => Ok(()),
        Err(error) if gone(&error) => Ok(()),
        Err(error) => Err(format!("listing {}: {error}", folder.display())),
    }
}

/// Bytes <path> takes, a file or a whole folder, counting what <seen>
/// counted before once; 0 when it is missing.
pub fn bytes_with(seen: &Seen, path: &Path) -> Result<u64> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if gone(&error) => return Ok(0),
        Err(error) => fail!("reading {}: {error}", path.display()),
    };
    let root = Entry::of(&meta);
    let total = AtomicU64::new(seen.bytes(path, &root));
    if root.is_dir() {
        walk(path, root.dev, 1, &|child, entry| {
            total.fetch_add(seen.bytes(child, entry), Ordering::Relaxed);
        })?;
    }
    Ok(total.into_inner())
}

/// A hard-linked file under a measured folder: its inode, what its blocks
/// take, how many links the inode has on disk, and how many of them are in
/// the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Linked {
    pub inode: (u64, u64),
    pub kib: u64,
    pub links: u64,
    pub here: u64,
}

/// The hard-linked files under <path>, a file or a folder, each inode once
/// with the number of its links <path> holds; empty when <path> is missing.
pub fn linked_files(path: &Path) -> Result<Vec<Linked>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if gone(&error) => return Ok(Vec::new()),
        Err(error) => fail!("reading {}: {error}", path.display()),
    };
    let found: Mutex<std::collections::HashMap<(u64, u64), Linked>> = Mutex::default();
    let note = |entry: &Entry| {
        let (Some(links), Some(allocated)) =
            (entry.nlink().filter(|links| *links > 1), entry.allocated())
        else {
            return;
        };
        let inode = (entry.dev, entry.ino);
        found
            .lock()
            .expect("no panic holding it")
            .entry(inode)
            .and_modify(|linked| linked.here += 1)
            .or_insert(Linked {
                inode,
                kib: allocated / 1024,
                links,
                here: 1,
            });
    };
    let root = Entry::of(&meta);
    note(&root);
    if root.is_dir() {
        walk(path, root.dev, 1, &|_, entry| note(entry))?;
    }
    Ok(found
        .into_inner()
        .expect("no panic holding it")
        .into_values()
        .collect())
}

/// `builds du <path>...`: KiB per path, one line each, in order.
pub fn cmd_du(args: &crate::args::Args) -> Result<()> {
    let paths: Vec<PathBuf> = args.positional().iter().map(PathBuf::from).collect();
    for measured in measure_many(&paths)? {
        crate::output::answer_line(measured.kib);
    }
    Ok(())
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
