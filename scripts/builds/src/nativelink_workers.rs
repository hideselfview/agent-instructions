//! The NativeLink scheduler's workers, as the scheduler's admin endpoint
//! lists them (nativelink_admin.rs). The 1.9.4 binary serves the list on the
//! workers' port at `/admin/scheduler/<scheduler>/workers`, as JSON: one
//! object per connected worker, with its id, its running actions, its slots
//! and its properties. `builds host list` shows one line for each worker of
//! each Mac, and an install reads how many actions a worker runs before it
//! drains it (nativelink_service.rs).

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use crate::fail::{Context, Result};

/// The endpoint's path, under the scheduler's name in the server's config
/// (nativelink/server.json5.in).
pub const PATH: &str = "/admin/scheduler/MAIN/workers";

/// A property a worker counts: an action that asks for N of it takes N while
/// it runs (nativelink/server.json5.in, `minimum`).
#[derive(Clone, Copy, Debug)]
pub struct Counted {
    pub name: &'static str,
    /// What one of it is called, and more than one.
    pub one: &'static str,
    pub many: &'static str,
}

impl Counted {
    /// <count> of it in words: `10 cores`.
    pub fn words(self, count: u64) -> String {
        format!("{count} {}", if count == 1 { self.one } else { self.many })
    }
}

/// The properties a worker counts.
pub const COUNTED: [Counted; 3] = [
    Counted {
        name: "cpu_count",
        one: "core",
        many: "cores",
    },
    Counted {
        name: "simulator",
        one: "simulator",
        many: "simulators",
    },
    Counted {
        name: "display",
        one: "display",
        many: "displays",
    },
];

/// The properties the scheduler matches exactly: an action runs only on a
/// worker that offers the same value (nativelink/server.json5.in). The
/// scheduler matches no other property that an action asks for, such as
/// `signing` and `host`.
pub const EXACT: [&str; 4] = ["OSFamily", "cpu_arch", "xcode_build", "pool"];

/// The properties of <properties> that the scheduler matches (`EXACT`,
/// `COUNTED`).
pub fn matched(properties: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    properties
        .iter()
        .filter(|(name, _)| {
            EXACT.contains(&name.as_str())
                || COUNTED.iter().any(|counted| counted.name == name.as_str())
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// Whether what <offered> offers covers what <asks> asks for: the same value
/// of each exact property, and at least the count of each counted one. A
/// count that is no number cannot come from the scheduler, which parses each
/// counted value as a number, and `parse` of the workers and the queue refuse
/// one (`require_counts`).
pub fn offers(offered: &BTreeMap<String, String>, asks: &BTreeMap<String, String>) -> bool {
    asks.iter().all(|(name, value)| {
        if EXACT.contains(&name.as_str()) {
            offered.get(name) == Some(value)
        } else if COUNTED.iter().any(|counted| counted.name == name.as_str()) {
            match (value.parse::<u64>(), offered.get(name)) {
                (Ok(asked), None) => asked == 0,
                (Ok(asked), Some(has)) => has.parse::<u64>().is_ok_and(|has| asked <= has),
                (Err(_), _) => false,
            }
        } else {
            true
        }
    })
}

/// Fails when a counted property of <properties> has a value that is no
/// number, naming it: the scheduler declares them `minimum`, which takes
/// numbers only, so such a value means the answer is not what builds reads.
pub fn require_counts(properties: &BTreeMap<String, String>, whose: &str) -> Result<()> {
    for counted in COUNTED {
        if let Some(value) = properties.get(counted.name)
            && value.parse::<u64>().is_err()
        {
            crate::fail!(
                "the NativeLink scheduler lists {whose} with {} {value:?}, which is no count",
                counted.name
            );
        }
    }
    Ok(())
}

/// One worker as the endpoint lists it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Worker {
    /// The worker's config's name prefix, `<host>-`, and a uuid the
    /// scheduler gives it.
    pub id: String,
    pub running_actions: u64,
    /// Its slots: how many actions it runs at once.
    pub max_inflight_tasks: u64,
    /// Whether it takes no new action, as after a SIGINT, until it exits.
    pub is_draining: bool,
    /// What it offers in all.
    pub platform_properties: BTreeMap<String, String>,
    /// What it has left: a counted property's count less what its running
    /// actions take.
    pub available_platform_properties: BTreeMap<String, String>,
}

impl Worker {
    /// The name its config gives it (`Role::worker_name`), which the
    /// scheduler's id of it adds a dash and a uuid to; None for an id with
    /// no uuid at its end.
    pub fn name(&self) -> Option<&str> {
        let (name, uuid) = self.id.split_at_checked(self.id.len().checked_sub(37)?)?;
        let uuid = uuid.strip_prefix('-')?;
        (!name.is_empty() && uuid.chars().all(|c| c == '-' || c.is_ascii_hexdigit()))
            .then_some(name)
    }

    /// Is this the worker of builds' host <host>, whose config names it
    /// `<host>` (nativelink_service.rs)? The scheduler adds a uuid, so a
    /// host named `m1` does not take the worker of a host named `m1-mini`.
    pub fn is_of(&self, host: &str) -> bool {
        self.name() == Some(host)
    }

    /// Whether the worker offers what <asks> asks for (`offers`).
    pub fn offers(&self, asks: &BTreeMap<String, String>) -> bool {
        offers(&self.platform_properties, asks)
    }

    /// How much of the counted property <name> its running actions take, of
    /// how much it offers; None when it offers none, or the answer says
    /// nothing of what it has left.
    pub fn held(&self, name: &str) -> Option<(u64, u64)> {
        let count = |properties: &BTreeMap<String, String>| {
            properties
                .get(name)
                .and_then(|count| count.parse::<u64>().ok())
        };
        let offered = count(&self.platform_properties).filter(|offered| *offered > 0)?;
        let left = count(&self.available_platform_properties)?;
        Some((offered.saturating_sub(left), offered))
    }
}

/// The names of the cloud boxes' workers among <workers>, each connected and
/// taking new actions, and with the `cpu_arch` <cpu> when one is given.
pub fn boxes(workers: &[Worker], cpu: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = workers
        .iter()
        .filter(|worker| !worker.is_draining)
        .filter(|worker| {
            cpu.is_none_or(|cpu| {
                worker
                    .platform_properties
                    .get("cpu_arch")
                    .map(String::as_str)
                    == Some(cpu)
            })
        })
        .filter_map(|worker| worker.name())
        .filter(|name| crate::cloud_worker::is_box(name))
        .map(str::to_string)
        .collect();
    names.sort();
    names
}

/// Reads the endpoint's answer.
pub fn parse(json: &str) -> Result<Vec<Worker>> {
    let workers: Vec<Worker> = serde_json::from_str(json)
        .context(|| format!("reading the NativeLink scheduler's list of workers, {PATH}"))?;
    for worker in &workers {
        require_counts(
            &worker.platform_properties,
            &format!("worker {}", worker.id),
        )?;
    }
    Ok(workers)
}

/// The workers the scheduler at <address> lists now. Fails when it does not
/// answer in time or answers something else than the list.
pub fn read(address: Ipv4Addr, port: u16) -> Result<Vec<Worker>> {
    parse(&crate::nativelink_admin::get(
        address,
        port,
        PATH,
        "its workers",
    )?)
}

/// What `builds host list` says of the worker of <role> of builds' host
/// <host> among <workers>: whether it is connected, its slots and running
/// actions, and its counted properties.
pub fn line(role: crate::nativelink_service::Role, host: &str, workers: &[Worker]) -> String {
    let what = match role {
        crate::nativelink_service::Role::DisplayWorker => format!("display worker {host}"),
        _ => format!("worker {host}"),
    };
    let Some(worker) = workers
        .iter()
        .find(|worker| worker.is_of(&role.worker_name(host)))
    else {
        return format!("{what}: not connected to the scheduler");
    };
    let counted: Vec<String> = COUNTED
        .iter()
        .map(|counted| {
            format!(
                "{} {}",
                counted.name,
                worker
                    .platform_properties
                    .get(counted.name)
                    .map_or("none", String::as_str)
            )
        })
        .collect();
    format!(
        "{what}: connected, {} of {} slots running{}, {}",
        worker.running_actions,
        worker.max_inflight_tasks,
        if worker.is_draining { ", draining" } else { "" },
        counted.join(", ")
    )
}

#[cfg(test)]
#[path = "nativelink_workers_tests.rs"]
mod tests;
