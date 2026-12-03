//! A host's memory, which the probe script (host.rs) reads: the kernel's
//! memory pressure level, the free share and swap in use, which health and
//! the host samples only report, and the memory the kernel can give without
//! swapping, which `read` reads with the memory of the host's jobs to decide
//! whether a host has the memory a job reserves (reservations.rs).

use std::collections::HashMap;

use crate::fail;
use crate::fail::Result;
use crate::host::{Host, Ssh};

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
            swap_used_mib: 0.0,
            available_kib: 32 * 1024 * 1024,
            pressure: Pressure::Normal,
        }
    }
}

/// What a host's memory has for the jobs builds places there
/// (reservations.rs).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    /// The memory the kernel can give without swapping, in KiB
    /// (`Memory::available_kib`), which leaves out what every running job's
    /// processes take.
    pub available_kib: u64,
    /// The memory each running job's processes take, in KiB, by the id of
    /// the job's reservation (job_memory.rs). A job whose processes take none
    /// yet has no entry.
    pub taken_kib: HashMap<String, u64>,
}

/// The memory <host> can give without swapping now and the memory its jobs
/// take, read in one call to the host, whose `builds` reads its jobs'
/// (job_memory.rs); this Mac reads its own jobs' itself. A test's stand-in
/// system has no memory of its own, so this Mac has room there for every
/// job's memory.
pub fn read(ssh: &Ssh, host: &Host) -> Result<Reading> {
    if host.target.is_none() && ssh.system().is_stand_in() {
        return Ok(Reading {
            available_kib: u64::MAX,
            taken_kib: HashMap::new(),
        });
    }
    let jobs = match host.target {
        None => String::new(),
        Some(_) => format!(
            "\n\"$HOME/.local/bin/builds\" {} || exit $?",
            crate::job_memory::COMMAND
        ),
    };
    let script = format!("{}\n{SCRIPT}{jobs}", crate::host_platform::SCRIPT);
    let what = format!("reading the memory of {}", crate::host::place(&host.name));
    let said = match crate::host::output_at(ssh, host, &script, &what) {
        Ok(said) => said,
        Err(error) => fail!("{error}"),
    };
    let memory = match Memory::parse(&said) {
        Ok(memory) => memory,
        Err(error) => fail!("{what}: {}", error.text()),
    };
    let taken_kib = match host.target {
        None => crate::job_memory::read()?,
        Some(_) => crate::job_memory::parse(&said)?,
    };
    Ok(Reading {
        available_kib: memory.available_kib,
        taken_kib,
    })
}

#[cfg(test)]
#[path = "host_memory_tests.rs"]
mod tests;
