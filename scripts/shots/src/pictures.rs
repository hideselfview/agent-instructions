//! The picture folder (`--pictures`): the board pictures earlier runs drew,
//! kept by the hash of everything each picture depends on (design.rs), so a
//! run draws only the boards whose hash the folder lacks. builds passes its
//! folder on the build volume and keeps it under a cap, deleting the
//! pictures used least recently; a run sets a picture's time when it uses it.
//!
//! A board picture is `boards/<hash>.png` with its element list
//! `boards/<hash>.json`; a board or a component's preview page with no shot
//! name is kept the same way, and `boards/<hash>.instances.json` holds the
//! components it draws once `states` has read them (a hash with no picture
//! can hold it alone). A run writes each file under a hidden temporary name
//! and renames it into place, the element list before the picture, so a
//! picture whose element list is missing is never there.

use std::path::{Path, PathBuf};

/// A picture folder.
pub(crate) struct Pictures {
    dir: PathBuf,
    /// The time the run marks each picture it takes used: one time, read as
    /// the run starts.
    now: std::time::SystemTime,
}

/// The folder of the board pictures in a picture folder.
const BOARDS: &str = "boards";

impl Pictures {
    pub(crate) fn new(dir: PathBuf, now: std::time::SystemTime) -> Self {
        Self { dir, now }
    }

    /// Marks the picture <png> used at the run's time.
    fn mark_used(&self, png: &Path) -> Result<(), String> {
        std::fs::File::options()
            .write(true)
            .open(png)
            .and_then(|file| file.set_modified(self.now))
            .map_err(|e| format!("cannot mark {} used: {e}", png.display()))
    }

    /// The picture and element list kept for the board hash <hash>.
    fn board(&self, hash: &str) -> (PathBuf, PathBuf) {
        let boards = self.dir.join(BOARDS);
        (
            boards.join(format!("{hash}.png")),
            boards.join(format!("{hash}.json")),
        )
    }

    /// Copies the board picture kept for <hash> into <out> as `<shot>.png` and
    /// `<shot>.json`, and marks it used; false when the folder keeps none, or
    /// builds deleted it meanwhile.
    pub(crate) fn take_board(&self, hash: &str, shot: &str, out: &Path) -> Result<bool, String> {
        let (png, json) = self.board(hash);
        if !png.is_file() || !json.is_file() {
            return Ok(false);
        }
        std::fs::create_dir_all(out)
            .map_err(|e| format!("cannot prepare {}: {e}", out.display()))?;
        for (from, to) in [
            (&json, out.join(format!("{shot}.json"))),
            (&png, out.join(format!("{shot}.png"))),
        ] {
            match std::fs::copy(from, &to) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !from.exists() => {
                    return Ok(false);
                }
                Err(e) => {
                    return Err(format!(
                        "cannot copy {} to {}: {e}",
                        from.display(),
                        to.display()
                    ));
                }
            }
        }
        self.mark_used(&png)?;
        Ok(true)
    }

    /// Keeps the board picture drawn into <out> as `<shot>.png` and
    /// `<shot>.json` under <hash>.
    pub(crate) fn keep_board(&self, hash: &str, shot: &str, out: &Path) -> Result<(), String> {
        let (png, json) = self.board(hash);
        let boards = self.dir.join(BOARDS);
        std::fs::create_dir_all(&boards)
            .map_err(|e| format!("cannot prepare {}: {e}", boards.display()))?;
        place(&out.join(format!("{shot}.json")), &json)?;
        place(&out.join(format!("{shot}.png")), &png)
    }
}

impl Pictures {
    /// The file of the component instances kept for the board hash <hash>.
    fn instances(&self, hash: &str) -> PathBuf {
        self.dir.join(BOARDS).join(format!("{hash}.instances.json"))
    }

    /// The component instances kept for <hash>: the text `keep_instances`
    /// wrote. Marks them, and the board's picture when the folder keeps
    /// one, used. None when the folder keeps none, or builds deleted them
    /// meanwhile.
    pub(crate) fn take_instances(&self, hash: &str) -> Result<Option<String>, String> {
        let file = self.instances(hash);
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
        };
        self.mark_used(&file)?;
        let (png, _) = self.board(hash);
        if png.is_file() {
            self.mark_used(&png)?;
        }
        Ok(Some(text))
    }

    /// Keeps <text>, the component instances of the board or preview page of
    /// hash <hash>, beside its picture, if the folder keeps one: the file is
    /// written under a hidden name and renamed into place.
    pub(crate) fn keep_instances(&self, hash: &str, text: &str) -> Result<(), String> {
        let file = self.instances(hash);
        let boards = self.dir.join(BOARDS);
        std::fs::create_dir_all(&boards)
            .map_err(|e| format!("cannot prepare {}: {e}", boards.display()))?;
        let temporary = boards.join(format!(".{hash}.instances.{}", std::process::id()));
        std::fs::write(&temporary, text)
            .map_err(|e| format!("cannot write {}: {e}", temporary.display()))?;
        std::fs::rename(&temporary, &file).map_err(|e| {
            let _ = std::fs::remove_file(&temporary);
            format!(
                "cannot move {} to {}: {e}",
                temporary.display(),
                file.display()
            )
        })
    }
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("cannot copy {} to {}: {e}", from.display(), to.display()))
}

/// Copies <from> to <to> through a hidden temporary file beside <to>, which
/// it then renames to <to>.
fn place(from: &Path, to: &Path) -> Result<(), String> {
    let name = to
        .file_name()
        .expect("a picture file has a name")
        .to_string_lossy();
    let temporary = to.with_file_name(format!(".{name}.{}", std::process::id()));
    copy(from, &temporary)?;
    std::fs::rename(&temporary, to).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        format!(
            "cannot move {} to {}: {e}",
            temporary.display(),
            to.display()
        )
    })
}

#[cfg(test)]
#[path = "pictures_tests.rs"]
mod tests;
