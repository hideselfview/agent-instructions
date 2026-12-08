//! Scratch boards: boards that no commit holds,
//! `design/mocks/scratch.<name>.dc.html` (`SCRATCH_PREFIX`), which each design
//! repo's .gitignore leaves out. A design session draws versions of a board
//! on one, side by side, and shows the person its scratch view
//! (daemon/scratch_view.rs) until they pick one (decision #349).

use std::path::Path;

use boards::{BOARD_SUFFIX, MOCKS, board_name};

use crate::fail;
use crate::fail::{Context, Result};

/// How a scratch board's name starts: its path is
/// `design/mocks/scratch.<name>.dc.html`, the pattern that each design repo's
/// .gitignore holds.
const SCRATCH_PREFIX: &str = "scratch.";

/// Is the board named <name> a scratch board?
pub fn is_scratch(name: &str) -> bool {
    name.starts_with(SCRATCH_PREFIX)
}

/// A file in a worktree's design/mocks whose name says it is a scratch
/// board (`scratch.*.dc.html`): its file name, and the board's name, or why
/// the file's name names no board.
pub struct ScratchFile {
    pub file: String,
    pub board: Result<String>,
}

/// The scratch board files in the worktree whose top is <top>, in file name
/// order.
pub fn files_in(top: &Path) -> Result<Vec<ScratchFile>> {
    let mocks = top.join(MOCKS);
    let entries = match std::fs::read_dir(&mocks) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", mocks.display()),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", mocks.display()))?;
        let file = entry.file_name().to_string_lossy().into_owned();
        if let Some(name) = file.strip_suffix(BOARD_SUFFIX)
            && is_scratch(name)
        {
            let board = board_name(name).map_err(Into::into);
            files.push(ScratchFile { file, board });
        }
    }
    files.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(files)
}
