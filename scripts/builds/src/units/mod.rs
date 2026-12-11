//! The helpers that deletions share, and cargo's git checkouts
//! (`git_checkouts`).

pub mod git_checkouts;

use std::path::{Path, PathBuf};

use crate::fail;
use crate::fail::{Context, Result, gone};
use crate::whole_file::stat;

/// Is <path> a folder, following links? A path that does not exist is not.
pub fn is_folder(path: &Path) -> Result<bool> {
    Ok(stat(path)?.is_some_and(|meta| meta.is_dir()))
}

/// File names in <dir> as text; a name that is not UTF-8 is left out.
pub fn names_in(dir: &Path) -> Result<Vec<String>> {
    let entries = std::fs::read_dir(dir).context(|| format!("listing {}", dir.display()))?;
    names_of(dir, entries)
}

/// File names in <dir>, or none when <dir> does not exist (it, or a folder
/// above it, is missing or is a file). Any other failure to list it is an
/// error that names it.
pub fn names_if_present(dir: &Path) -> Result<Vec<String>> {
    match std::fs::read_dir(dir) {
        Ok(entries) => names_of(dir, entries),
        Err(error) if gone(&error) => Ok(Vec::new()),
        Err(error) => fail!("listing {}: {error}", dir.display()),
    }
}

/// The names <entries>, a listing of <dir>, holds as text.
fn names_of(dir: &Path, entries: std::fs::ReadDir) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", dir.display()))?;
        if let Some(name) = entry.file_name().to_str() {
            names.push(name.to_string());
        }
    }
    Ok(names)
}

pub fn remove(path: &Path) -> Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error),
    };
    match result {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            fail!("deleting {}: {error}", path.display())
        }
        _ => Ok(()),
    }
}

/// Whether a dry argument asks for a dry run. Anything but 0 or 1 is a
/// mistake, never a real deletion.
fn run(text: &str) -> Result<crate::prune::Run> {
    match text {
        "0" => Ok(crate::prune::Run::Real),
        "1" => Ok(crate::prune::Run::Dry),
        _ => fail!("{}", crate::command::Command::group_usage_text("units")),
    }
}

/// `builds units git-checkouts`.
pub fn cmd_git_checkouts(args: &crate::args::Args) -> Result<()> {
    let [cargo_home, dry, lockfiles @ ..] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Units(crate::command::units::GitCheckouts).usage_text()
        );
    };
    let lockfiles: Vec<PathBuf> = lockfiles.iter().map(PathBuf::from).collect();
    let freed = git_checkouts::prune_git_checkouts(Path::new(cargo_home), run(dry)?, || {
        Ok(Some(lockfiles))
    })?;
    crate::output::answer_line(freed);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dry argument other than 0 or 1 fails with the usage and deletes
    /// nothing.
    #[test]
    fn a_dry_argument_other_than_0_or_1_fails() {
        let scratch = crate::testing::Scratch::new("units-dry-arg");
        let folder = scratch.dir.join("target");
        let file = folder.join("debug/deps/libgone-0123456789abcdef.rlib");
        crate::testing::fill(&file, 4);
        let words = |list: &[&str]| -> Vec<String> { list.iter().map(|w| w.to_string()).collect() };
        for dry in ["yes", "true", "2", ""] {
            let cargo_home = scratch.dir.join("cargo").display().to_string();
            for (args, result) in [(
                words(&[&cargo_home, dry]),
                crate::args::Args::of(
                    crate::command::Command::Units(crate::command::units::GitCheckouts),
                    &words(&[&cargo_home, dry]),
                )
                .and_then(|args| cmd_git_checkouts(&args)),
            )] {
                match result {
                    Err(crate::fail::Fail::Message(message)) => assert!(
                        message.starts_with("usage: builds units"),
                        "{args:?}: {message}"
                    ),
                    Err(other) => panic!("{args:?} failed without the usage: {other:?}"),
                    Ok(()) => panic!("{args:?} ran"),
                }
            }
        }
        assert!(file.exists(), "a rejected dry argument deleted a file");
    }

    /// A missing path is no folder, but a path that cannot be read is an
    /// error that names it.
    #[test]
    fn a_path_that_cannot_be_read_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::testing::Scratch::new("units-unreadable");
        assert!(!is_folder(&scratch.dir.join("gone")).unwrap());
        let locked = scratch.dir.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let inside = locked.join("x");
        let read = is_folder(&inside);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        match read {
            Err(crate::fail::Fail::Message(message)) => {
                assert!(message.contains(&inside.display().to_string()), "{message}")
            }
            other => panic!("a path that cannot be read gave {other:?}"),
        }
    }
}
