//! The copies of the projects' stores that a replay reads (replay/mod.rs):
//! builds copies each store into a folder of its own in the machine's
//! temporary folder, moves each copy to this builds' schema, and deletes the
//! folder when the replay ends. The replay opens no live store and takes no
//! use of the install (install_gate.rs), so it writes none of the live
//! install's files, and a builds of another schema or state format than the
//! installed one replays the live record as it is.

use std::path::PathBuf;

use crate::fail::{Context, Result};
use crate::places::Places;

/// The copied stores, in a folder that the value deletes when it drops.
pub struct Copies {
    dir: PathBuf,
    /// The databases of the copies, one for each project's store.
    pub stores: Vec<PathBuf>,
}

impl Copies {
    /// Copies every project's store of <places> that has a database, and
    /// moves each copy to this builds' schema. Fails, with the folder
    /// deleted, when a store does not copy or its copy does not move.
    pub fn take(places: &Places) -> Result<Copies> {
        let dir = places.private_tmp.join(format!(
            "builds-replay-{}-{}",
            std::process::id(),
            crate::job_claim::now_nanos()
        ));
        std::fs::create_dir(&dir).context(|| format!("creating {}", dir.display()))?;
        let mut copies = Copies {
            dir,
            stores: Vec::new(),
        };
        let live = crate::lists::store::database_paths(places)?;
        for (at, store) in live.iter().filter(|store| store.is_file()).enumerate() {
            let copy = copies.dir.join(format!("{at}.sqlite"));
            crate::db::copy_store(store, &copy)?;
            crate::migrate::move_store(&copy)?;
            copies.stores.push(copy);
        }
        Ok(copies)
    }
}

impl Drop for Copies {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.dir) {
            crate::output::note(format!(
                "builds could not delete the replay's copies of the stores in {}: {error}",
                self.dir.display()
            ));
        }
    }
}
