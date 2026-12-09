//! One sccache server's counts at one time, which sccache_history.rs keeps for
//! the share of Rust compiles each host's cache answered lately.

use serde::{Deserialize, Serialize};

/// One server's counts at one time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    /// The host's name; `local` for this Mac.
    pub host: String,
    /// The server's pid: a server that started again counts from zero.
    pub server: i32,
    /// Seconds since 1970.
    pub at: i64,
    /// Compile requests the server executed.
    pub executed: u64,
    /// Rust compiles the cache answered, and those it ran.
    pub rust_hits: u64,
    pub rust_misses: u64,
}

impl Reading {
    /// The reading of <stats>, which server <server> on <host> gave at <at>.
    pub fn of(host: &str, server: i32, at: i64, stats: &crate::sccache::CacheStats) -> Reading {
        Reading {
            host: host.to_string(),
            server,
            at,
            executed: stats.executed,
            rust_hits: stats.rust_hits,
            rust_misses: stats.rust_misses,
        }
    }
}
