//! A host's memory as its record books it (reservations.rs): the memory it
//! has, and the reserve that macOS and the person's own apps use, which
//! builds reads live on the host each time a job asks for room, and whether
//! builds' Gradle daemons run there.
//!
//! The reserve is the memory in use less what builds' own processes use: the
//! processes whose environment carries a reservation (`reservations::ID_VARIABLE`), which
//! include the Gradle and Kotlin daemons a step started, and each
//! `launchd_sim` of one of builds' simulator devices, a device whose data is
//! in the builds root (simulator.rs `DATA_FOLDER`), with every process below
//! them, each of them a process of the user builds runs as. On macOS the memory in use is what Activity Monitor calls Memory
//! Used (the anonymous pages less the purgeable ones, the wired pages and the
//! compressor's), and a process's use is its physical footprint; on Linux it
//! is MemTotal less MemAvailable, and a process's use is its resident memory.
//!
//! The reading also gives the memory of each of builds' simulator devices
//! now, the footprint of its `launchd_sim` and every process below it, which
//! is what a booted device that no job runs in books (reservations.rs
//! `HostNow::booked`).
//!
//! This Mac reads its own memory in this process; a host reads its own with
//! `builds host memory-here`, which prints the lines `Measured::parse` reads.

use std::collections::{BTreeMap, HashSet};

use crate::fail;
use crate::fail::{Context, Result};
use crate::host_memory::Pressure;
use crate::places::Places;

/// What a host's memory holds now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measured {
    /// The memory the host has, in bytes.
    pub total: u64,
    /// The memory that macOS and the person's own apps use now: the memory
    /// in use less builds' own.
    pub reserve: u64,
    /// Whether a Gradle or Kotlin daemon of builds runs on the host: the
    /// processes the step meter measures as the daemons (step_meter.rs).
    pub gradle_running: bool,
    /// The memory of each of builds' simulator devices whose processes run,
    /// by the device's id: the footprint of its `launchd_sim` and every
    /// process below it, counted in the memory of builds' own processes.
    pub devices: BTreeMap<String, u64>,
    /// The host's memory pressure level now (host_memory.rs), which a job
    /// starts on the host only while it is normal (reservations.rs
    /// `HostNow::has_room`).
    pub pressure: Pressure,
}

impl Measured {
    /// The memory builds can book on the host: its memory less the reserve.
    pub fn bookable(&self) -> u64 {
        self.total.saturating_sub(self.reserve)
    }

    /// The lines `builds host memory-here` prints. The devices' line lists
    /// each device as `<id>:<bytes>`, separated by commas.
    fn lines(&self) -> String {
        let devices: Vec<String> = self
            .devices
            .iter()
            .map(|(id, bytes)| format!("{id}:{bytes}"))
            .collect();
        format!(
            "memory_total={}\nmemory_reserve={}\ngradle_running={}\ndevice_memory={}\nmemory_pressure_level={}\n",
            self.total,
            self.reserve,
            u8::from(self.gradle_running),
            devices.join(","),
            self.pressure as u8
        )
    }

    /// What <text>, the lines `builds host memory-here` printed, says.
    pub fn parse(text: &str) -> Result<Measured> {
        let number = |key: &str| -> Result<u64> {
            match crate::host::answer_value(text, key).map(str::parse::<u64>) {
                Some(Ok(value)) => Ok(value),
                _ => fail!("`builds host memory-here` printed no number for {key}: {text:?}"),
            }
        };
        Ok(Measured {
            total: number("memory_total")?,
            reserve: number("memory_reserve")?,
            gradle_running: match number("gradle_running")? {
                0 => false,
                1 => true,
                other => fail!(
                    "`builds host memory-here` printed {other} for gradle_running, which is 0 or 1"
                ),
            },
            devices: parse_devices(text)?,
            pressure: match crate::host::answer_value(text, "memory_pressure_level") {
                Some(level) => Pressure::parse(level)?,
                None => fail!(
                    "`builds host memory-here` printed no memory_pressure_level line: {text:?}"
                ),
            },
        })
    }
}

/// The memory of each device that the devices' line of <text>, the lines
/// `builds host memory-here` printed, lists.
fn parse_devices(text: &str) -> Result<BTreeMap<String, u64>> {
    let Some(line) = crate::host::answer_value(text, "device_memory") else {
        fail!("`builds host memory-here` printed no device_memory line: {text:?}");
    };
    let mut devices = BTreeMap::new();
    for entry in line.split(',').filter(|entry| !entry.is_empty()) {
        match entry.split_once(':') {
            Some((id, bytes)) if !id.is_empty() => match bytes.parse::<u64>() {
                Ok(bytes) => {
                    devices.insert(id.to_string(), bytes);
                }
                Err(_) => fail!(
                    "`builds host memory-here` printed {entry:?} in device_memory, whose memory is no number"
                ),
            },
            _ => fail!(
                "`builds host memory-here` printed {entry:?} in device_memory, which is no <id>:<bytes>"
            ),
        }
    }
    Ok(devices)
}

/// This host's memory pressure level now: on macOS the kernel's, on Linux
/// the level that the memory available gives.
pub fn pressure_here() -> Result<Pressure> {
    os::pressure()
}

/// This host's memory now, with <places>' root, which keeps the data of
/// builds' simulator devices.
pub fn here(places: &Places) -> Result<Measured> {
    let (total, used) = os::total_and_used()?;
    let devices = device_ids(places)?;
    let processes = crate::procs::Processes::read()?;
    // builds runs as this user, and the processes of another account, such
    // as its own Simulator, neither read nor count as builds'.
    let uid = places.uid;
    let own = |pid: i32| processes.get(pid).is_some_and(|process| process.uid == uid);
    let mut roots = Vec::new();
    // The `launchd_sim` of each device, by the device's id.
    let mut device_roots: Vec<(String, i32)> = Vec::new();
    let mut gradle_running = false;
    for process in processes.list.iter().filter(|process| process.uid == uid) {
        let builds_job = crate::procs::environment(process.pid).is_some_and(|environment| {
            crate::procs::environment_value(&environment, crate::reservations::ID_VARIABLE)
                .is_some()
        });
        if !builds_job && process.name != "launchd_sim" {
            continue;
        }
        // A process that ended since the listing uses no memory.
        let Some(args) =
            crate::procs::live_args(process.pid).map_err(crate::fail::Fail::Message)?
        else {
            continue;
        };
        if builds_job {
            roots.push(process.pid);
            if args.iter().any(|arg| {
                crate::step_meter::DAEMON_WORDS
                    .iter()
                    .any(|word| arg.contains(word))
            }) {
                gradle_running = true;
            }
        } else if let Some(udid) = devices
            .iter()
            .find(|udid| args.iter().any(|arg| arg.contains(udid.as_str())))
        {
            roots.push(process.pid);
            device_roots.push((udid.clone(), process.pid));
        }
    }
    let footprint = |pids: Vec<i32>| -> Result<u64> {
        let mut bytes = 0;
        for pid in pids.into_iter().filter(|pid| own(*pid)) {
            match crate::procs::usage(pid) {
                Some((_, used)) => bytes += used,
                // A process that ended since the listing uses no memory.
                None if !crate::procs::runs(pid) => {}
                None => {
                    fail!("builds cannot read the memory of process {pid}, which still runs")
                }
            }
        }
        Ok(bytes)
    };
    let builds = footprint(processes.descendants_parents_first(roots.into_iter()))?;
    let mut device_memory = BTreeMap::new();
    for (udid, root) in device_roots {
        let bytes = footprint(processes.descendants_parents_first(std::iter::once(root)))?;
        *device_memory.entry(udid).or_default() += bytes;
    }
    Ok(Measured {
        total,
        reserve: used.saturating_sub(builds),
        gradle_running,
        devices: device_memory,
        pressure: os::pressure()?,
    })
}

/// The ids of builds' simulator devices on this host: the folders that keep
/// their data in <places>' root.
fn device_ids(places: &Places) -> Result<HashSet<String>> {
    let folder = places.root.join(crate::simulator::DATA_FOLDER);
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashSet::new()),
        Err(error) => fail!("listing {}: {error}", folder.display()),
    };
    let mut ids = HashSet::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", folder.display()))?;
        ids.insert(crate::checkout::file_name(&entry.path()));
    }
    Ok(ids)
}

/// `builds host memory-here`: prints this host's memory now.
pub fn cmd_memory_here(places: &Places) -> Result<()> {
    crate::output::answer(here(places)?.lines());
    Ok(())
}

/// The memory of <host> now, reached with <ssh>: this Mac's in this process
/// with <places>' root, a host's from its `builds host memory-here`. A test's
/// stand-in system has no memory of its own, so this Mac has `STAND_IN`
/// there.
pub fn of(places: &Places, ssh: &crate::host::Ssh, host: &crate::host::Host) -> Result<Measured> {
    if host.target.is_none() {
        if ssh.system().is_stand_in() {
            return Ok(STAND_IN.clone());
        }
        return here(places);
    }
    let what = format!("reading the memory of {}", crate::host::place(&host.name));
    Measured::parse(&crate::host_setup::run_builds_there(
        places,
        ssh,
        host,
        "host memory-here",
        &what,
    )?)
}

/// This Mac's memory under a test's stand-in system: 64 GiB, none of it
/// reserved, with no Gradle daemon and no device running.
const STAND_IN: Measured = Measured {
    total: 64 << 30,
    reserve: 0,
    gradle_running: false,
    devices: BTreeMap::new(),
    pressure: Pressure::Normal,
};

#[cfg(target_os = "macos")]
mod os {
    use crate::fail;
    use crate::fail::Result;

    /// The number the sysctl <name> holds, which <what> names in the error.
    fn sysctl<T: Default>(name: &std::ffi::CStr, what: &str) -> Result<T> {
        let mut value = T::default();
        let mut size = std::mem::size_of::<T>();
        // SAFETY: <value> is a number the size of <size>, which sysctlbyname
        // writes into, and the callers name numbers of that type.
        let read = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut value as *mut T).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 {
            fail!(
                "reading this Mac's {what}: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(value)
    }

    /// This Mac's memory and the memory in use, in bytes: what Activity
    /// Monitor calls Memory Used, the anonymous pages less the purgeable
    /// ones, the wired pages and the pages the compressor occupies.
    pub fn total_and_used() -> Result<(u64, u64)> {
        let total: u64 = sysctl(c"hw.memsize", "memory size")?;
        let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: host_statistics64 writes at most <count> integers of the
        // statistics into <stats>, which holds them. libc marks its Mach
        // functions deprecated in favor of the mach2 crate; the call is the
        // same.
        #[allow(deprecated)]
        let status = unsafe {
            libc::host_statistics64(
                libc::mach_host_self(),
                libc::HOST_VM_INFO64,
                (&mut stats as *mut libc::vm_statistics64).cast(),
                &mut count,
            )
        };
        if status != libc::KERN_SUCCESS {
            fail!("reading this Mac's memory in use: host_statistics64 returned {status}");
        }
        // SAFETY: sysconf reads the page size and cannot fail on macOS.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        let pages = u64::from(stats.internal_page_count)
            .saturating_sub(u64::from(stats.purgeable_count))
            + u64::from(stats.wire_count)
            + u64::from(stats.compressor_page_count);
        Ok((total, pages * page))
    }

    /// The kernel's memory pressure level.
    pub fn pressure() -> Result<crate::host_memory::Pressure> {
        let level: libc::c_int = sysctl(
            c"kern.memorystatus_vm_pressure_level",
            "memory pressure level",
        )?;
        crate::host_memory::Pressure::from_level(level)
    }
}

#[cfg(target_os = "linux")]
mod os {
    use crate::fail;
    use crate::fail::Result;

    /// This host's memory and the memory in use, in bytes: MemTotal, and
    /// MemTotal less MemAvailable, the memory the kernel cannot give without
    /// swapping.
    pub fn total_and_used() -> Result<(u64, u64)> {
        let text = match std::fs::read_to_string("/proc/meminfo") {
            Ok(text) => text,
            Err(error) => fail!("reading /proc/meminfo: {error}"),
        };
        let kib = |key: &str| -> Result<u64> {
            let value = text.lines().find_map(|line| {
                line.strip_prefix(key)?
                    .strip_prefix(':')?
                    .trim()
                    .strip_suffix("kB")?
                    .trim()
                    .parse::<u64>()
                    .ok()
            });
            match value {
                Some(value) => Ok(value),
                None => fail!("/proc/meminfo has no {key}: {text:?}"),
            }
        };
        let total = kib("MemTotal")? * 1024;
        let available = kib("MemAvailable")? * 1024;
        Ok((total, total.saturating_sub(available)))
    }

    /// The pressure level judged from the memory available, as the probe
    /// script does (host_memory.rs `Pressure::of_available_percent`).
    pub fn pressure() -> Result<crate::host_memory::Pressure> {
        let (total, used) = total_and_used()?;
        let available_percent = total.saturating_sub(used) * 100 / total.max(1);
        Ok(crate::host_memory::Pressure::of_available_percent(
            available_percent,
        ))
    }
}

#[cfg(test)]
#[path = "host_room_tests.rs"]
mod tests;
