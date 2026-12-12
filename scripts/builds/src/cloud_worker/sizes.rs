//! The sizes of the cloud boxes, which fit the account's spot vCPU quota: a
//! box is of the largest size the quota covers, and the stack has a box for
//! each time the quota covers that size.

use crate::fail;
use crate::fail::Result;

/// The instance types a box may be, each with its vCPUs, in the order a start
/// asks for them: a box has 32 vCPUs, and 16 when the quota covers no more,
/// unless a start by hand asks for another size, such as 64. The types are AMD
/// x86-64, where a vCPU is a core, in the person's order: c7a, c6a, m7a, then
/// m6a. AWS's Spot Instance Advisor puts c7a and c6a at 15 to 20% of boxes
/// taken back a month in us-east-1, and m7a and m6a at 10 to 15%.
const TYPES: [(u64, &str); 10] = [
    (64, "c7a.16xlarge"),
    (64, "c6a.16xlarge"),
    (64, "m7a.16xlarge"),
    (64, "m6a.16xlarge"),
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

/// The size of a box that a start asks for when none is named.
pub(super) const USUAL: u64 = 32;

/// The size a start asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    /// The usual size, or a smaller one when the free vCPUs cover no more.
    Usual,
    /// Exactly this many vCPUs.
    Exactly(u64),
}

impl Size {
    /// The size that `--vcpus <word>` names: one of the types' sizes.
    pub fn parse(word: &str) -> Result<Size> {
        match word.parse() {
            Ok(vcpus) if TYPES.iter().any(|(of_type, _)| *of_type == vcpus) => {
                Ok(Size::Exactly(vcpus))
            }
            _ => fail!(
                "--vcpus {word} names no box size: the sizes are {}",
                sizes()
                    .map(|vcpus| vcpus.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

/// Each size of the types, largest first.
fn sizes() -> impl Iterator<Item = u64> {
    let mut sizes: Vec<u64> = TYPES.iter().map(|(vcpus, _)| *vcpus).collect();
    sizes.dedup();
    sizes.into_iter()
}

/// The types a start of <size> asks for, in order, with <vcpus> of the quota
/// free: each of that size that they cover.
pub fn types_within(size: Size, vcpus: u64) -> impl Iterator<Item = &'static str> + Clone {
    TYPES
        .into_iter()
        .filter(move |(of_type, _)| {
            *of_type <= vcpus
                && match size {
                    Size::Usual => *of_type <= USUAL,
                    Size::Exactly(asked) => *of_type == asked,
                }
        })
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

/// The usual size of a box in vCPUs under a quota of <quota> vCPUs, and how many
/// boxes of it the quota covers; None when it covers none.
pub fn boxes(quota: u64) -> Option<(u64, u64)> {
    TYPES
        .into_iter()
        .find(|(vcpus, _)| *vcpus <= quota.min(USUAL))
        .map(|(vcpus, _)| (vcpus, (quota / vcpus).min(MOST_BOXES)))
}

#[cfg(test)]
#[path = "sizes_tests.rs"]
mod tests;
