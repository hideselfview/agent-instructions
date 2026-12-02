//! Deleting a folder tree that builds owns whatever its permissions.
//!
//! `std::fs::remove_dir_all` fails on a folder without write permission for
//! its owner, such as a git worktree's folder that a test made read-only. A
//! folder builds owns is its to delete, so `remove` restores the owner's
//! permissions on the folders it cannot delete and deletes again.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Deletes <path> and all it contains. A missing <path> is deleted already.
pub fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            allow_owner(path)?;
            std::fs::remove_dir_all(path)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Gives the owner read, write and search permission on <path> and each
/// folder under it, without following a symlink.
fn allow_owner(path: &Path) -> io::Result<()> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() {
        return Ok(());
    }
    let mode = metadata.permissions().mode();
    if mode & 0o700 != 0o700 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode | 0o700))?;
    }
    for entry in std::fs::read_dir(path)? {
        allow_owner(&entry?.path())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_a_read_only_folder_inside_is_deleted_whole() {
        let top = std::env::temp_dir().join(format!("owned-tree-{}", std::process::id()));
        let inner = top.join("a/b");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("file"), "x").unwrap();
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o555)).unwrap();
        std::fs::set_permissions(top.join("a"), std::fs::Permissions::from_mode(0o000)).unwrap();
        remove(&top).unwrap();
        assert!(!top.exists());
    }

    #[test]
    fn a_missing_folder_is_already_deleted() {
        remove(Path::new("/nonexistent/builds-owned-tree")).unwrap();
    }
}
