//! The sizes of the cloud boxes, which fit the account's spot vCPU quota: a
//! box is of the largest size the quota covers, and the stack has a box for
//! each time the quota covers that size.

use crate::fail;
use crate::fail::Result;

/// The instance types a box may be, each with its vCPUs, in the order a start
/// asks for them: a box has 32 vCPUs, and 16 when the quota covers no more. The
/// types are AMD x86-64, where a vCPU is a core, in the person's order: c7a,
/// c6a, m7a, then m6a. AWS's Spot Instance Advisor puts c7a and c6a at 15 to
/// 20% of boxes taken back a month in us-east-1, and m7a and m6a at 10 to 15%.
const TYPES: [(u64, &str); 6] = [
    (32, "c7a.8xlarge"),
    (32, "c6a.8xlarge"),
    (32, "m7a.8xlarge"),
    (32, "m6a.8xlarge"),
    (16, "c7a.4xlarge"),
    (16, "c6a.4xlarge"),
];

/// The types a start no longer asks for, with their vCPUs: an instance of one
/// may still run, and its vCPUs count against the quota.
const RETIRED: [(u64, &str); 15] = [
    (96, "c8g.24xlarge"),
    (64, "c8g.16xlarge"),
    (64, "m8g.16xlarge"),
    (64, "m7g.16xlarge"),
    (64, "r8g.16xlarge"),
    (64, "c7g.16xlarge"),
    (48, "c8g.12xlarge"),
    (48, "c7g.12xlarge"),
    (32, "c7g.8xlarge"),
    (32, "c8g.8xlarge"),
    (32, "m8g.8xlarge"),
    (32, "m7g.8xlarge"),
    (32, "r8g.8xlarge"),
    (16, "c8g.4xlarge"),
    (16, "c7g.4xlarge"),
];

/// The most boxes the stack makes (cloud-worker/stack.yaml `BoxCount`).
const MOST_BOXES: u64 = 10;

/// The types a start asks for, in order, with <vcpus> of the quota free:
/// each that they cover.
pub fn types_within(vcpus: u64) -> impl Iterator<Item = &'static str> + Clone {
    TYPES
        .into_iter()
        .filter(move |(of_type, _)| *of_type <= vcpus)
        .map(|(_, kind)| kind)
}

/// The vCPUs of a quota of <quota> that instances of the types <running>
/// leave free: none when they use more than the quota, as after AWS lowers
/// it.
pub fn free<'a>(quota: u64, running: impl IntoIterator<Item = &'a str>) -> Result<u64> {
    let mut used = 0;
    for kind in running {
        let Some((vcpus, _)) = TYPES
            .into_iter()
            .chain(RETIRED)
            .find(|(_, known)| *known == kind)
        else {
            fail!("a cloud box runs a {kind}, a type builds starts none of");
        };
        used += vcpus;
    }
    Ok(quota.saturating_sub(used))
}

/// The size of a box in vCPUs under a quota of <quota> vCPUs, and how many
/// boxes of it the quota covers; None when it covers none.
pub fn boxes(quota: u64) -> Option<(u64, u64)> {
    TYPES
        .into_iter()
        .find(|(vcpus, _)| *vcpus <= quota)
        .map(|(vcpus, _)| (vcpus, (quota / vcpus).min(MOST_BOXES)))
}

#[cfg(test)]
#[path = "sizes_tests.rs"]
mod tests;
