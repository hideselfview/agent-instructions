//! The folder `builds install` and `builds host setup` put builds in.

use std::path::{Path, PathBuf};

/// The folder that holds builds on a Mac whose home is <home>.
pub fn bin(home: &Path) -> PathBuf {
    home.join(".local/bin")
}

/// The path of the program <name> in `bin`.
pub fn path(home: &Path, name: &str) -> PathBuf {
    bin(home).join(name)
}
