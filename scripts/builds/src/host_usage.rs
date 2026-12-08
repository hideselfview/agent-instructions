//! How busy each host's CPU was (host_usage.sql) and when a simulator step
//! waited on a boot. The dashboard daemon records each host's CPU share with
//! its sample every `host_sample::EVERY_SECONDS` seconds (`record_cpu`), and
//! builds records each boot a step waited for where it boots the device
//! (`record_boot_wait`). Both write to every project's store, since the hosts
//! are the machine's, and each write deletes the rows older than `crate::host_sample::KEEP_DAYS`
//! days.

use std::collections::BTreeMap;

use rusqlite::{Connection, params};

use crate::db::Sql;
use crate::fail::Result;
use crate::lists::store::Store;
use crate::places::Places;

/// The window health reads, in seconds: the last 15 minutes.
pub const WINDOW: i64 = 15 * 60;

/// Writes, to the store at <path>, the CPU share of <host> at <at>, for the
/// state of a test.
#[cfg(test)]
pub fn record_cpu_in(path: &std::path::Path, at: i64, host: &str, percent: u32) -> Result<()> {
    let db = crate::db::open(path, crate::db::Make::Allowed)?;
    record_cpu(&db, at, &[(host.to_string(), percent)])
}

/// Writes the CPU share of each of (host, percent) in <cpu>, taken at <at>,
/// in the transaction <db> is, and deletes the shares older than `crate::host_sample::KEEP_DAYS`
/// days.
pub fn record_cpu(db: &Connection, at: i64, cpu: &[(String, u32)]) -> Result<()> {
    for (host, percent) in cpu {
        db.execute(
            "INSERT INTO host_cpu_sample (host, at, used_percent) VALUES (?1, ?2, ?3)",
            params![host, at, percent],
        )
        .sql()?;
    }
    db.execute(
        "DELETE FROM host_cpu_sample WHERE at < ?1",
        [at - crate::host_sample::KEEP_DAYS * 86400],
    )
    .sql()?;
    Ok(())
}

/// Writes, to every project's store, that a step on <host> waited at <at> for
/// the boot of <device>. A store that refuses the write is said, and the
/// others still get it; the boot is done, so no failure here fails the step.
pub fn record_boot_wait(places: &Places, host: &str, device: &str, at: i64) {
    let stores = match crate::lists::store::stores(places) {
        Ok(stores) => stores,
        Err(error) => {
            crate::output::note(format!(
                "recording a simulator boot wait on {host}: {}",
                error.text()
            ));
            return;
        }
    };
    for store in stores {
        let written = crate::db::open(&store.database(), crate::db::Make::Never).and_then(|db| {
            db.execute(
                "INSERT OR IGNORE INTO simulator_boot_wait (host, at, device) VALUES (?1, ?2, ?3)",
                params![host, at, device],
            )
            .sql()?;
            db.execute(
                "DELETE FROM simulator_boot_wait WHERE at < ?1",
                [at - crate::host_sample::KEEP_DAYS * 86400],
            )
            .sql()
        });
        if let Err(error) = written {
            crate::output::note(format!(
                "recording a simulator boot wait in project {}: {}",
                store.project,
                error.text()
            ));
        }
    }
}

/// What the stores recorded of the hosts in the last `WINDOW` seconds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recent {
    /// Each host's mean CPU share in whole percent and how many samples it
    /// comes from.
    pub cpu: BTreeMap<String, (u32, usize)>,
    /// How many simulator boots a step waited for on each host.
    pub boot_waits: BTreeMap<String, usize>,
    /// Why a store's rows are missing from the two maps: each store this
    /// builds could not read, or the lists folder that could not be read.
    pub unread: Vec<String>,
}

impl Recent {
    /// What health knows when it could not read the stores at all, for
    /// <why>.
    pub fn unread(why: String) -> Recent {
        Recent {
            unread: vec![why],
            ..Recent::default()
        }
    }
}

/// The rows of every one of <stores> from the last `WINDOW` seconds before
/// <now>, each row counted once however many stores hold it.
pub fn recent(stores: &[Store], now: i64) -> Result<Recent> {
    let mut unread = Vec::new();
    let since = now - WINDOW;
    let mut samples = std::collections::BTreeSet::new();
    let mut waits = std::collections::BTreeSet::new();
    for store in stores {
        let db = match crate::db::open_reader(&store.database()) {
            Ok(Some(db)) => db,
            Ok(None) => continue,
            Err(error) => {
                unread.push(format!("project {}: {}", store.project, error.text()));
                continue;
            }
        };
        let mut cpu = db
            .prepare("SELECT host, at, used_percent FROM host_cpu_sample WHERE at > ?1")
            .sql()?;
        for row in cpu
            .query_map([since], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, u32>(2)?,
                ))
            })
            .sql()?
        {
            samples.insert(row.sql()?);
        }
        let mut boots = db
            .prepare("SELECT host, at, device FROM simulator_boot_wait WHERE at > ?1")
            .sql()?;
        for row in boots
            .query_map([since], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .sql()?
        {
            waits.insert(row.sql()?);
        }
    }
    let mut sums: BTreeMap<String, (u32, usize)> = BTreeMap::new();
    for (host, _, percent) in samples {
        let sum = sums.entry(host).or_default();
        sum.0 += percent;
        sum.1 += 1;
    }
    let mut boot_waits: BTreeMap<String, usize> = BTreeMap::new();
    for (host, _, _) in waits {
        *boot_waits.entry(host).or_default() += 1;
    }
    Ok(Recent {
        cpu: sums
            .into_iter()
            .map(|(host, (sum, count))| (host, (sum / count as u32, count)))
            .collect(),
        boot_waits,
        unread,
    })
}

#[cfg(test)]
#[path = "host_usage_tests.rs"]
mod tests;
