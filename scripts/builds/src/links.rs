//! The folder `builds install` and `builds host setup` put builds in, and
//! how builds replaces a link.

use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};

/// The folder that holds builds on a Mac whose home is <home>.
pub fn bin(home: &Path) -> PathBuf {
    home.join(".local/bin")
}

/// The path of the program <name> in `bin`.
pub fn path(home: &Path, name: &str) -> PathBuf {
    bin(home).join(name)
}

/// Points <link> at <dest>, replacing whatever link is there in one rename,
/// so no tool ever finds the path missing.
pub fn replace_link(dest: &Path, link: &Path) -> Result<()> {
    let name = link
        .file_name()
        .expect("a link has a name")
        .to_string_lossy();
    let staged: PathBuf = link.with_file_name(format!(
        ".{name}.builds-link.{}",
        crate::text::staged_suffix()
    ));
    std::os::unix::fs::symlink(dest, &staged)
        .context(|| format!("linking {}", staged.display()))?;
    std::fs::rename(&staged, link).context(|| format!("linking {}", link.display()))
}
