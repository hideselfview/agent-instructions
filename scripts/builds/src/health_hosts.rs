//! The first lines of `builds health`: one for each build Mac, saying what
//! the Mac does now (its load against its cores, the cores builds has booked
//! there, its memory, its booted simulator devices and its three busiest
//! processes with whose each is), so a reader sees the Macs' real work beside
//! what builds thinks they do. Health prints these lines every time.

use crate::fail::Result;
use crate::host::{Host, Load, Probe};
use crate::host_scan::Scan;
use crate::places::Places;
use crate::stuck::{Top, top_by_cpu};

/// How many processes a line names.
const TOP: usize = 3;

/// What one host said about itself.
pub struct Facts {
    pub name: String,
    pub load: Load,
    /// The cores builds has reserved there.
    pub booked: u32,
    /// `Memory::text`.
    pub memory: String,
    /// The names of the simulator devices builds last saw booted.
    pub booted: Vec<String>,
    /// The busiest processes, or why they could not be read.
    pub top: std::result::Result<Vec<Top>, String>,
}

/// The line of one host's <facts>.
pub fn line(facts: &Facts) -> String {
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
    format!(
        "{}: load {:.1} on {} cores, {} cores booked, {}, {simulators}, {top}",
        facts.name, facts.load.one_minute, facts.load.cores, facts.booked, facts.memory
    )
}

/// One line for each of <hosts>, from its <probes> and <scans> (each in the
/// order of <hosts>) and the cores that builds has booked and the simulator
/// devices it last saw.
pub fn lines(
    places: &Places,
    hosts: &[Host],
    probes: &[std::result::Result<Probe, String>],
    scans: &[(Host, std::result::Result<Scan, String>)],
) -> Result<Vec<String>> {
    let booked = crate::reservations::read(places)?.reserved_on();
    let mut out = Vec::new();
    for (host, probe) in hosts.iter().zip(probes) {
        let probe = match probe {
            Ok(probe) => probe,
            Err(error) => {
                out.push(format!("{}: no answer: {error}", host.name));
                continue;
            }
        };
        let top = match scans.iter().find(|(scanned, _)| scanned.name == host.name) {
            Some((_, Ok(scan))) => Ok(top_by_cpu(&scan.rows, TOP)),
            Some((_, Err(error))) => Err(error.clone()),
            None => Err("no scan".to_string()),
        };
        let booted = crate::simulator_log::last_seen(places, &host.name)?
            .into_iter()
            .filter_map(|(name, booted)| booted.then_some(name))
            .collect();
        out.push(line(&Facts {
            name: host.name.clone(),
            load: Load {
                cores: probe.cores,
                one_minute: probe.load[0],
            },
            booked: booked.get(&host.name).copied().unwrap_or(0),
            memory: probe.memory.text(),
            booted,
            top,
        }));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "health_hosts_tests.rs"]
mod tests;
