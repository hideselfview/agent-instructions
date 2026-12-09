//! The lock that makes a second checkout wait for the compile of a crate that
//! another checkout is compiling. sccache starts a compile for each request
//! that finds nothing cached, so two checkouts that compile one crate at once
//! both compile it. With the lock, the second waits, then runs sccache and
//! gets the cache hit.
//!
//! A compile's key is the SHA-256 of what decides its output: the command's
//! words with the folder rustc runs in replaced by `.` (as the path remap
//! does), the bytes of each file an `--extern` names, which exist before the
//! compile, and the path and bytes of each file under the crate's source folder
//! (`CARGO_MANIFEST_DIR`) that is not in a folder whose name starts with
//! `target`. A part that cannot be read is left out of the key. The lock is an
//! exclusive `flock` on `caches/compile-locks/<first two hex digits>/<key>`
//! that the wrapper holds while sccache runs; the OS frees it when the process
//! ends, and the prune deletes lock files that no compile took for a day.
//!
//! A compile that sccache does not cache takes no lock, since waiting gains
//! nothing: crate types bin, dylib, cdylib and proc-macro, a command that
//! names no crate type, and an incremental compile. A lock that cannot be
//! taken never fails the compile: it runs without the lock.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::places::Places;

/// The lock folder in the build volume's `caches`.
pub const FOLDER: &str = "compile-locks";

/// The folder of the compile locks on the volume of <places>.
pub fn root(places: &Places) -> PathBuf {
    places.caches().join(FOLDER)
}

/// The crate types sccache does not cache.
const UNCACHED: [&str; 4] = ["bin", "dylib", "cdylib", "proc-macro"];

/// The key of the compile of rustc's arguments <args> in <folder>, whose crate
/// is in <manifest_dir>; None for a compile that takes no lock.
pub fn key(args: &[OsString], folder: &Path, manifest_dir: Option<&Path>) -> Option<String> {
    let words: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut types = Vec::new();
    let mut externs = Vec::new();
    let mut incremental = false;
    let mut at = 0;
    while at < words.len() {
        let word = words[at].as_str();
        let mut value_of = |flag: &str| -> Option<String> {
            if word == flag {
                at += 1;
                words.get(at).cloned()
            } else {
                word.strip_prefix(&format!("{flag}=")).map(str::to_string)
            }
        };
        if let Some(value) = value_of("--crate-type") {
            types.extend(value.split(',').map(str::to_string));
        } else if let Some(value) = value_of("--extern") {
            if let Some((_, path)) = value.split_once('=') {
                externs.push(path.to_string());
            }
        } else if word == "-C" {
            at += 1;
            incremental |= words
                .get(at)
                .is_some_and(|setting| setting.starts_with("incremental="));
        } else if word.starts_with("-Cincremental=") {
            incremental = true;
        }
        at += 1;
    }
    if incremental || types.is_empty() || types.iter().any(|kind| UNCACHED.contains(&kind.as_str()))
    {
        return None;
    }
    let mut hash = Sha256::new();
    let mut part = |label: &str, bytes: &[u8]| {
        hash.update(label.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    let folder_text = folder.to_string_lossy();
    for word in &words {
        part("word", word.replace(folder_text.as_ref(), ".").as_bytes());
    }
    for path in externs {
        let path = folder.join(path);
        if let Ok(bytes) = std::fs::read(&path) {
            part("extern", &bytes);
        }
    }
    if let Some(manifest_dir) = manifest_dir {
        let mut files = Vec::new();
        sources(manifest_dir, &mut files);
        files.sort();
        for file in files {
            let Ok(bytes) = std::fs::read(&file) else {
                continue;
            };
            let name = file.strip_prefix(manifest_dir).unwrap_or(&file);
            part("source", name.to_string_lossy().as_bytes());
            part("bytes", &bytes);
        }
    }
    Some(
        hash.finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// Adds to <found> the files under <folder> that are not in a folder whose name
/// starts with `target`, leaving out what it cannot list.
pub fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.filter_map(|entry| entry.ok()) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if !entry.file_name().to_string_lossy().starts_with("target") {
                sources(&entry.path(), found);
            }
        } else if kind.is_file() {
            found.push(entry.path());
        }
    }
}

/// Takes the exclusive lock of <key> under <root>, waiting while another
/// compile holds it. None when the lock cannot be taken, which leaves the
/// compile to run without it. The lock lasts as long as the file returned.
pub fn take(root: &Path, key: &str) -> Option<std::fs::File> {
    let folder = root.join(&key[..2]);
    std::fs::create_dir_all(&folder).ok()?;
    let path = folder.join(key);
    loop {
        let file = crate::flock::open_creating(&path).ok()?;
        crate::flock::lock_io(&file, libc::LOCK_EX).ok()?;
        // A prune that removed the file after this opened it left a lock on a
        // file that keeps no one out: open the file at the path again.
        if crate::flock::names(&file, &path).ok()? {
            // The time says when a compile last took the lock (the prune).
            let _ = file.set_modified(std::time::SystemTime::now());
            return Some(file);
        }
    }
}
