//! macOS's side of procs.rs: the machine's processes, read through libproc
//! and sysctl.

use std::collections::HashMap;
use std::ffi::{CStr, OsString};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::Process;
use crate::fail;
use crate::fail::Result;

fn c_text(bytes: &[libc::c_char]) -> String {
    let bytes: Vec<u8> = bytes
        .iter()
        .take_while(|b| **b != 0)
        .map(|b| *b as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The pid of every process on the machine.
fn all_pids() -> Result<Vec<i32>> {
    pids_listed(|buffer| {
        let bytes = std::mem::size_of_val(buffer) as libc::c_int;
        let at = if buffer.is_empty() {
            std::ptr::null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        };
        unsafe { libc::proc_listallpids(at, bytes) }
    })
}

/// The pids <list> writes, as `proc_listallpids` writes them: into the
/// buffer it is given, returning how many it wrote, or with an empty buffer
/// how many there are, or -1 when it fails. The kernel fills as much of the
/// buffer as fits, so a list that fills the whole buffer may be cut short:
/// the buffer grows until the list leaves room to spare.
fn pids_listed(mut list: impl FnMut(&mut [i32]) -> libc::c_int) -> Result<Vec<i32>> {
    let listed = |filled: libc::c_int| {
        if filled < 0 {
            fail!(
                "listing this Mac's processes failed: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(filled as usize)
    };
    let mut room = listed(list(&mut []))? + 256;
    loop {
        if libc::c_int::try_from(room * std::mem::size_of::<i32>()).is_err() {
            fail!("listing this Mac's processes failed: {room} pids do not fit in one list");
        }
        let mut pids = vec![0i32; room];
        let filled = listed(list(&mut pids))?;
        if filled < room {
            pids.truncate(filled);
            return Ok(pids);
        }
        room *= 2;
    }
}
/// Every process this user can read. Fails when the kernel would not list
/// the processes, so no caller takes a short list for the whole machine.
pub fn list() -> Result<Vec<Process>> {
    let pids = all_pids()?;
    let mut list = Vec::with_capacity(pids.len());
    for pid in pids {
        if pid == 0 {
            continue;
        }
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        // A process that exited since it was listed, or one this user
        // may not read, has nothing to say.
        if read != size {
            continue;
        }
        let name = c_text(&info.pbi_name);
        list.push(Process {
            pid,
            ppid: info.pbi_ppid as i32,
            uid: info.pbi_uid,
            name: if name.is_empty() {
                c_text(&info.pbi_comm)
            } else {
                name
            },
            started: info.pbi_start_tvsec as i64,
        });
    }
    Ok(list)
}

/// The process state of a zombie in `proc_bsdinfo.pbi_status` (SZOMB in
/// <sys/proc.h>): one that exited and waits for its parent to reap it.
const SZOMB: u32 = 5;

/// The flag in `proc_bsdinfo.pbi_flags` of a process on its way through
/// exit() (PROC_FLAG_INEXIT in <sys/proc_info.h>), before it is a zombie.
const PROC_FLAG_INEXIT: u32 = 4;

/// Has <pid> exited, on its way through exit(), as a zombie waiting for its
/// parent or gone altogether? The kernel keeps such a process's pid, so
/// `runs` says it runs, but it has no arguments or working directory left
/// to read.
pub fn ended(pid: i32) -> bool {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (read != size && !super::runs(pid))
        || (read == size && (info.pbi_status == SZOMB || info.pbi_flags & PROC_FLAG_INEXIT != 0))
}

/// The arguments <read> reads of <pid>, a process of this user that runs
/// and gave none. macOS gives none while a process is in the middle of an
/// exec, the new process of a posix_spawn among them, and gives them once
/// the exec ends, so this waits for the kernel's notice that the process
/// execs or exits and reads again. None when the process exits; fails when
/// <within> passes with no arguments read.
pub fn args_after_exec(
    pid: i32,
    mut read: impl FnMut(i32) -> Option<Vec<String>>,
    within: Duration,
) -> io::Result<Option<Vec<String>>> {
    use crate::kqueue::{Queue, event};
    let deadline = Instant::now() + within;
    let queue = Queue::new()?;
    match queue.watch_exec_and_exit(pid) {
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => return Ok(None),
        watched => watched?,
    }
    loop {
        // The exec may have ended before the watch began.
        if let Some(argv) = read(pid) {
            return Ok(Some(argv));
        }
        if ended(pid) {
            return Ok(None);
        }
        let mut notices = [event(0, 0, 0, 0)];
        match queue.wait(&mut notices, Some(deadline)) {
            Ok(notices) if notices.iter().any(|n| n.fflags & libc::NOTE_EXIT != 0) => {
                return Ok(None);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "it is in the middle of an exec",
                ));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Registers before sending SIGTERM so an exit during the signal is recorded.
/// The kernel reports exits even for processes this caller did not start.
/// Fails if the kernel does not report the exit within ten seconds.
pub fn terminate_and_wait(pid: i32) -> io::Result<()> {
    exit_after(pid, || super::terminate(pid))
}

/// Registers for the exit of <pid>, runs <act>, and waits for the exit; a
/// process that has already exited needs no wait. Fails if the kernel does
/// not report the exit within ten seconds.
pub fn exit_after(pid: i32, act: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    use crate::kqueue::{Queue, event};
    let queue = Queue::new()?;
    if let Err(error) = queue.watch_exit(pid) {
        return super::accept_gone(error);
    }
    act()?;
    let mut notification = [event(0, 0, 0, 0)];
    queue.wait(
        &mut notification,
        Some(Instant::now() + Duration::from_secs(10)),
    )?;
    Ok(())
}

/// The working directory of <pid>; None when it exited or can't be read.
pub fn cwd(pid: i32) -> Option<PathBuf> {
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            (&mut info as *mut libc::proc_vnodepathinfo).cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let path = unsafe { CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()) };
    let path = path.to_string_lossy();
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path.as_ref()))
    }
}

/// The KERN_PROCARGS2 buffer of <pid>: None when it exited or can't be read.
/// The kernel hides the environment of Apple's own programs (`/bin/zsh`,
/// `/bin/sleep`), so their buffers hold no environment.
fn procargs(pid: i32) -> Option<Vec<u8>> {
    let mut size: libc::size_t = 0;
    let mut mib = [libc::CTL_KERN, libc::KERN_ARGMAX];
    let mut argmax: libc::c_int = 0;
    let mut argmax_size = std::mem::size_of::<libc::c_int>();
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&mut argmax as *mut libc::c_int).cast(),
            &mut argmax_size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let mut buffer = vec![0u8; argmax as usize];
    size = size.max(buffer.len());
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    buffer.truncate(size);
    Some(buffer)
}

/// The arguments and the environment (`NAME=value` strings) in a
/// KERN_PROCARGS2 <buffer>: the argument count, the executable's path, NULs,
/// the arguments, then the environment, each string ended by a NUL.
fn split_procargs(buffer: &[u8]) -> Option<(Vec<String>, Vec<OsString>)> {
    if buffer.len() < 4 {
        return None;
    }
    let argc = i32::from_ne_bytes(buffer[..4].try_into().ok()?) as usize;
    let mut rest = &buffer[4..];
    // The executable's path, then NULs up to the arguments.
    let end = rest.iter().position(|b| *b == 0)?;
    rest = &rest[end..];
    let start = rest.iter().position(|b| *b != 0)?;
    rest = &rest[start..];
    let mut parts = rest.split(|b| *b == 0);
    let text = |part: &[u8]| String::from_utf8_lossy(part).into_owned();
    let args = parts.by_ref().take(argc).map(text).collect();
    let env = parts
        .filter(|part| !part.is_empty())
        .map(|part| OsString::from_vec(part.to_vec()))
        .collect();
    Some((args, env))
}

/// The arguments <pid> was started with (KERN_PROCARGS2); None when it exited
/// or can't be read.
pub fn args(pid: i32) -> Option<Vec<String>> {
    split_procargs(&procargs(pid)?).map(|(args, _)| args)
}

/// The environment <pid> was started with, as `NAME=value` strings; None when
/// it exited or can't be read.
pub fn environment(pid: i32) -> Option<Vec<OsString>> {
    split_procargs(&procargs(pid)?).map(|(_, env)| env)
}

/// CPU time <pid> has used so far, in seconds; None when it has ended or is
/// not this user's to read.
pub fn cpu(pid: i32) -> Option<f64> {
    let info = rusage(pid)?;
    Some(seconds(info.ri_user_time + info.ri_system_time))
}

/// The host's compressor: how many pages it stores and how many pages it
/// occupies to store them.
#[derive(Clone, Copy, Debug)]
struct Compression {
    stored_pages: u64,
    occupied_pages: u64,
}

impl Compression {
    /// What <bytes> of compressed memory, counted at their uncompressed size,
    /// take from the host's memory in use: their share of the pages that the
    /// compressor occupies, rounded to the nearest byte.
    fn in_use(self, bytes: u64) -> u64 {
        // A compressor that stores nothing has no share to take, and no
        // process has compressed pages in it.
        if self.stored_pages == 0 {
            return bytes;
        }
        let stored = u128::from(self.stored_pages);
        ((u128::from(bytes) * u128::from(self.occupied_pages) + stored / 2) / stored) as u64
    }

    /// The host's compressor now.
    fn now() -> Result<Compression> {
        static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
        let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: host_statistics64 writes at most <count> integers of the
        // statistics into <stats>, which holds them. libc marks its Mach
        // functions deprecated in favor of the mach2 crate; the calls are the
        // same.
        #[allow(deprecated)]
        let status = unsafe {
            libc::host_statistics64(
                *HOST.get_or_init(|| libc::mach_host_self()),
                libc::HOST_VM_INFO64,
                (&mut stats as *mut libc::vm_statistics64).cast(),
                &mut count,
            )
        };
        if status != libc::KERN_SUCCESS {
            fail!("reading this Mac's compressor: host_statistics64 returned {status}");
        }
        Ok(Compression {
            stored_pages: stats.total_uncompressed_pages_in_compressor,
            occupied_pages: u64::from(stats.compressor_page_count),
        })
    }
}

// The kernel's `ledger` call (<sys/syscall.h> SYS_ledger), which no public
// header declares. It gives the counts that `task_info`'s TASK_VM_INFO gives
// as `internal` and `compressed`, for any process of this user; `task_info`
// needs the process's Mach task port, which a program that is not root cannot
// open. The commands, structures and entry names are XNU's
// (osfmk/kern/ledger.h).
unsafe extern "C" {
    fn ledger(
        command: libc::c_int,
        first: *mut libc::c_void,
        second: *mut libc::c_void,
        third: *mut libc::c_void,
    ) -> libc::c_int;
}

const LEDGER_ENTRY_INFO: libc::c_int = 1;
const LEDGER_TEMPLATE_INFO: libc::c_int = 2;

/// XNU's struct ledger_template_info: the name, group and unit of an entry.
#[repr(C)]
#[derive(Clone, Copy)]
struct LedgerTemplate {
    name: [u8; 32],
    group: [u8; 32],
    unit: [u8; 32],
}

/// XNU's struct ledger_entry_info.
#[repr(C)]
#[derive(Clone, Copy)]
struct LedgerEntry {
    balance: i64,
    credit: i64,
    debit: i64,
    limit: u64,
    refill_period: u64,
    last_refill: u64,
}

/// Where a task's ledger keeps its resident anonymous memory (`internal`) and
/// its compressed memory at its uncompressed size (`internal_compressed`),
/// and how many entries it has.
struct LedgerLayout {
    entries: usize,
    internal: usize,
    compressed: usize,
}

impl LedgerLayout {
    /// The entries of this kernel's task ledgers.
    fn read() -> Result<LedgerLayout> {
        let empty = LedgerTemplate {
            name: [0; 32],
            group: [0; 32],
            unit: [0; 32],
        };
        let mut templates = vec![empty; 256];
        let mut count = templates.len() as libc::c_int;
        // SAFETY: the kernel writes at most <count> templates into
        // <templates>, and the number it wrote into <count>.
        let read = unsafe {
            ledger(
                LEDGER_TEMPLATE_INFO,
                templates.as_mut_ptr().cast(),
                (&mut count as *mut libc::c_int).cast(),
                std::ptr::null_mut(),
            )
        };
        if read != 0 {
            fail!(
                "reading the entries of the kernel's task ledgers (ledger LEDGER_TEMPLATE_INFO): {}",
                io::Error::last_os_error()
            );
        }
        templates.truncate(count as usize);
        let entry = |name: &str| -> Result<usize> {
            let found = templates.iter().position(|template| {
                template.name.split(|byte| *byte == 0).next() == Some(name.as_bytes())
            });
            match found {
                Some(at) => Ok(at),
                None => fail!("the kernel's task ledgers have no entry {name:?}"),
            }
        };
        Ok(LedgerLayout {
            entries: templates.len(),
            internal: entry("internal")?,
            compressed: entry("internal_compressed")?,
        })
    }

    /// The resident anonymous and the compressed bytes of <pid>; None when it
    /// has ended, a zombie included, which has no task left.
    fn read_task(&self, pid: i32) -> Result<Option<(u64, u64)>> {
        let empty = LedgerEntry {
            balance: 0,
            credit: 0,
            debit: 0,
            limit: 0,
            refill_period: 0,
            last_refill: 0,
        };
        let mut entries = vec![empty; self.entries];
        let mut count = entries.len() as libc::c_int;
        // SAFETY: the kernel writes at most <count> entries into <entries>,
        // and the number it wrote into <count>; the first argument is the pid
        // itself.
        let read = unsafe {
            ledger(
                LEDGER_ENTRY_INFO,
                pid as usize as *mut libc::c_void,
                entries.as_mut_ptr().cast(),
                (&mut count as *mut libc::c_int).cast(),
            )
        };
        if read != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(None);
            }
            fail!("reading the memory of process {pid} (ledger LEDGER_ENTRY_INFO): {error}");
        }
        if (count as usize) < self.entries {
            fail!(
                "the kernel's ledger of process {pid} gave {count} entries, not the {} its template lists",
                self.entries
            );
        }
        let balance = |at: usize, name: &str| -> Result<u64> {
            let balance = entries[at].balance;
            match u64::try_from(balance) {
                Ok(bytes) => Ok(bytes),
                Err(_) => fail!("the {name} entry of process {pid}'s ledger is {balance}"),
            }
        };
        Ok(Some((
            balance(self.internal, "internal")?,
            balance(self.compressed, "internal_compressed")?,
        )))
    }
}

/// The memory each of <pids> takes from the host's memory in use, in bytes,
/// by its pid: its resident anonymous memory, plus its compressed memory at
/// the share of its size that the compressor occupies now, read once for all
/// of them. Activity Monitor's Memory Used counts the same memory, anonymous
/// pages and the pages the compressor occupies. A process's physical
/// footprint (`ri_phys_footprint`) counts its compressed pages at their
/// uncompressed size instead. A process that has ended is left out; fails
/// when one that has not cannot be read.
pub fn memory_in_use(pids: &[i32]) -> Result<HashMap<i32, u64>> {
    let layout = LedgerLayout::read()?;
    let compression = Compression::now()?;
    let mut held = HashMap::new();
    for pid in pids {
        if let Some((internal, compressed)) = layout.read_task(*pid)? {
            held.insert(*pid, internal + compression.in_use(compressed));
        }
    }
    Ok(held)
}

/// CPU time <pid> and every child it has waited for have used, in seconds:
/// a finished child's time counts in its parent's, so the sum over a live
/// tree is all the CPU the tree has used.
pub fn tree_cpu(pid: i32) -> Option<f64> {
    let info = rusage(pid)?;
    Some(seconds(
        info.ri_user_time
            + info.ri_system_time
            + info.ri_child_user_time
            + info.ri_child_system_time,
    ))
}

/// What the kernel counts of <pid>'s use; None when it has ended or is not
/// this user's to read.
fn rusage(pid: i32) -> Option<libc::rusage_info_v2> {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: RUSAGE_INFO_V2 writes a rusage_info_v2, which <info> is.
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    (rc == 0).then_some(info)
}

/// <ticks> of Mach absolute time, in seconds.
fn seconds(ticks: u64) -> f64 {
    ticks as f64 * timebase() / 1e9
}

/// <mach/mach_time.h>'s struct mach_timebase_info.
#[repr(C)]
struct MachTimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut MachTimebaseInfo) -> libc::c_int;
}

/// Nanoseconds per Mach absolute-time tick.
fn timebase() -> f64 {
    static TIMEBASE: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = MachTimebaseInfo { numer: 0, denom: 0 };
        unsafe { mach_timebase_info(&mut info) };
        if info.denom == 0 {
            1.0
        } else {
            info.numer as f64 / info.denom as f64
        }
    })
}

/// sys/proc_info.h's struct proc_fileinfo and vnode_fdinfowithpath.
#[repr(C)]
struct ProcFileInfo {
    openflags: u32,
    status: u32,
    offset: i64,
    kind: i32,
    guardflags: u32,
}

#[repr(C)]
struct VnodeFdInfoWithPath {
    pfi: ProcFileInfo,
    pvip: libc::vnode_info_path,
}

const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;

/// The path and the open flags of <pid>'s descriptor <fd>, when it is a file.
fn vnode_info(pid: i32, fd: libc::c_int) -> Option<(PathBuf, u32)> {
    let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<VnodeFdInfoWithPath>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDVNODEPATHINFO,
            (&mut info as *mut VnodeFdInfoWithPath).cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    let path = unsafe { CStr::from_ptr(info.pvip.vip_path.as_ptr().cast()) };
    Some((
        PathBuf::from(path.to_string_lossy().as_ref()),
        info.pfi.openflags,
    ))
}

fn vnode_path(pid: i32, fd: libc::c_int) -> Option<PathBuf> {
    vnode_info(pid, fd).map(|(path, _)| path)
}

pub fn output_paths(pid: i32) -> impl Iterator<Item = PathBuf> {
    [1, 2].into_iter().filter_map(move |fd| vnode_path(pid, fd))
}

/// The paths of the files <pid> has open.
pub fn open_files(pid: i32) -> Vec<PathBuf> {
    let needed =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return Vec::new();
    }
    let slots = needed as usize / std::mem::size_of::<libc::proc_fdinfo>() + 16;
    let mut fds: Vec<libc::proc_fdinfo> = (0..slots)
        .map(|_| libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        })
        .collect();
    let bytes = (fds.len() * std::mem::size_of::<libc::proc_fdinfo>()) as libc::c_int;
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            bytes,
        )
    };
    if filled <= 0 {
        return Vec::new();
    }
    fds.truncate(filled as usize / std::mem::size_of::<libc::proc_fdinfo>());
    fds.into_iter()
        .filter(|fd| fd.proc_fdtype as libc::c_int == libc::PROX_FDTYPE_VNODE)
        .filter_map(|fd| vnode_path(pid, fd.proc_fd))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A compressor that occupies 1 page for each 2 it stores takes half of
    /// a process's compressed bytes from the memory in use; one that stores
    /// nothing leaves them whole.
    #[test]
    fn compressed_bytes_count_at_the_share_the_compressor_occupies() {
        let half = Compression {
            stored_pages: 2_000,
            occupied_pages: 1_000,
        };
        assert_eq!(half.in_use(10 << 20), 5 << 20);
        assert_eq!(half.in_use(0), 0);
        assert_eq!(half.in_use(3), 2, "1.5 rounds up");
        let tight = Compression {
            stored_pages: 49,
            occupied_pages: 22,
        };
        assert_eq!(tight.in_use(49 << 20), 22 << 20);
        let empty = Compression {
            stored_pages: 0,
            occupied_pages: 0,
        };
        assert_eq!(empty.in_use(7), 7);
    }

    /// A process reads the memory it just wrote to as memory in use, from
    /// the entries the kernel's ledger names.
    #[test]
    fn memory_in_use_counts_the_memory_a_process_writes_to() {
        let own = std::process::id() as i32;
        let held = || memory_in_use(&[own]).unwrap()[&own];
        let before = held();
        let written = std::hint::black_box(vec![1u8; 256 << 20]);
        let after = held();
        drop(written);
        // The compressor may take some of it, at no less than a tenth of its
        // size, before the second reading.
        assert!(after > before + (25 << 20), "{before} then {after}");
    }

    /// A zombie keeps its CPU time and has no memory, and a process that has
    /// been reaped has neither.
    #[test]
    fn a_zombie_has_cpu_time_and_no_memory() {
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id() as i32;
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid writes into <info>, and WNOWAIT leaves the child to
        // be waited for.
        let waited = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(waited, 0);
        assert!(cpu(pid).is_some());
        assert!(!memory_in_use(&[pid]).unwrap().contains_key(&pid));
        child.wait().unwrap();
        assert!(cpu(pid).is_none());
    }

    #[test]
    fn a_procargs_buffer_splits_into_arguments_and_environment() {
        let mut buffer = 2i32.to_ne_bytes().to_vec();
        buffer.extend(b"/bin/zsh\0\0\0zsh\0-c\0A=1\0BUILDS_AGENT=a7\0\0\0");
        let (args, env) = split_procargs(&buffer).unwrap();
        assert_eq!(args, ["zsh", "-c"]);
        assert_eq!(env, ["A=1", "BUILDS_AGENT=a7"]);
        assert!(split_procargs(&[1, 0]).is_none());
    }

    /// A list that fills the whole buffer may be cut short, so the buffer
    /// grows until the list fits with room to spare; a list that fails, at
    /// the count or at the read, fails the read.
    #[test]
    fn the_pid_buffer_grows_until_the_list_fits_and_a_failed_list_fails() {
        let every: Vec<i32> = (1..=1000).collect();
        let mut sizes = Vec::new();
        let listed = pids_listed(|buffer| {
            if buffer.is_empty() {
                return 10;
            }
            sizes.push(buffer.len());
            let n = buffer.len().min(every.len());
            buffer[..n].copy_from_slice(&every[..n]);
            n as libc::c_int
        })
        .unwrap();
        assert_eq!(listed, every);
        assert_eq!(sizes, [266, 532, 1064]);
        assert!(pids_listed(|_| -1).is_err());
        assert!(pids_listed(|buffer| if buffer.is_empty() { 10 } else { -1 }).is_err());
    }
}
