//! The other hosts' load: each host builds can run a job on besides this Mac,
//! with its cores and the load averages it said when asked (the dashboard
//! draws them as it draws this Mac's). The daemon asks on a clock of its own:
//! asking a host takes an ssh round trip, and a host that does not answer
//! takes ten seconds to give up.

use serde::Serialize;

use crate::fail::Result;
use crate::host::{self, Ssh};
use crate::places::Places;

/// A host's memory as the dashboard's host row shows it.
#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct MemoryPage {
    /// The kernel's pressure level: normal, warning or critical.
    pub pressure: String,
    pub total_bytes: u64,
    /// The swap in use, in MiB.
    pub swap_used_mib: f64,
    /// The memory the macOS compressor takes; None when `vm_stat` printed
    /// no figures.
    pub compressor_bytes: Option<u64>,
    /// The pages the compressor holds, in bytes; None when `vm_stat`
    /// printed no figures.
    pub compressed_bytes: Option<u64>,
    /// The pages swapped in and out per second over the last minute (the
    /// daemon fills it from the samples it kept: `swap_rate`); None until
    /// the daemon has two samples that have the figures.
    pub swapping_per_second: Option<f64>,
    /// The pages swapped since boot at this reading, which the rate comes
    /// from; the page does not read it.
    #[serde(skip)]
    pub swapped_pages: Option<u64>,
}

impl MemoryPage {
    pub fn of(memory: &crate::host_memory::Memory) -> MemoryPage {
        MemoryPage {
            pressure: memory.pressure.word().to_string(),
            total_bytes: memory.total_bytes,
            swap_used_mib: memory.swap_used_mib,
            compressor_bytes: memory.vm.map(|vm| vm.compressor_bytes),
            compressed_bytes: memory.vm.map(|vm| vm.compressed_bytes),
            swapping_per_second: None,
            swapped_pages: memory.vm.map(|vm| vm.swapped_pages),
        }
    }
}

/// How long a host's swap samples are kept, in seconds: a minute and a bit.
pub const SWAP_SECONDS: i64 = 75;

/// Adds the reading <pages> (pages swapped since boot) at <now> to <samples>
/// and returns the pages swapped per second since the oldest sample of the
/// last minute; None until a second sample, and after a reboot (the count
/// went down).
pub fn swap_rate(
    samples: &mut std::collections::VecDeque<(i64, u64)>,
    now: i64,
    pages: u64,
) -> Option<f64> {
    if samples.back().is_some_and(|(_, last)| *last > pages) {
        samples.clear();
    }
    samples.push_back((now, pages));
    while samples
        .front()
        .is_some_and(|(at, _)| *at < now - SWAP_SECONDS)
    {
        samples.pop_front();
    }
    let (first_at, first) = *samples.front()?;
    (now > first_at).then(|| (pages - first) as f64 / (now - first_at) as f64)
}

/// One host's load card.
#[derive(Clone, Debug, PartialEq, Serialize, serde::Deserialize)]
pub struct HostPage {
    pub name: String,
    pub cores: u32,
    /// The 1, 5 and 15-minute load averages; None when the host did not
    /// answer.
    pub load: Option<[f64; 3]>,
    /// The host's memory; None when the host did not answer.
    pub memory: Option<MemoryPage>,
    /// The kibibytes free on the host's disk, which its probe reports; None
    /// when the host did not answer.
    pub free_kib: Option<u64>,
    /// (seconds since 1970, 1-minute load) for the last ten minutes. The
    /// daemon fills it as it asks; `read` leaves it empty.
    pub history: Vec<(i64, f64)>,
    /// What went wrong asking, when the host did not answer.
    pub unreachable: Option<String>,
    /// What git printed when it failed on a host that answered: the host
    /// refuses every job.
    pub refuses: Option<String>,
}

/// Asks every host besides this Mac about itself.
pub fn read(places: &Places, ssh: &Ssh) -> Result<Vec<HostPage>> {
    let others = host::all(places)?
        .into_iter()
        .filter(|host| host.target.is_some())
        .collect();
    Ok(host::probe_all(ssh, others)
        .into_iter()
        .map(|(host, probe)| HostPage {
            load: probe.as_ref().ok().map(|probe| probe.load),
            memory: probe
                .as_ref()
                .ok()
                .map(|probe| MemoryPage::of(&probe.memory)),
            free_kib: probe.as_ref().ok().map(|probe| probe.free_kib),
            history: Vec::new(),
            unreachable: probe.as_ref().err().cloned(),
            refuses: probe
                .as_ref()
                .ok()
                .and_then(|probe| probe.git_fails.clone()),
            name: host.name,
            cores: host.cores,
        })
        .collect())
}

#[cfg(test)]
#[path = "hosts_tests.rs"]
mod tests;
