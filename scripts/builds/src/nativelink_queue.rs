//! The actions that wait in the NativeLink scheduler's queue, as its admin
//! endpoint lists them: the 1.9.4 binary serves them on the workers' port at
//! `/admin/scheduler/<scheduler>/demand`, as JSON, one object per queued
//! action, highest priority first, with the properties it asks for.
//! `builds fix` counts the queued actions that ask for a display, which wait
//! for a Mac that can show windows (host_dialog.rs).

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use crate::fail::{Context, Result};

/// The endpoint's path, under the scheduler's name in the server's config
/// (nativelink/server.json5.in).
pub const PATH: &str = "/admin/scheduler/MAIN/demand";

/// One queued action as the endpoint lists it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Queued {
    pub operation_id: String,
    /// When the scheduler queued it, in milliseconds since 1970.
    pub queued_since_ms: u64,
    /// The priority its invocation passed: a higher one runs first
    /// (bazel.rs `priority_number`).
    pub priority: i64,
    /// What it asks of a worker (nativelink_workers.rs `COUNTED`).
    pub platform_properties: BTreeMap<String, String>,
}

impl Queued {
    /// Whether the action asks for a display: a `display` count above 0.
    pub fn asks_for_display(&self) -> bool {
        self.asks_for("display")
    }

    /// Whether the action asks for a simulator device: a `simulator` count
    /// above 0.
    pub fn asks_for_simulator(&self) -> bool {
        self.asks_for("simulator")
    }

    /// Whether the action asks for a count above 0 of the resource <name>.
    fn asks_for(&self, name: &str) -> bool {
        self.platform_properties
            .get(name)
            .and_then(|count| count.parse::<u64>().ok())
            .is_some_and(|count| count > 0)
    }
}

/// Reads the endpoint's answer.
pub fn parse(json: &str) -> Result<Vec<Queued>> {
    let queued: Vec<Queued> = serde_json::from_str(json)
        .context(|| format!("reading the NativeLink scheduler's queue, {PATH}"))?;
    for step in &queued {
        crate::nativelink_workers::require_counts(
            &step.platform_properties,
            &format!("the queued action {}", step.operation_id),
        )?;
    }
    Ok(queued)
}

/// The actions queued at the scheduler at <address> now. Fails when it does
/// not answer in time or answers something else than the list.
pub fn read(address: Ipv4Addr, port: u16) -> Result<Vec<Queued>> {
    parse(&crate::nativelink_admin::get(
        address,
        port,
        PATH,
        "its queue",
    )?)
}

#[cfg(test)]
#[path = "nativelink_queue_tests.rs"]
pub(crate) mod tests;
