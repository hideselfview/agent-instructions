//! The record of each crate's compiles on a host: how long each took and
//! how many bytes it wrote, kept by the crate's key (`Key`). The compiler
//! wrapper adds a record after every compile that succeeds (rustc_wrapper.rs),
//! and the rule that sends a compile to another host reads the records
//! (remote_compile.rs).
//!
//! A key names what a compile's time depends on and not the commit: the
//! crate's name and its package's version, its crate types, what rustc emits,
//! whether it compiles tests, and the optimization level. Each key has one
//! file, `caches/compile-records/<first two hex digits>/<sha256 of the key>`
//! on the build volume, of one JSON line for each compile, the newest last,
//! which keeps the last `KEPT`. A compile's estimate on a host is the median
//! of the last `ESTIMATED_FROM` compiles that ran there (`estimate`), so that
//! one compile under load or one cache hit does not decide it.
//!
//! The prune deletes a key's file once no compile wrote it for `KEPT_DAYS`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::fail::{Context, Result};
use crate::places::Places;

/// The folder of the records in the build volume's `caches`.
pub const FOLDER: &str = "compile-records";

/// How many compiles a key's file keeps.
const KEPT: usize = 16;

/// How many of a host's latest compiles of a key its estimate reads.
pub const ESTIMATED_FROM: usize = 5;

/// How long the prune keeps a key's file that no compile wrote.
pub const KEPT_DAYS: i64 = 30;

/// The records' folder on the volume of <places>.
pub fn root(places: &Places) -> PathBuf {
    places.caches().join(FOLDER)
}

/// What a crate's compiles are recorded by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key(String);

impl Key {
    /// The key of the compile of rustc's arguments <args>, whose package's
    /// version <env> reads from `CARGO_PKG_VERSION`; None when <args> name
    /// no crate.
    pub fn of(args: &[OsString], env: &dyn Fn(&str) -> Option<OsString>) -> Option<Key> {
        let words: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let (mut name, mut types, mut emit, mut test, mut opt) =
            (None, Vec::new(), None, false, "0".to_string());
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
            if let Some(value) = value_of("--crate-name") {
                name = Some(value);
            } else if let Some(value) = value_of("--crate-type") {
                types.push(value);
            } else if let Some(value) = value_of("--emit") {
                emit = Some(value);
            } else if word == "--test" {
                test = true;
            } else if let Some(setting) = value_of("-C") {
                if let Some(level) = setting.strip_prefix("opt-level=") {
                    opt = level.to_string();
                }
            } else if let Some(level) = word.strip_prefix("-Copt-level=") {
                opt = level.to_string();
            }
            at += 1;
        }
        let version = env("CARGO_PKG_VERSION")
            .map(|version| version.to_string_lossy().into_owned())
            .unwrap_or_default();
        types.sort();
        Some(Key(format!(
            "{} {version} {} {}{} opt-level={opt}",
            name?,
            types.join(","),
            emit.unwrap_or_default(),
            if test { " test" } else { "" },
        )))
    }

    /// The key as text, for the lines that name it.
    pub fn text(&self) -> &str {
        &self.0
    }

    /// The key's file under <root>.
    fn file(&self, root: &Path) -> PathBuf {
        let hash: String = Sha256::digest(self.0.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        root.join(&hash[..2]).join(hash)
    }
}

/// One compile of a key.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Compile {
    /// The key, as text.
    pub key: String,
    /// When the compile ended, in milliseconds since 1970.
    pub at_ms: i64,
    /// The host the compile ran on: `local` for the host whose record this
    /// is, else the host it went to (remote_compile.rs).
    pub host: String,
    /// How long the compile took: on another host, from the start of the
    /// copy of its inputs to the end of the copy of its outputs.
    pub ms: u64,
    /// The bytes of the files the compile wrote.
    pub out_bytes: u64,
    /// For a compile on another host, the bytes of the inputs builds sent
    /// there.
    pub sent_bytes: Option<u64>,
}

/// Adds <compile> to the records of its key under <root>, keeping the last
/// `KEPT`.
pub fn add(root: &Path, key: &Key, compile: &Compile) -> Result<()> {
    use std::io::{Read, Seek, Write};
    let file = key.file(root);
    let folder = file.parent().expect("a key's file is in a folder");
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    let mut open = crate::flock::lock_creating(&file, libc::LOCK_EX)?;
    let mut text = String::new();
    open.read_to_string(&mut text)
        .context(|| format!("reading {}", file.display()))?;
    let line = serde_json::to_string(compile).expect("a record serializes");
    let mut lines: Vec<&str> = text.lines().collect();
    lines.push(&line);
    let kept = &lines[lines.len().saturating_sub(KEPT)..];
    let mut written = kept.join("\n");
    written.push('\n');
    open.set_len(0)
        .and_then(|()| open.seek(std::io::SeekFrom::Start(0)))
        .and_then(|_| open.write_all(written.as_bytes()))
        .context(|| format!("writing {}", file.display()))
}

/// The compiles of <key> under <root>, the oldest first; none when no compile
/// of it was recorded. A line that does not read fails.
pub fn read(root: &Path, key: &Key) -> Result<Vec<Compile>> {
    let file = key.file(root);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => crate::fail!("reading {}: {error}", file.display()),
    };
    text.lines()
        .map(|line| {
            serde_json::from_str(line)
                .context(|| format!("reading the record {line:?} in {}", file.display()))
        })
        .collect()
}

/// What a key's compiles on one host took (`estimate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Estimate {
    pub ms: u64,
    pub out_bytes: u64,
}

/// The median time and output bytes of the last `ESTIMATED_FROM` of
/// <compiles> that ran on <host>, None when none did.
pub fn estimate(compiles: &[Compile], host: &str) -> Option<Estimate> {
    let latest: Vec<&Compile> = compiles
        .iter()
        .rev()
        .filter(|compile| compile.host == host)
        .take(ESTIMATED_FROM)
        .collect();
    if latest.is_empty() {
        return None;
    }
    let median = |value: fn(&Compile) -> u64| {
        let mut values: Vec<u64> = latest.iter().map(|compile| value(compile)).collect();
        values.sort_unstable();
        values[values.len() / 2]
    };
    Some(Estimate {
        ms: median(|compile| compile.ms),
        out_bytes: median(|compile| compile.out_bytes),
    })
}

/// Deletes the key files that no compile wrote for `KEPT_DAYS` (prune.rs).
pub fn prune(tool: &crate::tool::Tool, run: crate::prune::Run) {
    crate::prune::prune_unwritten_files(
        tool,
        run,
        (&root(&tool.places), KEPT_DAYS),
        &format!("records of crates' compiles, written by no compile for {KEPT_DAYS} days"),
    );
}

#[cfg(test)]
#[path = "compile_record_tests.rs"]
mod tests;
