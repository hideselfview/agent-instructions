//! The first lines of `builds health`: one for each build Mac, saying what
//! the Mac does now (its load against its cores and the room left, how many
//! of builds' jobs run there, its memory, its CPU use over the last 15 minutes
//! against the target, the simulator boots a step waited for, its booted
//! simulator devices and its three busiest processes with whose each is), so
//! a reader sees the Macs' real work beside what builds thinks they do.
//! Health prints these lines every time. `health_room` judges them.

use crate::fail::Result;
use crate::host::{Host, Load, Probe};
use crate::host_memory::{Memory, Pressure};
use crate::host_scan::Scan;
use crate::host_usage::Recent;
use crate::places::Places;
use crate::stuck::{Top, top_by_cpu};

/// How many processes a line names.
const TOP: usize = 3;

/// The share of its CPU each build Mac keeps in use while work waits, in
/// whole percent.
pub const CPU_TARGET: u32 = 70;

/// What one host said about itself.
#[derive(Clone, Debug)]
pub struct Facts {
    pub name: String,
    /// The cores and the 1-minute load average.
    pub load: Load,
    /// The 15-minute load average.
    pub load_15: f64,
    /// How many of builds' jobs run there (reservations.rs).
    pub jobs: usize,
    pub memory: Memory,
    /// The mean share of the CPU in use over the last 15 minutes and how
    /// many samples it comes from; None when the stores hold none.
    pub cpu: Option<(u32, usize)>,
    /// Whether the host measured no CPU use when health asked it just now.
    pub cpu_unmeasured: bool,
    /// How many simulator boots a step waited for in the last 15 minutes.
    pub boot_waits: usize,
    /// Why some of the stores' rows are missing from `cpu` and `boot_waits`:
    /// each store builds could not read.
    pub unread: Vec<String>,
    /// The names of the simulator devices builds last saw booted.
    pub booted: Vec<String>,
    /// The busiest processes, or why they could not be read.
    pub top: std::result::Result<Vec<Top>, String>,
}

/// One host's reading: its facts, or why it gave none.
pub enum Reading {
    Answered(Facts),
    Silent { name: String, error: String },
}

impl Facts {
    /// The cores that the 15-minute load leaves free (negative when it is
    /// over the cores).
    pub fn room_cores(&self) -> f64 {
        f64::from(self.load.cores) - self.load_15
    }

    /// The free memory in GiB.
    pub fn free_gib(&self) -> f64 {
        self.memory.total_bytes as f64 * f64::from(self.memory.free_percent)
            / 100.0
            / f64::from(1u32 << 30)
    }

    /// Whether the Mac has room for more work: 2 cores or more left by the
    /// 15-minute load, and memory under no pressure.
    pub fn has_room(&self) -> bool {
        self.room_cores() >= 2.0 && self.memory.pressure == Pressure::Normal
    }
}

/// The line of one host's <reading>.
pub fn line(reading: &Reading) -> String {
    let facts = match reading {
        Reading::Answered(facts) => facts,
        Reading::Silent { name, error } => return format!("{name}: no answer: {error}"),
    };
    let simulators = if facts.booted.is_empty() {
        "no simulator booted".to_string()
    } else {
        format!("simulators booted: {}", facts.booted.join(", "))
    };
    let top = match &facts.top {
        Ok(top) if top.is_empty() => "no process measured".to_string(),
        Ok(top) => format!(
            "busiest: {}",
            top.iter()
                .map(|top| format!("{:.0}% {} ({})", top.percent, top.program, top.owner))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Err(error) => format!("processes not read: {error}"),
    };
    let unread = facts.unread.join("; ");
    let cpu = match facts.cpu {
        Some((percent, _)) => {
            format!("CPU use {percent}% over 15 minutes (target {CPU_TARGET}%)")
        }
        None if facts.cpu_unmeasured => {
            format!("CPU use not measured: the host gave no figure just now (target {CPU_TARGET}%)")
        }
        None if facts.unread.is_empty() => {
            format!("CPU use not recorded yet (target {CPU_TARGET}%)")
        }
        None => format!("CPU use not read: {unread} (target {CPU_TARGET}%)"),
    };
    let boots = format!(
        "{} waited on a boot in 15 minutes{}",
        crate::text::counted(facts.boot_waits, "simulator step", "simulator steps"),
        if facts.unread.is_empty() {
            String::new()
        } else {
            format!(" in the stores that could be read ({unread})")
        }
    );
    format!(
        "{}: load {:.1} on {} cores, {:.1} over 15 minutes, room {:.1} cores, {}, {}, {:.1} GiB free, {cpu}, {boots}, {simulators}, {top}",
        facts.name,
        facts.load.one_minute,
        facts.load.cores,
        facts.load_15,
        facts.room_cores(),
        crate::text::counted(facts.jobs, "job running", "jobs running"),
        facts.memory.text(),
        facts.free_gib(),
    )
}

/// What each of <hosts> says of itself, from its <probes> and <scans> (each
/// in the order of <hosts>), what <recent> records of the last 15 minutes,
/// the jobs of builds that run there and the simulator devices it last saw.
pub fn readings(
    places: &Places,
    hosts: &[Host],
    probes: &[std::result::Result<Probe, String>],
    scans: &[(Host, std::result::Result<Scan, String>)],
    recent: &Recent,
) -> Result<Vec<Reading>> {
    let jobs = crate::reservations::read(places)?.jobs_on();
    let mut out = Vec::new();
    for (host, probe) in hosts.iter().zip(probes) {
        let probe = match probe {
            Ok(probe) => probe,
            Err(error) => {
                out.push(Reading::Silent {
                    name: host.name.clone(),
                    error: error.clone(),
                });
                continue;
            }
        };
        let top = match scans.iter().find(|(scanned, _)| scanned.name == host.name) {
            Some((_, Ok(scan))) => Ok(top_by_cpu(
                &scan.rows,
                TOP,
                host.target.is_none().then_some(places.root.as_path()),
            )),
            Some((_, Err(error))) => Err(error.clone()),
            None => Err("no scan".to_string()),
        };
        let booted = crate::simulator_log::last_seen(places, &host.name)?
            .into_iter()
            .filter_map(|device| device.booted.then_some(device.name))
            .collect();
        out.push(Reading::Answered(Facts {
            name: host.name.clone(),
            load: Load {
                cores: probe.cores,
                one_minute: probe.load[0],
            },
            load_15: probe.load[2],
            jobs: jobs.get(&host.name).copied().unwrap_or(0),
            memory: probe.memory,
            cpu: recent.cpu.get(&host.name).copied(),
            boot_waits: recent.boot_waits.get(&host.name).copied().unwrap_or(0),
            unread: recent.unread.clone(),
            cpu_unmeasured: probe.cpu_used_percent.is_none(),
            booted,
            top,
        }));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "health_hosts_tests.rs"]
pub mod tests;
