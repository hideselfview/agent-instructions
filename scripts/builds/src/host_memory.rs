//! A host's memory, which the probe script (host.rs) reads: the kernel's
//! memory pressure level, the free share and swap in use, and its size, which
//! health and the host samples report, and this host's own pressure level
//! (`here`), by which its token pool hands out tokens (token_pool.rs).

use crate::fail;
use crate::fail::Result;

/// A host's memory pressure level, numbered 1, 2 and 4 as macOS's kernel
/// numbers its own (`kern.memorystatus_vm_pressure_level`); on Linux the
/// probe script judges it from the memory available (`SCRIPT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    Normal = 1,
    Warning = 2,
    Critical = 4,
}

impl Pressure {
    /// The level that the number <text> names; any other value fails and
    /// names it.
    pub fn parse(text: &str) -> Result<Pressure> {
        match text {
            "1" => Ok(Pressure::Normal),
            "2" => Ok(Pressure::Warning),
            "4" => Ok(Pressure::Critical),
            other => fail!(
                "the host's memory pressure level is {other:?}, not 1 (normal), 2 (warning) or 4 (critical)"
            ),
        }
    }

    /// The level that the kernel's number <level> names.
    #[cfg(target_os = "macos")]
    pub fn from_level(level: i32) -> Result<Pressure> {
        Pressure::parse(&level.to_string())
    }

    /// The level that <percent> of the memory available names on Linux,
    /// which reports none: warning under 10% and critical under 5%.
    pub fn of_available_percent(percent: u64) -> Pressure {
        match percent {
            0..5 => Pressure::Critical,
            5..10 => Pressure::Warning,
            _ => Pressure::Normal,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Pressure::Normal => "normal",
            Pressure::Warning => "warning",
            Pressure::Critical => "critical",
        }
    }
}

/// What a host's memory is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Memory {
    /// The share of memory free, 0 to 100: the share `memory_pressure` calls
    /// free on macOS, and MemAvailable's share of MemTotal on Linux.
    pub free_percent: u32,
    /// The memory the host has, in bytes.
    pub total_bytes: u64,
    /// The swap in use, in MiB.
    pub swap_used_mib: f64,
    pub pressure: Pressure,
    /// What macOS's compressor and swap have done; None on Linux.
    pub vm: Option<Vm>,
}

/// What `vm_stat` says of a Mac's compressor and swap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vm {
    /// The memory the compressor takes, in bytes: "Pages occupied by
    /// compressor" times the page size.
    pub compressor_bytes: u64,
    /// The pages the compressor holds, in bytes: "Pages stored in
    /// compressor" times the page size.
    pub compressed_bytes: u64,
    /// The pages swapped in and out since boot: "Swapins" plus "Swapouts".
    pub swapped_pages: u64,
}

/// Runs on the host (as part of the probe script, after the lines that set
/// `os`, host_platform.rs) to print the lines `Memory::parse` reads.
///
/// On macOS the kernel reports its own pressure level, `memory_pressure` the
/// free share, `vm_stat` the compressor's size and the pages swapped, and awk turns the unit of `vm.swapusage`'s used amount (K, M
/// or G) into MiB.
/// Linux reports no level of its own, so the script prints no level line:
/// the free share is /proc/meminfo's MemAvailable, the memory the kernel can
/// give without swapping, as a share of MemTotal, and `Memory::parse` judges
/// the level from it (`Pressure::of_available_percent`); SwapTotal less
/// SwapFree is the swap in use.
pub const SCRIPT: &str = r#"case "$os" in
Darwin)
  echo memory_free_percent=$(memory_pressure | awk '/free percentage/{gsub("%","",$NF); print $NF}')
  echo memory_bytes=$(sysctl -n hw.memsize)
  echo memory_pressure_level=$(sysctl -n kern.memorystatus_vm_pressure_level)
  vm_stat | awk -v size=$(sysctl -n hw.pagesize) '{n=$NF; gsub("[.]","",n)} /^Pages occupied by compressor/{o=n} /^Pages stored in compressor/{c=n} /^Swapins/{i=n} /^Swapouts/{u=n} END{print "compressor_bytes=" o*size; print "compressed_bytes=" c*size; print "swapped_pages=" i+u}'
  echo swap_used_mib=$(sysctl -n vm.swapusage | awk '{for(i=1;i<=NF;i++) if($i=="used"){v=$(i+2); u=substr(v,length(v)); n=substr(v,1,length(v)-1)+0; if(u=="G")n*=1024; else if(u=="K")n/=1024; printf "%.2f", n}}')
  ;;
*)
  awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2} /^SwapTotal:/{st=$2} /^SwapFree:/{sf=$2} END{p=int(a*100/t); print "memory_free_percent=" p; print "memory_bytes=" t*1024; printf "swap_used_mib=%.2f\n", (st-sf)/1024}' /proc/meminfo
  ;;
esac"#;

impl Memory {
    /// Reads the lines `SCRIPT` printed in <text> by a host that runs <os>.
    pub fn parse(text: &str, os: crate::host_platform::Os) -> Result<Memory> {
        let value = |key: &str| -> Result<&str> {
            match crate::host::answer_value(text, key) {
                Some(value) => Ok(value),
                None => fail!("the host's answer has no {key}: {text:?}"),
            }
        };
        let free = value("memory_free_percent")?;
        let Ok(free_percent) = free.parse::<u32>() else {
            fail!("the host's free memory is not a percentage: {free:?}");
        };
        let size = value("memory_bytes")?;
        let Ok(total_bytes) = size.parse::<u64>() else {
            fail!("the host's memory is not a number of bytes: {size:?}");
        };
        let swap = value("swap_used_mib")?;
        let Ok(swap_used_mib) = swap.parse::<f64>() else {
            fail!("the host's swap in use is not a number of MiB: {swap:?}");
        };
        // macOS reports its pressure level; Linux reports none, so the level
        // is judged from the free share.
        let pressure = match os {
            crate::host_platform::Os::Mac => Pressure::parse(value("memory_pressure_level")?)?,
            crate::host_platform::Os::Linux => {
                Pressure::of_available_percent(u64::from(free_percent))
            }
        };
        let number = |key: &str| -> Result<u64> {
            let text = value(key)?;
            match text.parse() {
                Ok(number) => Ok(number),
                Err(_) => fail!("the host's {key} is not a number: {text:?}"),
            }
        };
        // A Mac whose `vm_stat` printed no figures has no `Vm`.
        let vm = match (os, crate::host::answer_value(text, "compressor_bytes")) {
            (crate::host_platform::Os::Mac, Some(_)) => Some(Vm {
                compressor_bytes: number("compressor_bytes")?,
                compressed_bytes: number("compressed_bytes")?,
                swapped_pages: number("swapped_pages")?,
            }),
            _ => None,
        };
        Ok(Memory {
            free_percent,
            total_bytes,
            swap_used_mib,
            pressure,
            vm,
        })
    }

    /// `memory pressure normal, 85% free, swap 0M used`.
    pub fn text(&self) -> String {
        format!(
            "memory pressure {}, {}% free, swap {:.0}M used",
            self.pressure.word(),
            self.free_percent,
            self.swap_used_mib
        )
    }

    /// A host whose memory is at rest, for tests.
    #[cfg(test)]
    pub fn at_rest() -> Memory {
        Memory {
            free_percent: 80,
            total_bytes: 32 << 30,
            swap_used_mib: 0.0,
            pressure: Pressure::Normal,
            vm: None,
        }
    }
}

/// This host's memory pressure level now: on macOS the kernel's, on Linux
/// the level that the memory available gives (`Pressure::of_available_percent`).
pub fn here() -> Result<Pressure> {
    os::pressure()
}

#[cfg(target_os = "macos")]
mod os {
    use crate::fail;
    use crate::fail::Result;

    /// The kernel's memory pressure level.
    pub fn pressure() -> Result<super::Pressure> {
        let mut level: libc::c_int = 0;
        let mut size = std::mem::size_of::<libc::c_int>();
        // SAFETY: <level> is an int the size of <size>, which sysctlbyname
        // writes into.
        let read = unsafe {
            libc::sysctlbyname(
                c"kern.memorystatus_vm_pressure_level".as_ptr(),
                (&mut level as *mut libc::c_int).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 {
            fail!(
                "reading this Mac's memory pressure level: {}",
                std::io::Error::last_os_error()
            );
        }
        super::Pressure::from_level(level)
    }
}

#[cfg(target_os = "linux")]
mod os {
    use crate::fail;
    use crate::fail::Result;

    /// The level judged from MemAvailable's share of MemTotal, as the probe
    /// script judges it (`SCRIPT`).
    pub fn pressure() -> Result<super::Pressure> {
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
        let total = kib("MemTotal")?;
        let available = kib("MemAvailable")?;
        Ok(super::Pressure::of_available_percent(
            available * 100 / total.max(1),
        ))
    }
}

#[cfg(test)]
#[path = "host_memory_tests.rs"]
mod tests;
