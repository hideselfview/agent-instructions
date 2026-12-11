//! Making a build root, `<volume>/<repo>/<checkout>` (checkout.rs `Root`),
//! and deleting one or a folder inside it.

use std::path::{Path, PathBuf};

use crate::checkout::{Checkout, Root};
use crate::evict::{Evicted, Removal, evict};
use crate::fail::{Context, Result};
use crate::tool::Tool;

/// Makes <checkout>'s build root, with the marker that names the checkout,
/// and returns the root's path.
pub fn make(tool: &Tool, checkout: &Checkout) -> Result<PathBuf> {
    let root = checkout.build_root(&tool.places);
    std::fs::create_dir_all(&root).context(|| format!("creating {}", root.display()))?;
    Root::mark(&root, &checkout.top)?;
    Ok(root)
}

/// Deletes <dir> whole unless a build uses it (`evict::evict`).
pub fn delete(tool: &Tool, dir: &Path, removal: Removal) -> Result<Evicted> {
    evict(&tool.places, &tool.system, dir, removal, &tool.deleted)
}

#[cfg(test)]
#[path = "roots_tests.rs"]
mod tests;
