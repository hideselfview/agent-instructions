//! How many simulator devices a host keeps booted. A host keeps one booted
//! always. A second boots (up to `Rule::devices_max`) once the jobs that wait
//! for a device on the host, the device line, have waited long enough in
//! total: a boot costs the host seconds and CPU-seconds, so it pays only when
//! waiting jobs would otherwise wait longer than that. A second device shuts
//! down after no run has leased it for `Rule::device_idle`, and the last
//! booted device never shuts down for being idle (a host that keeps no
//! simulator devices, host.rs `keeps_simulators`, shuts every free device
//! down at once).
//!
//! The functions here decide from numbers alone. reservations.rs gates a
//! job's lease of a shut down device with them (`HostNow::devices_to_try`),
//! and simulator_lock.rs shuts down idle devices with them.

use std::time::Duration;

use crate::reservations::Rule;

/// The total of the waits of the jobs in a device line that began to wait at
/// <joined> (nanoseconds since 1970) when it is <now>; an empty line is zero.
pub fn total_wait(joined: impl IntoIterator<Item = u128>, now: u128) -> Duration {
    joined
        .into_iter()
        .map(|at| Duration::from_nanos(now.saturating_sub(at).min(u64::MAX as u128) as u64))
        .sum()
}

/// Whether a job may lease a device that is shut down, which boots it, on a
/// host with <booted> devices booted or held and a device line of total wait
/// <line_wait>: with none booted, always; otherwise only below the rule's
/// maximum, once the line's total wait has reached the rule's threshold.
pub fn another_boots(booted: usize, line_wait: Duration, rule: &Rule) -> bool {
    booted == 0 || (booted < rule.devices_max && line_wait >= rule.device_wait)
}

/// How long until <waiters> jobs in a device line, whose waits total
/// <line_wait>, reach the rule's threshold, when each keeps waiting; None
/// when another device cannot boot for the line (`another_boots` with
/// <booted> devices) or the line is empty.
pub fn threshold_in(
    booted: usize,
    (waiters, line_wait): (usize, Duration),
    rule: &Rule,
) -> Option<Duration> {
    if booted == 0 || booted >= rule.devices_max || waiters == 0 {
        return None;
    }
    let left = rule.device_wait.saturating_sub(line_wait);
    // Each of the waiters adds a second to the total in each second.
    Some(Duration::from_nanos(
        (left.as_nanos() / waiters as u128 + 1).min(u64::MAX as u128) as u64,
    ))
}

/// The devices to shut down for being idle, of <idle>, the booted devices no
/// run leases, each with its number and how long no run has used it (None
/// when no run ever has), on a host with <booted> devices booted: those idle
/// for <idle_after>, the highest number first, never so many that fewer than
/// <stays> stay booted. A host that keeps simulator devices stays with 1,
/// the last booted device; a host that keeps none stays with 0.
pub fn idle_to_shut_down(
    booted: usize,
    idle: &[(usize, Option<Duration>)],
    (stays, idle_after): (usize, Duration),
) -> Vec<usize> {
    let mut eligible: Vec<usize> = idle
        .iter()
        .filter(|(_, idle_for)| idle_for.is_none_or(|time| time >= idle_after))
        .map(|(number, _)| *number)
        .collect();
    eligible.sort_by(|first, second| second.cmp(first));
    eligible.truncate(booted.saturating_sub(stays));
    eligible
}

#[cfg(test)]
#[path = "device_line_tests.rs"]
mod tests;
