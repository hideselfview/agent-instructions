//! The sizes of the cloud boxes, which fit the account's spot vCPU quota: a
//! box is of the largest size the quota covers, and the stack has a box for
//! each time the quota covers that size.

/// The instance types a box may be, each with its vCPUs, in the order a start
/// asks for them: the largest size first, and c8g before c7g at a size. c7g
/// has no type of 96 vCPUs.
const TYPES: [(u64, &str); 9] = [
    (96, "c8g.24xlarge"),
    (64, "c8g.16xlarge"),
    (64, "c7g.16xlarge"),
    (48, "c8g.12xlarge"),
    (48, "c7g.12xlarge"),
    (32, "c8g.8xlarge"),
    (32, "c7g.8xlarge"),
    (16, "c8g.4xlarge"),
    (16, "c7g.4xlarge"),
];

/// The most boxes the stack makes (cloud-worker/stack.yaml `BoxCount`).
const MOST_BOXES: u64 = 10;

/// The types a start asks for, in order, under a quota of <quota> vCPUs: each
/// the quota covers.
pub fn types_within(quota: u64) -> impl Iterator<Item = &'static str> + Clone {
    TYPES
        .into_iter()
        .filter(move |(vcpus, _)| *vcpus <= quota)
        .map(|(_, kind)| kind)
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
