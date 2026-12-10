//! The store that lets the files `builds-rustc` writes share disk blocks. After a compile succeeds, `share` takes each output file of the
//! compile that is large enough and hashes it. When the store has a file with that
//! hash, `share` replaces the output with a clone of the stored file, and
//! otherwise it clones the output into the store. A clone shares its blocks
//! with the file it came from, so byte-identical outputs of different
//! checkouts and commits take disk once.
//!
//! The store is `caches/clones/<first two hex digits>/<sha256>` on the build
//! volume. A stored file that another file is a full clone of takes no disk
//! of its own: its blocks are the build folders' too. A stored file that no
//! other file is a clone of is the store's only cost, and it saves nothing
//! either, since the next output with its bytes would be stored in its place
//! and take the same room. So the store has no size cap: the cleanup deletes
//! each stored file that APFS counts no clone of (`prune`), after it has
//! removed the build folders it deletes, whose files may have been the last
//! clones. A writer that finds its stored file gone meanwhile stores its
//! output in its place.
//!
//! An output ends as either the file the compiler wrote or a clone with the
//! same bytes and the same modification time (cargo reads the time to decide
//! whether a crate is fresh). A step that fails leaves the written file and
//! says why on stderr. The store and the output must be on one volume, since
//! a clone cannot cross volumes.

use std::path::{Path, PathBuf};

use crate::capped_store;
use crate::fail::Result;
use crate::places::Places;
use crate::prune::Run;
use crate::tool::Tool;

/// The store's folder in the build volume's `caches`.
pub const FOLDER: &str = "clones";

/// The store's folder on the volume of <places>.
pub fn root(places: &Places) -> PathBuf {
    places.caches().join(FOLDER)
}

/// Deletes each stored file that APFS counts no clone of (module doc), and
/// says what that freed. While no writer holds the store (`share` holds its
/// `.writing` lock shared), it first deletes each
/// temporary file, named with a dot, that a writer which ended left; it walks
/// the stored files with the lock released, so no compile waits for the
/// walk. A file whose clones the volume does not report stays, and so does
/// one whose clones cannot be read, which the prune names.
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    let root = root(&tool.places);
    if !root.is_dir() {
        return Ok(());
    }
    let mut freed = Freed::default();
    if let Some(_alone) = capped_store::alone(&root)? {
        for (_, prefix) in capped_store::tops_in(&root)? {
            for (name, file) in capped_store::entries_in(&prefix)? {
                if name.starts_with('.') {
                    freed.delete(run, &file, capped_store::file_kib(&file)? * 1024)?;
                }
            }
        }
    }
    let mut unread = Vec::new();
    for (_, prefix) in capped_store::tops_in(&root)? {
        for (name, file) in capped_store::entries_in(&prefix)? {
            if name.starts_with('.') {
                continue;
            }
            match crate::usage::clones_of(&file) {
                Ok(Some(clones)) if clones.count <= 1 => {
                    freed.delete(run, &file, clones.private)?
                }
                Ok(_) => {}
                Err(fail) => unread.push(fail.text()),
            }
        }
    }
    if freed.files > 0 {
        crate::output::note(format!(
            "{} {} in {} that no other file is a clone of or that a writer which ended left, which {} {}",
            run.deleted(),
            crate::text::counted(freed.files, "file", "files"),
            root.display(),
            if run.dry() { "would free" } else { "freed" },
            crate::text::human(freed.bytes / 1024)
        ));
    }
    if let Some(first) = unread.first() {
        crate::output::note(format!(
            "kept {} in {} whose clones could not be read, the first: {first}",
            crate::text::counted(unread.len(), "file", "files"),
            root.display()
        ));
    }
    Ok(())
}

/// What `prune` deleted.
#[derive(Default)]
struct Freed {
    files: usize,
    bytes: u64,
}

impl Freed {
    fn delete(&mut self, run: Run, file: &Path, bytes: u64) -> Result<()> {
        if !run.dry() {
            crate::whole_file::remove_if_present(file)?;
        }
        self.files += 1;
        self.bytes += bytes;
        Ok(())
    }
}
