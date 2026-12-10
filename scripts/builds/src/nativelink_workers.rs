//! The NativeLink scheduler's workers, as the scheduler's admin endpoint
//! lists them. The 1.9.4 binary serves the list on the workers' port at
//! `/admin/scheduler/<scheduler>/workers`, as JSON: one object per connected
//! worker, with its id, its running actions, its slots and its properties.
//! `builds host list` shows one line for each worker of each Mac, and an install
//! reads how many actions a worker runs before it drains it
//! (nativelink_service.rs).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::fail;
use crate::fail::{Context, Result};

/// The endpoint's path, under the scheduler's name in the server's config
/// (nativelink/server.json5.in).
pub const PATH: &str = "/admin/scheduler/MAIN/workers";

/// How long a read of the endpoint may take: the scheduler answers on this
/// Mac, or over the cable through the relay, in milliseconds.
const LIMIT: Duration = Duration::from_secs(2);

/// The properties a worker counts: an action that asks for N of one takes N
/// while it runs (nativelink/server.json5.in, `minimum`).
pub const COUNTED: [&str; 3] = ["cpu_count", "simulator", "display"];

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
    pub platform_properties: BTreeMap<String, String>,
}

impl Worker {
    /// Is this the worker of builds' host <host>, whose config names it
    /// `<host>-` (nativelink_service.rs)? The scheduler adds a uuid, so a
    /// host named `m1` does not take the worker of a host named `m1-mini`.
    pub fn is_of(&self, host: &str) -> bool {
        self.id
            .strip_prefix(host)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|uuid| {
                uuid.len() == 36 && uuid.chars().all(|c| c == '-' || c.is_ascii_hexdigit())
            })
    }
}

/// Reads the endpoint's answer.
pub fn parse(json: &str) -> Result<Vec<Worker>> {
    serde_json::from_str(json)
        .context(|| format!("reading the NativeLink scheduler's list of workers, {PATH}"))
}

/// The workers the scheduler at <address> lists now. Fails when it does not
/// answer within `LIMIT` or answers something else than the list.
pub fn read(address: Ipv4Addr, port: u16) -> Result<Vec<Worker>> {
    let socket = SocketAddr::from((address, port));
    let doing = || format!("asking the NativeLink scheduler at {socket} for its workers");
    let mut stream = TcpStream::connect_timeout(&socket, LIMIT).context(doing)?;
    stream.set_read_timeout(Some(LIMIT)).context(doing)?;
    stream.set_write_timeout(Some(LIMIT)).context(doing)?;
    write!(
        stream,
        "GET {PATH} HTTP/1.1\r\nHost: {socket}\r\nConnection: close\r\n\r\n"
    )
    .context(doing)?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).context(doing)?;
    parse(&body(&String::from_utf8_lossy(&answer))?)
}

/// The body of the HTTP answer <answer>, which must say 200 and give its
/// length, as the 1.9.4 binary's answers do.
fn body(answer: &str) -> Result<String> {
    let Some((head, body)) = answer.split_once("\r\n\r\n") else {
        fail!("the NativeLink scheduler's answer to {PATH} has no body: {answer:?}");
    };
    let status = head.lines().next().unwrap_or("");
    if status.split_whitespace().nth(1) != Some("200") {
        fail!("the NativeLink scheduler answered {PATH} with {status:?}: {body}");
    }
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        fail!("the NativeLink scheduler sent {PATH} in chunks, which builds does not read");
    }
    Ok(body.to_string())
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
        .map(|name| {
            format!(
                "{name} {}",
                worker
                    .platform_properties
                    .get(*name)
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
