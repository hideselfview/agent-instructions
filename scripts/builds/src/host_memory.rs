//! A host's memory pressure, which `builds health` reports next to the load:
//! a host can show a load inside its band while it swaps, and every build on
//! it then slows down. The probe script (host.rs) prints the values here: the
//! kernel's memory pressure level, which decides whether the host is over its
//! band, the free share and swap in use, which `builds health` only reports
//! (macOS keeps swap allocated long after pressure ends), and the memory the
//! kernel can give without swapping, which decides whether a host has the
//! memory a job reserves (reservations.rs).

use std::ops::ControlFlow;

use crate::fail;
use crate::fail::Result;
use crate::host::{Host, Ssh, place};
use crate::host_display::{Wait, WaitReason};
use crate::host_hold::Hold;
use crate::lock::Ran;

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
    fn parse(text: &str) -> Result<Pressure> {
        match text {
            "1" => Ok(Pressure::Normal),
            "2" => Ok(Pressure::Warning),
            "4" => Ok(Pressure::Critical),
            other => fail!(
                "the host's memory pressure level is {other:?}, not 1 (normal), 2 (warning) or 4 (critical)"
            ),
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
    /// The swap in use, in MiB.
    pub swap_used_mib: f64,
    /// The memory the kernel can give without swapping, in KiB: on macOS the
    /// free pages, the file-backed pages, whose contents it drops and reads
    /// again from their files, and the purgeable pages, which apps marked as
    /// memory it may drop; MemAvailable on Linux. On macOS this leaves out
    /// the inactive pages of apps' own memory, which the kernel frees only by
    /// compressing or swapping them, and which `memory_pressure` counts as
    /// free.
    pub available_kib: u64,
    pub pressure: Pressure,
    /// How many MiB the swap in use grew over the last
    /// `swap_readings::WINDOW_SECONDS` seconds, as the earlier probes of the
    /// host said (host.rs `probe`); None for a reading that no probe of the
    /// host's history has measured, which `short` takes as no growth known.
    pub swap_grew_mib: Option<f64>,
}

/// How many MiB the swap must grow over the window for the host to count as
/// running more than its memory takes. The kernel's pressure level reports
/// the shortage only once it hurts; a swap that grows says the host is
/// already past what its memory takes.
pub const SWAP_GROWTH_MIB: f64 = 256.0;

/// Why a host's memory is too short for new work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Short {
    /// The kernel reports pressure at warning or critical.
    Pressure(Pressure),
    /// The swap in use grew by this many MiB over the window.
    SwapGrowing(f64),
}

impl Short {
    /// What holds a step, without the figures that change with each reading,
    /// so a hold that goes on reads as one: `its swap in use is growing`.
    pub fn hold_words(&self) -> String {
        match self {
            Short::Pressure(_) => self.words(),
            Short::SwapGrowing(_) => "its swap in use is growing".to_string(),
        }
    }

    /// `its memory pressure is warning`, after the host's name.
    pub fn words(&self) -> String {
        match self {
            Short::Pressure(level) => format!("its memory pressure is {}", level.word()),
            Short::SwapGrowing(mib) => format!(
                "its swap in use grew {mib:.0}M in the last {} minutes",
                crate::swap_readings::WINDOW_SECONDS / 60
            ),
        }
    }
}

/// Runs on the host (as part of the probe script, after the lines that set
/// `os`, host_platform.rs) to print the lines `Memory::parse` reads.
///
/// On macOS the kernel reports its own pressure level, `memory_pressure` the
/// free share, and awk turns the unit of `vm.swapusage`'s used amount (K, M
/// or G) into MiB, and the page counts of `Memory::available_kib` into KiB.
/// Linux reports no level of its own, so the script judges one from
/// /proc/meminfo's MemAvailable, the memory the kernel can give without
/// swapping: warning under 10% of MemTotal and critical under 5%, with that
/// share as the free share, MemAvailable as the memory available, and
/// SwapTotal less SwapFree as the swap in use.
pub const SCRIPT: &str = r#"case "$os" in
Darwin)
  echo memory_free_percent=$(memory_pressure | awk '/free percentage/{gsub("%","",$NF); print $NF}')
  echo memory_pressure_level=$(sysctl -n kern.memorystatus_vm_pressure_level)
  echo swap_used_mib=$(sysctl -n vm.swapusage | awk '{for(i=1;i<=NF;i++) if($i=="used"){v=$(i+2); u=substr(v,length(v)); n=substr(v,1,length(v)-1)+0; if(u=="G")n*=1024; else if(u=="K")n/=1024; printf "%.2f", n}}')
  echo memory_available_kib=$(sysctl -n hw.pagesize vm.page_free_count vm.page_pageable_external_count vm.page_purgeable_count | awk 'NR==1{size=$1} NR>1{pages+=$1} END{printf "%d", pages*size/1024}')
  ;;
*)
  awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2} /^SwapTotal:/{st=$2} /^SwapFree:/{sf=$2} END{p=int(a*100/t); l=1; if(p<10)l=2; if(p<5)l=4; print "memory_free_percent=" p; print "memory_available_kib=" a; print "memory_pressure_level=" l; printf "swap_used_mib=%.2f\n", (st-sf)/1024}' /proc/meminfo
  ;;
esac"#;

impl Memory {
    /// Reads the lines `SCRIPT` printed in <text>.
    pub fn parse(text: &str) -> Result<Memory> {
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
        let swap = value("swap_used_mib")?;
        let Ok(swap_used_mib) = swap.parse::<f64>() else {
            fail!("the host's swap in use is not a number of MiB: {swap:?}");
        };
        let available = value("memory_available_kib")?;
        let Ok(available_kib) = available.parse::<u64>() else {
            fail!("the host's memory available is not a number of KiB: {available:?}");
        };
        let level = value("memory_pressure_level")?;
        let pressure = Pressure::parse(level)?;
        Ok(Memory {
            free_percent,
            swap_used_mib,
            available_kib,
            pressure,
            swap_grew_mib: None,
        })
    }

    /// Whether the kernel reports memory pressure at warning or critical.
    /// `builds health` counts such a host as over its load band, whatever its
    /// load.
    pub fn under_pressure(&self) -> bool {
        self.pressure != Pressure::Normal
    }

    /// Why the host takes no new app build step and no new cargo run: the
    /// kernel reports pressure at warning or critical, or the swap in use
    /// grew over the last minutes. Both say the host runs more than its
    /// memory takes, which ends in macOS's low-memory panel over the apps
    /// (host_display.rs `LoginWindowDialog`).
    pub fn short(&self) -> Option<Short> {
        if self.under_pressure() {
            return Some(Short::Pressure(self.pressure));
        }
        self.swap_grew_mib
            .filter(|grew| *grew >= SWAP_GROWTH_MIB)
            .map(Short::SwapGrowing)
    }

    /// This reading with the growth of the swap of host <host> over the last
    /// minutes, as the readings under <home> say, after adding this reading
    /// to them (`swap_readings::note`).
    pub fn noting_swap(mut self, home: &std::path::Path, host: &str, now: i64) -> Result<Memory> {
        self.swap_grew_mib = Some(crate::swap_readings::note(
            home,
            host,
            now,
            self.swap_used_mib,
        )?);
        Ok(self)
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
            swap_used_mib: 0.0,
            available_kib: 32 * 1024 * 1024,
            pressure: Pressure::Normal,
            swap_grew_mib: None,
        }
    }
}

/// How often a step held for memory, or a job that waits for a host's memory
/// to reserve (reservations.rs), reads the host's memory again.
pub const MEMORY_POLL_SECONDS: u64 = 15;

/// Holds a step while <host>'s memory is short (`Memory::short`) and
/// returns true once it is not, as `wait_until_ready` holds a step for the
/// display: <read> says the memory, <announce> and <record> get each change,
/// and <wait> blocks between readings and says a takeover stopped the build.
/// Returns false as soon as <wait> says so.
pub fn hold_for_memory(
    host: &Host,
    read: &dyn Fn() -> std::result::Result<Memory, String>,
    announce: &dyn Fn(&str),
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
    wait: &dyn Fn() -> Result<Ran>,
) -> Result<bool> {
    let name = &host.name;
    let ready = crate::host_hold::hold_until_ready(
        &format!("{}'s memory", place(name)),
        &|| match read() {
            Ok(memory) => Ok(match memory.short() {
                None => ControlFlow::Break(()),
                Some(short) => ControlFlow::Continue(vec![WaitReason::MemoryShort {
                    why: short.hold_words(),
                }]),
            }),
            Err(error) => fail!("{error}"),
        },
        &|reasons| {
            format!(
                "waiting for {} to start the step, since {}",
                place(name),
                WaitReason::join_words(reasons)
            )
        },
        announce,
        &|holds| {
            record(holds.map(|hold| Hold {
                what: Wait::on(host, hold.what.clone()),
                since: hold.since,
            }))
        },
        &format!("{} has memory free again", place(name)),
        wait,
    )?;
    Ok(ready.is_some())
}

/// `hold_for_memory` with <host>'s own memory (host.rs `read_memory`),
/// reading again every `MEMORY_POLL_SECONDS` seconds.
pub fn hold_for_host_memory(
    places: &crate::places::Places,
    ssh: &Ssh,
    host: &Host,
    record: &dyn Fn(Option<Hold<Wait>>) -> Result<()>,
) -> Result<bool> {
    // A test's stand-in system has no memory of its own, and this Mac's
    // would decide whether the test's steps start.
    if host.target.is_none() && ssh.system().is_stand_in() {
        return Ok(true);
    }
    hold_for_memory(
        host,
        &|| crate::host::read_memory(places, ssh, host),
        &|words| crate::output::note(words),
        record,
        &|| {
            std::thread::sleep(std::time::Duration::from_secs(MEMORY_POLL_SECONDS));
            Ok(Ran::Finished)
        },
    )
}

/// The memory <host> can give without swapping now, in KiB
/// (`Memory::available_kib`, host.rs `read_memory`): what the ledger counts
/// a host's free memory from (reservations.rs). A test's stand-in system has
/// no memory of its own, so this Mac has room there for every job's memory.
pub fn available_kib(places: &crate::places::Places, ssh: &Ssh, host: &Host) -> Result<u64> {
    if host.target.is_none() && ssh.system().is_stand_in() {
        return Ok(u64::MAX);
    }
    match crate::host::read_memory(places, ssh, host) {
        Ok(memory) => Ok(memory.available_kib),
        Err(error) => fail!("{error}"),
    }
}

#[cfg(test)]
#[path = "host_memory_tests.rs"]
mod tests;
