//! How many core tokens a host's token pool has to give a new job, which
//! decides where a job that may run on more than one Mac starts: a cargo run
//! of a side worktree (cargo_place.rs) and the steps of an app build that
//! any Mac with a free app checkout can run (lock.rs).
//!
//! A job goes to the Mac with the most spare tokens when it starts: the
//! tokens its pool holds free, less the tokens that hungry jobs there already
//! wait for (`Spare::score`), so that a Mac with waiting jobs counts as fuller
//! than one with the same free tokens and none waiting. A Mac whose memory
//! pressure is not normal comes last, since its pool hands out no token. On a
//! tie the caller picks, by its own rule: the host whose build folder is warm
//! for a cargo run, then this Mac.
//!
//! The pool of this Mac answers `jobs` over its socket; the pool of another
//! host answers `builds token-pool jobs` run there over ssh (`on`). A host
//! whose pool does not answer ranks after every host whose pool does, among
//! the hosts of the same pressure.

use crate::host::{Host, Ssh};
use crate::places::Places;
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

    /// The free tokens less those that jobs wait for: the more, the better a
    /// host for a new job. Negative while more wait than are free.
    pub fn score(&self) -> i64 {
        i64::from(self.free) - i64::from(self.waiting)
    }
}

/// How a host ranks for a new job, the best first when sorted ascending.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank {
    /// The host's memory pressure is not normal.
    pressed: bool,
    /// Its pool did not answer.
    unknown: bool,
    /// The negated score, so that the host with the most spare sorts first.
    least: i64,
}

impl Rank {
    /// The rank of a host whose memory pressure is not normal when <pressed>,
    /// and whose pool said <spare>, None when it did not answer.
    pub fn of(pressed: bool, spare: Option<Spare>) -> Rank {
        Rank {
            pressed,
            unknown: spare.is_none(),
            least: -spare.map_or(0, |spare| spare.score()),
        }
    }
}

/// What the pool of <host> has to give: this Mac's over the pool's socket,
/// another host's through `builds token-pool jobs` over ssh. The error says
/// why the host did not answer.
pub fn on(places: &Places, ssh: &Ssh, host: &Host) -> std::result::Result<Spare, String> {
    let now: PoolNow = match &host.target {
        None => {
            let socket = crate::token_pool::socket(&places.token_pool);
            match crate::token_pool_serve::jobs(&socket) {
                Ok(Some(now)) => now,
                Ok(None) => return Err(format!("no token pool listens on {}", socket.display())),
                Err(error) => return Err(error.text()),
            }
        }
        Some(target) => {
            let said = crate::host::script_output(
                ssh,
                target,
                "\"$HOME/.local/bin/builds\" token-pool jobs",
                &format!("asking the token pool of {}", host.name),
            )?;
            serde_json::from_str(&said).map_err(|error| {
                format!(
                    "the token pool of {} said {:?}: {error}",
                    host.name,
                    said.trim()
                )
            })?
        }
    };
    Ok(Spare::of(&now))
}

/// Asks each of <hosts> at the same time what its pool has to give, in the
/// order of <hosts>.
pub fn on_each(
    places: &Places,
    ssh: &Ssh,
    hosts: &[Host],
) -> Vec<std::result::Result<Spare, String>> {
    crate::checkout::parallel_map(hosts, |host| on(places, ssh, host))
}

#[cfg(test)]
#[path = "host_spare_tests.rs"]
mod tests;
