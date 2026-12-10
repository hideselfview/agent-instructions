//! How many core tokens a host's token pool has to give a new job: the
//! tokens it holds free, less the tokens that hungry jobs there already wait
//! for (`Spare::score`), so that a host with waiting jobs counts as fuller
//! than one with the same free tokens and none waiting. A pool answers a
//! placement with it (token_pool_serve.rs), and a job placed on several
//! hosts that would finish as soon on each goes to the one with the most
//! (token_place.rs).
//!
//! The pool of this Mac answers `jobs` over its socket; the pool of another
//! host answers `builds token-pool jobs` run there over ssh (`on`).

use crate::token_pool::PoolNow;

/// What a pool has to give a new job, read from what it says to `jobs`
/// (`PoolNow`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spare {
    /// The pool's tokens that no job's processes hold.
    pub free: u32,
    /// The tokens that hungry jobs wait for: each job that holds no token
    /// and wants one counts one.
    pub waiting: u32,
}

impl Spare {
    /// What the pool that said <now> has to give.
    pub fn of(now: &PoolNow) -> Spare {
        let held: u32 = now.jobs.iter().map(|job| job.tokens).sum();
        Spare {
            free: now.total.saturating_sub(held),
            waiting: now.jobs.iter().filter(|job| job.waiting).count() as u32,
        }
    }
}

#[cfg(test)]
#[path = "host_spare_tests.rs"]
mod tests;
