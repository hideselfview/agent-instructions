//! The memory each job that builds placed on a host takes there now
//! (reservations.rs): the physical footprint of the processes whose
//! environment carries the job's reservation in `VARIABLE`, of their
//! descendants, and of the simulator devices they run in
//! (`BUILDS_SIMULATORS`), whose processes descend from the device's
//! `launchd_sim`. A process counts once for each job however many of these
//! lead to it. This Mac reads its own jobs here, and a host runs `builds
//! __job-memory`, which prints them, in the call that reads its memory
//! (host_memory.rs `read`).

use std::collections::HashMap;

use crate::fail::Result;
use crate::procs::{self, Processes};

/// The variable that names a job's reservation to the job's commands, which
/// pass it on to each process they start.
pub const VARIABLE: &str = "BUILDS_RESERVATION";

/// The command line word that makes builds print the memory of the host's
/// jobs (`cmd_print`).
pub const COMMAND: &str = "__job-memory";

/// The id of the job whose reservation a process with <environment> names, if
/// it names one.
pub fn job_id(environment: &[std::ffi::OsString]) -> Option<String> {
    procs::environment_value(environment, VARIABLE).map(|id| id.to_string_lossy().into_owned())
}

/// The processes whose environment names a job, by the job's id, and the
/// processes whose environment could not be read.
pub struct Scan {
    /// For each job, the pids of the processes that name it and the
    /// simulator devices (`BUILDS_SIMULATORS`) they run in.
    pub jobs: HashMap<String, (Vec<i32>, Vec<String>)>,
    unread: Vec<String>,
}

impl Scan {
    /// Says which processes' environment could not be read, and what that
    /// means for the caller: <consequence>.
    pub fn note_unread(&self, consequence: &str) {
        if !self.unread.is_empty() {
            crate::output::note(format!(
                "builds could not read the environment of the running processes {}, {consequence}",
                self.unread.join(", ")
            ));
        }
    }
}

/// The jobs the processes of this user in <processes> name.
pub fn scan(processes: &Processes) -> Scan {
    // SAFETY: getuid reads this process's user and cannot fail.
    let me = unsafe { libc::getuid() };
    let mut jobs: HashMap<String, (Vec<i32>, Vec<String>)> = HashMap::new();
    let mut unread: Vec<String> = Vec::new();
    // A process of another user keeps its environment from this one, and a
    // process that ended since the listing has none to read.
    for process in processes.list.iter().filter(|process| process.uid == me) {
        let Some(environment) = procs::environment(process.pid) else {
            if procs::runs(process.pid) {
                unread.push(process.pid.to_string());
            }
            continue;
        };
        let Some(id) = job_id(&environment) else {
            continue;
        };
        let (pids, devices) = jobs.entry(id).or_default();
        pids.push(process.pid);
        if let Some(udids) = procs::environment_value(&environment, crate::simulator::VARIABLES) {
            devices.extend(udids.to_string_lossy().split(',').map(str::to_string));
        }
    }
    Scan { jobs, unread }
}

/// The memory the jobs on this host take now, in KiB, by the reservation
/// that each names.
pub fn read() -> Result<HashMap<String, u64>> {
    let processes = Processes::read()?;
    let found = scan(&processes);
    found.note_unread("so their memory counts for no job");
    let jobs = found.jobs;
    // Each device's `launchd_sim` names the device's folder, which its udid
    // names, in its arguments.
    let launchers: Vec<(i32, String)> = processes
        .list
        .iter()
        .filter(|process| process.name == "launchd_sim")
        .filter_map(|process| Some((process.pid, procs::args(process.pid)?.join(" "))))
        .collect();
    Ok(jobs
        .into_iter()
        .map(|(id, (mut pids, devices))| {
            pids.extend(
                launchers
                    .iter()
                    .filter(|(_, args)| devices.iter().any(|udid| args.contains(udid.as_str())))
                    .map(|(pid, _)| *pid),
            );
            let bytes: u64 = processes
                .with_descendants(pids.into_iter())
                .into_iter()
                .filter_map(|pid| procs::usage(pid).map(|(_, bytes)| bytes))
                .sum();
            (id, bytes / 1024)
        })
        .collect())
}

/// The line that says job <id> takes <kib>, which `parse` reads.
fn line(id: &str, kib: u64) -> String {
    format!("job_memory_kib={id}:{kib}")
}

/// The memory of each job that the lines `builds __job-memory` printed in
/// <text> name, among other lines. A job line that names no number of KiB
/// fails.
pub fn parse(text: &str) -> Result<HashMap<String, u64>> {
    text.lines()
        .filter_map(|line| line.strip_prefix("job_memory_kib="))
        .map(|value| {
            let job = value
                .rsplit_once(':')
                .and_then(|(id, kib)| Some((id.to_string(), kib.parse().ok()?)));
            match job {
                Some(job) => Ok(job),
                None => crate::fail!("the host's memory of a job is not <id>:<KiB>: {value:?}"),
            }
        })
        .collect()
}

/// `builds __job-memory`: prints the memory of each job on this host.
pub fn cmd_print() -> Result<()> {
    for (id, kib) in read()? {
        crate::output::answer_line(line(&id, kib));
    }
    Ok(())
}

#[cfg(test)]
#[path = "job_memory_tests.rs"]
mod tests;
