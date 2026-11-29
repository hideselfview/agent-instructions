//! The platform harnesses the checker holds: the sources of the code that
//! takes an app's shots inside the app's own tests, which `builds shots
//! harness` writes into the app's checkout for its test bundle to compile,
//! and the host tools a capture runs beside them. The program carries each
//! file, so the harness an app compiles is the one of the builds that takes
//! its shots, and the capture version covers it (builds' build_source.rs).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// Each platform's list of files is a module of its own, so that a change to
// one platform's harness keeps the other's capture version (builds'
// build_source.rs).
mod android;
mod ios;
mod mac;
pub(crate) use android::ANDROID;
pub(crate) use ios::IOS;
pub(crate) use mac::MAC;

/// A file of a harness: its path in the harness's folder and its contents.
pub(crate) type File = (&'static str, &'static str);

/// One platform's harness.
pub(crate) struct Harness {
    /// The sources the app compiles: mac's in its shots test bundle,
    /// android's in its test source set, and ios's in two targets, from the
    /// folders of the two halves: `host` and `shared` in its shots host app,
    /// `tests` and `shared` in its UI-testing bundle.
    pub(crate) bundle: &'static [File],
    /// The tool that leases the shot display, `DISPLAY_TOOL`, with the
    /// sources it builds the display's keeper from; none for a platform
    /// whose shots need no display.
    pub(crate) display: Option<&'static [File]>,
}

/// The file of `Harness::display` that a shot's test runs.
pub(crate) const DISPLAY_TOOL: &str = "shot-display.py";

/// The file <name> of the harness folder <folder>, as the program carries
/// it. A <name> with a `/` is a file of a folder inside it.
macro_rules! file {
    ($folder:literal, $name:literal) => {
        (
            $name,
            include_str!(concat!("../../harness/", $folder, "/", $name)),
        )
    };
}
use file;

/// The `.gitignore` a written bundle folder holds: it keeps the folder out of
/// the app's commits, and marks the folder as one this command may replace.
const IGNORE: File = (
    ".gitignore",
    "# `builds shots harness` writes this folder whole, and replaces it.\n*\n",
);

#[derive(Debug, thiserror::Error)]
pub(crate) enum HarnessError {
    #[error(
        "{} holds files `builds shots harness` did not write: name a folder of its own, which it writes whole",
        .0.display()
    )]
    NotItsFolder(PathBuf),
    #[error("cannot write the harness at {}: {source}", path.display())]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

fn write_error(path: &Path) -> impl FnOnce(std::io::Error) -> HarnessError {
    let path = path.to_path_buf();
    move |source| HarnessError::Write { path, source }
}

impl Harness {
    /// Makes the folder <into> hold the bundle's sources and nothing else.
    /// A folder that already holds them keeps its files untouched, so that a
    /// build compiles nothing again. Otherwise the new folder is written
    /// beside <into> and then takes its place, so <into> never holds a part
    /// of the sources. Fails for a folder that holds files and is not one
    /// this wrote.
    pub(crate) fn write_bundle(&self, into: &Path) -> Result<(), HarnessError> {
        let files: Vec<File> = self.bundle.iter().copied().chain([IGNORE]).collect();
        let held = held(into)?;
        if let Some(held) = &held {
            if *held == wanted(&files) {
                return Ok(());
            }
            let ours = held
                .get(IGNORE.0)
                .is_some_and(|contents| contents.as_deref() == Some(IGNORE.1.as_bytes()));
            if !held.is_empty() && !ours {
                return Err(HarnessError::NotItsFolder(into.to_path_buf()));
            }
        }
        let into = std::path::absolute(into).map_err(write_error(into))?;
        let parent = into
            .parent()
            .ok_or_else(|| HarnessError::NotItsFolder(into.clone()))?;
        std::fs::create_dir_all(parent).map_err(write_error(parent))?;
        let beside = tempfile::Builder::new()
            .prefix(".harness-")
            .tempdir_in(parent)
            .map_err(write_error(parent))?;
        let fresh = beside.path().join("fresh");
        write_files(&fresh, &files)?;
        if held.is_some() {
            // The old folder goes away with `beside`.
            std::fs::rename(&into, beside.path().join("old")).map_err(write_error(&into))?;
        }
        std::fs::rename(&fresh, &into).map_err(write_error(&into))
    }
}

/// A display tool and its keeper's sources in a new temporary folder, which
/// goes away when the value is dropped.
pub(crate) fn write_display_tool(files: &[File]) -> Result<tempfile::TempDir, HarnessError> {
    let folder = tempfile::Builder::new()
        .prefix("builds-shot-display-tool-")
        .tempdir()
        .map_err(write_error(&std::env::temp_dir()))?;
    write_files(folder.path(), files)?;
    Ok(folder)
}

/// Writes <files> into the folder <folder>, which it makes with the folders
/// inside it that the files' paths name.
fn write_files(folder: &Path, files: &[File]) -> Result<(), HarnessError> {
    for (name, text) in files {
        let path = folder.join(name);
        let parent = path.parent().unwrap_or(folder);
        std::fs::create_dir_all(parent).map_err(write_error(parent))?;
        std::fs::write(&path, text).map_err(write_error(&path))?;
    }
    Ok(())
}

/// A folder's entries by their path in it, a folder inside it with the
/// entries it holds: a file's contents, and none for an entry that is no
/// file.
type Entries = BTreeMap<String, Option<Vec<u8>>>;

/// The entries of a folder that holds <files> and nothing else.
fn wanted(files: &[File]) -> Entries {
    let mut wanted = Entries::new();
    for (name, text) in files {
        let mut folder = Path::new(name).parent();
        while let Some(path) = folder.filter(|path| !path.as_os_str().is_empty()) {
            wanted.insert(path.to_string_lossy().into_owned(), None);
            folder = path.parent();
        }
        wanted.insert(name.to_string(), Some(text.as_bytes().to_vec()));
    }
    wanted
}

/// What the folder <folder> holds; no value when there is no folder.
fn held(folder: &Path) -> Result<Option<Entries>, HarnessError> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(write_error(folder)(error)),
    };
    let mut held = Entries::new();
    add_held(folder, entries, "", &mut held)?;
    Ok(Some(held))
}

/// Adds <entries>, those of <folder>, whose path in the folder `held` reads
/// is <prefix>, to <held>, with the entries of each folder among them.
fn add_held(
    folder: &Path,
    entries: std::fs::ReadDir,
    prefix: &str,
    held: &mut Entries,
) -> Result<(), HarnessError> {
    for entry in entries {
        let entry = entry.map_err(write_error(folder))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(write_error(&path))?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if kind.is_file() {
            held.insert(
                name,
                Some(std::fs::read(&path).map_err(write_error(&path))?),
            );
            continue;
        }
        held.insert(name.clone(), None);
        if kind.is_dir() {
            let inside = std::fs::read_dir(&path).map_err(write_error(&path))?;
            add_held(&path, inside, &format!("{name}/"), held)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "harness_tests.rs"]
mod tests;
