//! Whether the build hosts' cores do the work that waits. While the queue
//! holds open work, every build host is busy: a host under its band then
//! means something holds the work back, whether the items run, are ready or
//! wait, and `builds health` lists such a host under "needs action" with the
//! queue's counts, so that the coordinator finds what holds the work and
//! fixes it (`builds help workflow`, DISPATCH). While every host that takes
//! cargo work is over its band, the coordinator starts nothing new, except
//! items of project builds, and health lists each host over its band. A host
//! over its band holds nothing back while another host that takes cargo work
//! is under its band, because `builds cargo` sends the work there.
//!
//! A host's band is the one `builds host band` set (host_band.rs), or the
//! shares of its cores when it has none. A host whose kernel reports memory
//! pressure at warning or critical is over its band whatever its load
//! (host_memory.rs), and its line says its memory next to its load.
//!
//! A host whose CPU sits under SATURATED_IDLE_PERCENT idle (host_scan.rs
//! reads it over one second) has no room, whatever its load: processes that
//! wait on the disk or on a lock add to the load average without using a
//! core, so a load under the band does not mean that cores sit idle. Such a
//! host is never under its band, and while the queue holds open work its line
//! says it has no room in place of what to find. Each line says the host's
//! idle share next to its load.
//!
//! Both judge the 5-minute load average: health runs every 5 minutes, and the
//! 1-minute average rises and falls with each build's steps.

use crate::health::Advice;
use crate::host::{Host, PassedOver, Probe};
use crate::lists::Audience;
use crate::lists::derive::ItemState;
use crate::lists::store::Loaded;

/// A host whose CPU sits idle less than this share, as a percentage, has no
/// room for more work.
pub const SATURATED_IDLE_PERCENT: f64 = 5.0;

/// A host as health measures it: what its probe said, and the share of its
/// CPU that sat idle, as a percentage (host_scan.rs), or why health could not
/// read either.
pub struct Measured {
    pub host: Host,
    pub probe: std::result::Result<Probe, String>,
    pub idle: std::result::Result<f64, String>,
}

impl Measured {
    /// Whether the host's CPU sits under SATURATED_IDLE_PERCENT idle.
    fn saturated(&self) -> bool {
        self.idle
            .as_ref()
            .is_ok_and(|idle| *idle < SATURATED_IDLE_PERCENT)
    }

    /// `CPU 0% idle`, or why health could not read it.
    fn idle_text(&self) -> String {
        match &self.idle {
            Ok(idle) => format!("CPU {idle:.0}% idle"),
            Err(error) => format!("CPU idle share unknown ({error})"),
        }
    }
}

/// The coordinator's open items, by what each does now: an agent runs it, it
/// can start (`builds next`), or it waits. Backlog items and the design
/// session's items are left out, since no coordinator starts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Queue {
    pub running: usize,
    pub ready: usize,
    pub waiting: usize,
}

impl Queue {
    fn open(&self) -> usize {
        self.running + self.ready + self.waiting
    }

    /// `the queue holds 3 open items (2 running, 1 waiting)`, naming only the
    /// states some item is in.
    fn text(&self) -> String {
        let states: Vec<String> = [
            (self.running, "running"),
            (self.ready, "ready"),
            (self.waiting, "waiting"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, state)| format!("{count} {state}"))
        .collect();
        format!(
            "the queue holds {} ({})",
            crate::text::counted(self.open(), "open item", "open items"),
            states.join(", ")
        )
    }
}

/// What an idle host's line tells the coordinator to do.
const FIND: &str = "find what holds the work back and fix it (builds help workflow, DISPATCH)";

/// The lines for <hosts> while <queue> holds the coordinator's open items:
/// each host that did not answer, each host over its band, and each host
/// under its band while the queue holds open work. A host that `builds
/// cargo` can give work to (`host::takes_cargo`, with <floor_kib> of free
/// disk) gets the line that says to find what holds the work back when its
/// CPU has room, and the line that says it has none when its CPU is
/// saturated; any other gets the reason `builds cargo` passes it over and the
/// fix, because agents started for its cores would build elsewhere.
pub fn findings(hosts: &[Measured], queue: Queue, floor_kib: u64) -> Vec<Advice> {
    let open = queue.open() > 0;
    let mut found = Vec::new();
    // The hosts `builds cargo` can give work to whose 5-minute load is under
    // their band and whose CPU has room, each with its place: while one
    // exists, the others' load holds back nothing, since `builds cargo` sends
    // the work there.
    let roomy: Vec<(&str, String)> = hosts
        .iter()
        .filter_map(|measured| {
            let Measured { host, probe, .. } = measured;
            let answer = probe.as_ref().ok()?;
            let idle = !over(host, answer)
                && !measured.saturated()
                && answer.load[1] < host.band_for(answer.cores).low;
            (idle && crate::host::takes_cargo(host, probe, floor_kib).is_ok())
                .then(|| (host.name.as_str(), crate::host::place(&host.name)))
        })
        .collect();
    for measured in hosts {
        let Measured { host, probe, .. } = measured;
        let answer = match probe {
            Ok(answer) => answer,
            Err(error) => {
                found.push(Advice::said(format!(
                    "{} did not say its load, so health cannot tell whether it is under or over its band: {error}",
                    crate::host::place(&host.name)
                )));
                continue;
            }
        };
        let five = answer.load[1];
        let band = host.band_for(answer.cores);
        let load = format!(
            "its 5-minute load is {five:.1} on {} cores, against a band of {}; {}; {}",
            answer.cores,
            band.text(),
            measured.idle_text(),
            answer.memory.text()
        );
        let place = crate::host::place(&host.name);
        // What holds the host back, said after its place, when it may not
        // take more work: over its band, or with no room on its CPU.
        let held = if over(host, answer) {
            Some(if answer.memory.under_pressure() && five <= band.high {
                "is under memory pressure, which puts it over its band whatever its load"
                    .to_string()
            } else {
                "is over its band".to_string()
            })
        } else if let Some(short) = answer.memory.short() {
            Some(format!(
                "takes no new app build step or cargo run, since {}",
                short.words()
            ))
        } else if open && five < band.low && measured.saturated() {
            Some(format!(
                "is under its band by load, but its CPU sits under {SATURATED_IDLE_PERCENT:.0}% idle, so it has no room while {}",
                queue.text()
            ))
        } else {
            None
        };
        if let Some(why) = held {
            let elsewhere: Vec<&str> = roomy
                .iter()
                .filter(|(name, _)| *name != host.name)
                .map(|(_, place)| place.as_str())
                .collect();
            found.push(Advice::said(if elsewhere.is_empty() {
                format!(
                    "{place} {why}: {load}; start nothing new, except builds items, which this does not hold back"
                )
            } else {
                format!(
                    "{place} {why}: {load}; builds cargo sends its work to {}, which is under its band, so this holds nothing back",
                    elsewhere.join(" and ")
                )
            }));
        } else if open && five < band.low {
            let items = queue.text();
            match crate::host::takes_cargo(host, probe, floor_kib) {
                Ok(_) => found.push(Advice::said(format!(
                    "{place} is under its band while {items}: {load}; {FIND}"
                ))),
                Err(why) => found.push(passed_over(&place, &items, &why)),
            }
        }
    }
    found
}

/// One repo's lane whose app builds wait in line: the builds that wait and
/// the app checkouts the lane has on this Mac.
pub struct LaneWait {
    pub repo: String,
    pub lane: crate::lane::Lane,
    pub waiting: usize,
    pub on_this_mac: usize,
}

/// The lines for the lanes of <lanes> whose app builds wait while this Mac
/// has CPU room and every other measured host has none (over its band or
/// saturated): the builds queue on a full host while this Mac idles. Each
/// line names why builds places no checkout here, which is the disk when this
/// Mac's free space is under the floor plus what a checkout of the lane
/// adds (lane_size.rs `grow_here`): the build folders of the worktrees take the
/// rest, and `builds prune` deletes those of worktrees no agent works in.
pub fn app_imbalance(hosts: &[Measured], lanes: &[LaneWait], floor_kib: u64) -> Vec<Advice> {
    let Some(here) = hosts.iter().find(|m| m.host.name == crate::host::LOCAL) else {
        return Vec::new();
    };
    let Ok(answer) = &here.probe else {
        return Vec::new();
    };
    if answer.free_cores() < crate::lane_size::FREE_CORES
        || here.saturated()
        || over(&here.host, answer)
    {
        return Vec::new();
    }
    let others_full = hosts
        .iter()
        .filter(|m| m.host.name != crate::host::LOCAL)
        .all(|m| match &m.probe {
            Ok(probe) => over(&m.host, probe) || m.saturated(),
            Err(_) => true,
        });
    if !others_full {
        return Vec::new();
    }
    let mut found = Vec::new();
    for lane in lanes.iter().filter(|lane| lane.waiting > 0) {
        let needs = floor_kib + crate::lane_size::checkout_kib(lane.lane);
        let cause = if answer.free_kib < needs {
            format!(
                "this Mac's build volume has {} free, under the floor of {} plus the {} that a checkout of the {} lane adds, so builds places none here; the build folders of the worktrees take the rest",
                crate::text::human(answer.free_kib),
                crate::text::human(floor_kib),
                crate::text::human(crate::lane_size::checkout_kib(lane.lane)),
                lane.lane.word()
            )
        } else {
            format!(
                "this Mac has {} of disk free and {:.1} cores free, so the next app build that would wait adds a checkout here",
                crate::text::human(answer.free_kib),
                answer.free_cores()
            )
        };
        let said = format!(
            "app builds: {} of {}'s {} lane wait in line while this Mac has {:.1} cores free and the other hosts have none, and the lane has {} here; {cause}",
            crate::text::counted(lane.waiting, "build", "builds"),
            lane.repo,
            lane.lane.word(),
            answer.free_cores(),
            crate::text::counted(lane.on_this_mac, "checkout", "checkouts")
        );
        found.push(if answer.free_kib < needs {
            Advice::run(
                format!("{said}. Delete the idle build folders with"),
                "builds prune".to_string(),
            )
        } else {
            Advice::said(said)
        });
    }
    found
}

/// Whether <host> is over its band: its 5-minute load is above the band's
/// high end, or the kernel reports memory pressure at warning or critical.
fn over(host: &Host, answer: &Probe) -> bool {
    answer.load[1] > host.band_for(answer.cores).high || answer.memory.under_pressure()
}

/// The line for an idle host that `builds cargo` passes over for <why>
/// (`host::takes_cargo`), with the fix for that reason: agents started for its
/// cores would build elsewhere, so health says what keeps work off it.
fn passed_over(place: &str, items: &str, why: &PassedOver) -> Advice {
    let said =
        format!("{place} is under its band while {items}, but builds cargo passes it over: {why}");
    match why {
        PassedOver::UnderFloor { .. } => Advice::run(
            format!("{said}. Free disk there (builds help, DISK), starting with"),
            "builds prune".to_string(),
        ),
        PassedOver::GitFails { host, .. } => Advice::said(format!("{said}. Fix git on {host}")),
        PassedOver::NoSpeed { .. }
        | PassedOver::Unreachable { .. }
        | PassedOver::MemoryShort { .. } => Advice::said(said),
    }
}

/// The coordinator's open items in every project whose store loads.
/// `lists::running::findings` names each store that fails to load.
pub fn queue(loaded: &std::result::Result<Vec<Loaded>, String>) -> Queue {
    let mut queue = Queue::default();
    let stores = loaded.iter().flatten();
    for lists in stores.filter_map(|store| store.lists.as_ref().ok()) {
        for item in lists
            .items
            .iter()
            .filter(|item| item.r#for == Audience::Coordinator)
        {
            match crate::lists::derive::item_state(lists, item) {
                ItemState::Running => queue.running += 1,
                ItemState::Ready => queue.ready += 1,
                ItemState::Waiting => queue.waiting += 1,
                ItemState::Backlog | ItemState::DesignSession => {}
            }
        }
    }
    queue
}

#[cfg(test)]
#[path = "host_load_tests.rs"]
mod tests;
