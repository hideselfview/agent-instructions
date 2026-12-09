//! The texts of the reviews: what a reviewer was sent (each exchange's system
//! prompt and message), what it answered, and each call's prompt. They are
//! build output, a few hundred KiB for each run, and nothing needs one after
//! a few weeks, so builds keeps them on the build volume under a cap
//! (capped_store.rs) and the store holds only each text's hash: the records of
//! what a review found never depend on a text.
//!
//! A run's texts are one unit, the folder
//! `<volume>/review-texts/<project>/<run id>/`, with one file named for each
//! text's hash, so a text that a run holds several times is kept once. The
//! unit also holds the file `used`, which each read touches, so the cap keeps
//! the runs that agents still read, and which a read holds shared, so that no
//! add deletes the run while it reads (store_room.rs). A run whose texts the
//! cap deleted shows no text: a read says so.

use std::path::{Path, PathBuf};

use crate::capped_store::{self, Group, Kept, Use, folders_in};
use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;
use crate::prune::Run;
use crate::tool::Tool;

/// The folder on the build volume that holds every project's run texts.
pub const FOLDER: &str = "review-texts";

/// How much the folder of the review texts may hold. A run's texts take
/// about 100 KiB to 1 MiB, so the cap holds the runs of weeks of reviews.
pub const CAP_KIB: u64 = 2 * 1024 * 1024;

/// The file of a run's folder that each read touches.
const USED: &str = "used";

/// The hash <text> is kept under: its FNV-1a hash and its length.
pub fn hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}-{}", text.len())
}

/// Where one project's run texts are kept.
#[derive(Clone, Debug)]
pub struct Texts {
    /// The folder of every project's run texts.
    root: PathBuf,
    project: String,
}

/// The folder of the review texts on the volume of <places>.
pub fn root(places: &Places) -> PathBuf {
    places.root.join(FOLDER)
}

impl Texts {
    /// The texts of <project> on the volume of <places>.
    pub fn of(places: &Places, project: &str) -> Texts {
        Texts {
            root: root(places),
            project: project.to_string(),
        }
    }

    fn run_folder(&self, run: i64) -> PathBuf {
        self.root.join(&self.project).join(run.to_string())
    }

    /// Keeps <texts>, each under its hash, as the texts of <run>, in place of
    /// any texts kept for a run of that id.
    pub fn keep_run<'a>(&self, run: i64, texts: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let staging = capped_store::stage(&self.root, self.run_folder(run), &self.project)?;
        for text in texts {
            let file = staging.dir().join(hash(text));
            std::fs::write(&file, text).context(|| format!("writing {}", file.display()))?;
        }
        let used = staging.dir().join(USED);
        std::fs::write(&used, "").context(|| format!("writing {}", used.display()))?;
        let room = crate::store_room::Room {
            root: &self.root,
            cap_kib: CAP_KIB,
        };
        let added = room.add(
            staging,
            || room_units(&self.root),
            |staging| staging.place(),
        )?;
        if added != crate::store_room::Added::Put {
            crate::output::note(format!(
                "builds kept no texts of review run {run}: they take more than the {} that builds keeps of review texts",
                crate::text::human(CAP_KIB)
            ));
        }
        Ok(())
    }

    /// The text kept under <hash> for <run>; reading it marks the run used.
    /// Fails when the run has no text under the hash, which is so once the
    /// cap has deleted the run's texts.
    pub fn read(&self, run: i64, hash: &str) -> Result<String> {
        // Held while reading, so that no prune deletes the run meanwhile.
        let _reading = capped_store::writing(&self.root)?;
        let folder = self.run_folder(run);
        let held = capped_store::hold_unit(&folder.join(USED))?;
        let text = match &held {
            Some(_) => read_kept_text(&folder.join(hash))?,
            None => None,
        };
        let Some(text) = text else {
            fail!(
                "builds keeps no text {hash} of review run {run}: builds keeps the most recently used runs' texts in {} under {}, and a run's texts larger than that not at all (`builds help`, DISK)",
                self.root.display(),
                crate::text::human(CAP_KIB)
            );
        };
        capped_store::mark_used(&folder.join(USED))?;
        Ok(text)
    }
}

fn read_kept_text(file: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    }
}

/// Every project's run folders.
fn run_folders(root: &Path) -> Result<Vec<PathBuf>> {
    let mut folders = Vec::new();
    for (_, project) in capped_store::tops_in(root)? {
        folders.extend(folders_in(&project)?.into_iter().map(|(_, folder)| folder));
    }
    Ok(folders)
}

/// The run whose texts <folder> holds, which a reader holds through its
/// `used` file.
fn run_unit(folder: PathBuf) -> capped_store::Folder {
    capped_store::Folder {
        reader_lock: Some(folder.join(USED)),
        path: folder,
    }
}

/// Every run that holds its `used` file, which an add makes room among
/// (store_room.rs).
fn room_units(root: &Path) -> Result<Vec<crate::store_room::Unit>> {
    let mut units = Vec::new();
    for folder in run_folders(root)? {
        if let Some(at) = capped_store::written_at(&folder.join(USED))? {
            units.push(crate::store_room::Unit {
                folder: run_unit(folder),
                last_use: Use::At(at),
            });
        }
    }
    Ok(units)
}

/// The review texts as the cap sees them: one group, every project's run
/// folders.
fn group(places: &Places) -> Result<Option<Group>> {
    let root = root(places);
    let mut kept = Vec::new();
    for folder in run_folders(&root)? {
        let last_use = match capped_store::published_use(&root, &folder, USED, "review run")? {
            capped_store::Published::Used(at) => at,
            capped_store::Published::Gone => continue,
            capped_store::Published::PlanLost => return Ok(None),
        };
        kept.push(Kept::Folder {
            folder: run_unit(folder),
            last_use: Use::At(last_use),
            what: "a run's review texts",
        });
    }
    Ok(Some(Group { folder: root, kept }))
}

/// Deletes the oldest runs' texts that keep the folder over `CAP_KIB`
/// (prune.rs).
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    prune_texts(tool, run, CAP_KIB)
}

/// `capped_store::prune` of the review texts with <cap_kib>.
pub fn prune_texts(tool: &Tool, run: Run, cap_kib: u64) -> Result<()> {
    let root = root(&tool.places);
    if !root.is_dir() {
        return Ok(());
    }
    capped_store::prune(tool, run, &root, cap_kib, || {
        Ok(group(&tool.places)?.map(|group| vec![group]))
    })
}

/// Texts of a project in a folder of its own that no other test shares.
#[cfg(test)]
pub fn scratch() -> Texts {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let scratch = crate::testing::Scratch::new(&format!("review-texts-{n}"));
    Texts::of(&scratch.places(), "demo")
}

#[cfg(test)]
#[path = "texts_tests.rs"]
mod tests;
