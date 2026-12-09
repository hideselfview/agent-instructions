//! The store of compiles that `builds-rustc` answers itself, without sccache
//! or rustc. sccache keeps each compile compressed, so each cache hit writes
//! every output again in full. This store keeps each compile's outputs as
//! clones, and a hit clones them into place, which writes no data blocks.
//!
//! A compile's record is the folder
//! `caches/compile-hits/<first two hex digits>/<key>/<inputs>/` on the build
//! volume. It holds a clone of each output whose bytes are the same in every
//! checkout (the rmeta and the rlib), and `compile.json`, which holds:
//!   - the dep-info file, the one output that names its checkout;
//!   - what the compile printed on stdout and stderr, which cargo reads;
//!   - each source file the dep-info names, with its SHA-256, but those
//!     whose bytes the lock's key holds;
//!   - each variable the dep-info names as read (`env!`), with its value.
//!
//! In the texts, the folder the compile ran in and the checkout it built, and
//! the start of each path in them, are marks (roots.rs), which the folders of
//! the compile a record answers replace.
//!
//! The key is the SHA-256 of what decides the compile before it runs: its
//! lock's key (compile_lock.rs: the words, the externs' bytes and the crate's
//! sources), the compiler's identity, the argument the wrapper adds for the
//! build script's output folder, the `CARGO_*` variables and those rustc
//! reads itself (the deployment targets, `SDKROOT`, `RUSTC_BOOTSTRAP` and
//! `RUST_TARGET_PATH`), and the bytes of each static library the crate
//! bundles. The two folders are marks in the added argument and the
//! variables too, as sccache's base folders strip them, so a crate built in
//! one checkout answers the same compile in every other. `<inputs>` is the
//! SHA-256 of the sources and variables the record holds, which only the
//! dep-info names: files outside the crate's folder, such as what its build
//! script wrote, and the variables the crate reads. A variable's value has
//! the marks too, except `CARGO_MANIFEST_DIR` and `CARGO_MANIFEST_PATH`: a
//! crate that compiles in its own folder's path gets only its own checkout's
//! compile, as sccache has it with `SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS`.
//!
//! A compile goes through the store only when rustc itself is the compiler,
//! the crate is a library (`lib` or `rlib`), and it emits only dep-info,
//! metadata and the rlib, into `--out-dir`. The compiler's identity is the
//! path, size, inode and modification time of rustc and of the toolchain's
//! `librustc_driver` libraries, which a new toolchain replaces. The store
//! needs clones, so it works only on macOS.
//!
//! A hit clones each kept output to a hidden name beside its place, with the
//! current time, which a compile that wrote it would give it, and moves it into
//! place, writes the dep-info file with the compile's folders, then prints
//! what the compile printed. A record that does not match, such as one whose
//! sources changed, answers nothing, and a failed placement compiles as if
//! there were no record. After a compile succeeds, the wrapper records it,
//! replacing a record of the same key and inputs, and a recording that fails
//! changes no output and prints one line why.
//!
//! It is a capped store (capped_store.rs): each record is a unit, whose use
//! is the time of its `compile.json`, which each hit sets, and which a hit
//! holds as the unit's reader lock while it reads the record. Each record
//! makes its own room as it is added (store_room.rs), so the store stays
//! under `CAP_KIB`.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::clone_store;
use super::compile_lock::Key;
use super::roots::Roots;
use crate::capped_store::{self, Group, Kept, Use};
use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;
use crate::prune::Run;
use crate::tool::Tool;

/// The store's folder in the build volume's `caches`.
pub const FOLDER: &str = "compile-hits";

/// How much the store may hold. Its files share blocks with the outputs
/// they were cloned from and into, so the cap bounds what the store alone
/// would keep once every checkout deletes its target.
pub const CAP_KIB: u64 = 16 * 1024 * 1024;

/// The file of a record that holds what it is, and whose time is its use.
const RECORD: &str = "compile.json";

/// The variables a record holds with the folder left in: a crate that reads
/// them compiles in its checkout's path.
const VERBATIM: [&str; 2] = ["CARGO_MANIFEST_DIR", "CARGO_MANIFEST_PATH"];

/// The store's folder on the volume of <places>.
pub fn root(places: &Places) -> PathBuf {
    places.caches().join(FOLDER)
}

/// A compile the store can answer and record.
pub struct Compile {
    root: PathBuf,
    key: String,
    roots: Roots,
    out_dir: PathBuf,
    /// The outputs whose bytes are the same in every checkout, as names in
    /// `out_dir`: the rmeta, then the rlib, as the compile emits them.
    kept: Vec<String>,
    /// The name of the dep-info file in `out_dir`.
    dep_info: String,
    /// The files whose bytes the lock's key holds.
    keyed: BTreeSet<PathBuf>,
    /// The environment the compile runs in.
    env: Vec<(OsString, OsString)>,
}

/// What a compile printed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Printed {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Printed {
    /// Prints it again, as the compile did.
    pub fn print(&self) {
        // A stream that nobody reads takes nothing, as for the compile.
        let mut stdout = crate::output::child_stdout();
        let _ = stdout.write_all(&self.stdout).and_then(|()| stdout.flush());
        let _ = crate::output::child_stderr().write_all(&self.stderr);
    }
}

/// A record's `compile.json`. Its texts have the compile's roots as marks.
#[derive(Debug, Serialize, Deserialize)]
struct Record {
    /// Each source file the dep-info names, with its SHA-256.
    sources: Vec<(String, String)>,
    /// Each variable the dep-info names, with its value; None when unset.
    env: Vec<(String, Option<String>)>,
    /// The dep-info file.
    dep_info: String,
    stdout: String,
    stderr: String,
}

impl Compile {
    /// The compile of rustc's arguments <args> (the compiler, then its
    /// arguments) with the roots <roots>, with the argument <added> the wrapper adds
    /// for its build script's output folder, the lock key <lock_key> and the
    /// environment <env>, in the store at <root>. None for a compile the
    /// store does not answer.
    pub fn of(
        root: &Path,
        args: &[OsString],
        roots: &Roots,
        added: Option<&OsStr>,
        lock_key: &Key,
        env: Vec<(OsString, OsString)>,
    ) -> Option<Compile> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        // The dep-info file escapes these, and the marks would then miss
        // them.
        if roots
            .texts()?
            .iter()
            .any(|root| root.contains([' ', '\\', '\n', '\0']))
        {
            return None;
        }
        // The lock key reads each word as text, so words that are no text
        // could share a key.
        if args.iter().any(|arg| arg.to_str().is_none()) {
            return None;
        }
        let identity = match identity(Path::new(args.first()?)) {
            Ok(identity) => identity?,
            Err(fail) => {
                crate::output::note(format!(
                    "builds-rustc: compiling with no record: {}",
                    fail.text()
                ));
                return None;
            }
        };
        let kinds = super::crate_types(args);
        let library = !kinds.is_empty() && kinds.iter().all(|kind| kind == "lib" || kind == "rlib");
        let emits: Vec<String> = super::flag_values(args, "--emit")
            .iter()
            .flat_map(|kinds| kinds.split(',').map(str::to_string))
            .collect();
        let emitted = emits.iter().any(|kind| kind == "dep-info")
            && emits
                .iter()
                .all(|kind| ["dep-info", "metadata", "link"].contains(&kind.as_str()));
        if !library || !emitted || super::incremental(args) || other_outputs(args) {
            return None;
        }
        let name = super::flag_value(args, "--crate-name")?;
        let out_dir = super::out_dir(args)?;
        let mut hash = crate::key_hash::KeyHash::default();
        hash.part("lock", lock_key.text.as_bytes());
        hash.part("compiler", identity.as_bytes());
        if let Some(added) = added {
            hash.part("added", roots.marked(added.to_str()?).as_bytes());
        }
        let mut keyed: Vec<(&str, &str)> = Vec::new();
        for (name, value) in &env {
            // Every keyed variable's name is text.
            if let Some(name) = name.to_str().filter(|name| keyed_variable(name)) {
                keyed.push((name, value.to_str()?));
            }
        }
        keyed.sort();
        for (name, value) in keyed {
            hash.part("variable", name.as_bytes());
            hash.part("value", roots.marked(value).as_bytes());
        }
        let native_folders = native_folders(args);
        for file in super::short_flag_values(args, "-l")
            .iter()
            .filter_map(|value| static_library(value))
        {
            let library = native_folders
                .iter()
                .map(|native| roots.folder().join(native).join(&file))
                .find(|path| path.is_file())?;
            match std::fs::read(&library) {
                Ok(bytes) => hash.part("static", &bytes),
                Err(error) => {
                    crate::output::note(format!(
                        "builds-rustc: compiling {name} with no record: reading {}: {error}",
                        library.display()
                    ));
                    return None;
                }
            }
        }
        let key = hash.hex();
        let stem = format!("{name}{}", super::extra_filename(args));
        let mut kept = Vec::new();
        if emits.iter().any(|kind| kind == "metadata") {
            kept.push(format!("lib{stem}.rmeta"));
        }
        if emits.iter().any(|kind| kind == "link") {
            kept.push(format!("lib{stem}.rlib"));
        }
        Some(Compile {
            root: root.to_path_buf(),
            key,
            roots: roots.clone(),
            out_dir: roots.folder().join(out_dir),
            kept,
            dep_info: format!("{stem}.d"),
            keyed: lock_key.sources.clone(),
            env,
        })
    }

    /// The folder of the records of this compile's key.
    fn records(&self) -> PathBuf {
        self.root.join(&self.key[..2]).join(&self.key)
    }

    /// Puts in place the outputs of a recorded compile with the same inputs
    /// and returns what it printed; None when the store has none, or when
    /// the placement failed, which a line on stderr says.
    pub fn place(&self) -> Option<Printed> {
        match self.try_place() {
            Ok(placed) => placed,
            Err(fail) => {
                crate::output::note(format!(
                    "builds-rustc: compiling {}, whose record could not be placed: {}",
                    self.dep_info,
                    fail.text()
                ));
                None
            }
        }
    }

    fn try_place(&self) -> Result<Option<Printed>> {
        let records = self.records();
        if !records.is_dir() {
            return Ok(None);
        }
        // Held while reading, so that no prune deletes the record meanwhile.
        let _reading = capped_store::writing(&self.root)?;
        for (_, folder) in capped_store::folders_in(&records)? {
            let file = folder.join(RECORD);
            // Held while reading, so that no add moves the record out
            // meanwhile. An add moves a record's whole folder, so a record
            // whose folder is gone answers nothing, and one whose folder
            // lacks its compile.json is damaged.
            let Some(_held) = capped_store::hold_unit(&file)? else {
                if folder
                    .try_exists()
                    .context(|| format!("checking {}", folder.display()))?
                {
                    fail!("the compile record {} has no {RECORD}", folder.display());
                }
                continue;
            };
            let text = std::fs::read(&file).context(|| format!("reading {}", file.display()))?;
            let record: Record = match serde_json::from_slice(&text) {
                Ok(record) => record,
                Err(error) => fail!("reading {}: {error}", file.display()),
            };
            if !self.matches(&record) {
                continue;
            }
            self.put(&folder, &record)?;
            // The record's outputs are in place, so a failure to mark it used
            // fails no compile, but the cap then deletes the record sooner.
            if let Err(fail) = capped_store::mark_used(&file) {
                crate::output::note(format!("builds-rustc: {}", fail.text()));
            }
            return Ok(Some(Printed {
                stdout: self.roots.unmarked(&record.stdout).into_bytes(),
                stderr: self.roots.unmarked(&record.stderr).into_bytes(),
            }));
        }
        Ok(None)
    }

    /// Whether <record> was made from the same sources and variables as this
    /// compile would read.
    fn matches(&self, record: &Record) -> bool {
        for (name, value) in &record.env {
            if self.variable(name) != Some(value.clone()) {
                return false;
            }
        }
        // A source that is gone, or that cannot be read, is not the record's.
        record.sources.iter().all(|(path, hash)| {
            clone_store::hash_file(&self.source(path)).is_ok_and(|actual| &actual == hash)
        })
    }

    /// The file a record's source path <path> names in this compile.
    fn source(&self, path: &str) -> PathBuf {
        self.roots.folder().join(self.roots.unmarked(path))
    }

    /// The value of the variable <name> as a record holds it: None when its
    /// value is no text.
    fn variable(&self, name: &str) -> Option<Option<String>> {
        let value = self
            .env
            .iter()
            .find(|(each, _)| each.as_os_str() == OsStr::new(name))
            .map(|(_, value)| value);
        let Some(value) = value else {
            return Some(None);
        };
        let value = value.to_str()?;
        Some(Some(if VERBATIM.contains(&name) {
            value.to_string()
        } else {
            self.roots.marked(value)
        }))
    }

    /// Clones the kept outputs of the record in <folder> into place, then
    /// writes the dep-info file.
    fn put(&self, folder: &Path, record: &Record) -> Result<()> {
        for name in &self.kept {
            self.placed(name, |temp| {
                clone_store::clone(&folder.join(name), temp)?;
                clone_store::set_modified_now(temp)
            })?;
        }
        let text = self.roots.unmarked(&record.dep_info);
        self.placed(&self.dep_info, |temp| {
            std::fs::write(temp, &text).context(|| format!("writing {}", temp.display()))
        })
    }

    /// Makes the output <name> with <make>, which writes a file at the hidden
    /// path it is given, then moves that file into place.
    fn placed(&self, name: &str, make: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
        let temp = self
            .out_dir
            .join(format!(".{name}.hit-{}", crate::text::staged_suffix()));
        let target = self.out_dir.join(name);
        let done = make(&temp).and_then(|()| {
            std::fs::rename(&temp, &target)
                .context(|| format!("moving {} over {}", temp.display(), target.display()))
        });
        if done.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        done
    }

    /// Records this compile, which succeeded and printed <printed>. A
    /// recording that fails prints one line why.
    pub fn record(&self, printed: &Printed) {
        if let Err(fail) = self.try_record(printed) {
            crate::output::note(format!(
                "builds-rustc: kept no record of the compile of {}: {}",
                self.dep_info,
                fail.text()
            ));
        }
    }

    fn try_record(&self, printed: &Printed) -> Result<()> {
        let file = self.out_dir.join(&self.dep_info);
        let text =
            std::fs::read_to_string(&file).context(|| format!("reading {}", file.display()))?;
        let read = super::dep_info::parse(&text);
        let mut sources = Vec::new();
        for path in read.read {
            let source = self.roots.folder().join(&path);
            if !self.keyed.contains(&source) {
                sources.push((self.roots.marked(&path), clone_store::hash_file(&source)?));
            }
        }
        let mut env = Vec::new();
        for name in read.env {
            let Some(value) = self.variable(&name) else {
                fail!("the variable {name} holds no text");
            };
            env.push((name, value));
        }
        let (Ok(stdout), Ok(stderr)) = (
            std::str::from_utf8(&printed.stdout),
            std::str::from_utf8(&printed.stderr),
        ) else {
            fail!("the compile printed what is not text");
        };
        let inputs = match serde_json::to_vec(&(&sources, &env)) {
            Ok(bytes) => crate::text::hex(Sha256::digest(&bytes).as_slice()),
            Err(error) => fail!("writing the inputs: {error}"),
        };
        let record = Record {
            sources,
            env,
            dep_info: self.roots.marked(&text),
            stdout: self.roots.marked(stdout),
            stderr: self.roots.marked(stderr),
        };
        let staging = capped_store::stage(&self.root, self.records().join(inputs), "compile")?;
        for name in &self.kept {
            clone_store::clone(&self.out_dir.join(name), &staging.dir().join(name))?;
        }
        let json = match serde_json::to_vec(&record) {
            Ok(json) => json,
            Err(error) => fail!("writing the record: {error}"),
        };
        let record_file = staging.dir().join(RECORD);
        std::fs::write(&record_file, json)
            .context(|| format!("writing {}", record_file.display()))?;
        let room = crate::store_room::Room {
            root: &self.root,
            cap_kib: CAP_KIB,
        };
        match room.add(
            staging,
            || room_units(&self.root),
            |staging| staging.place(),
        )? {
            crate::store_room::Added::Put => Ok(()),
            crate::store_room::Added::NoRoom { kib } => fail!(
                "the record takes {}, and the store's {} cap has no room for it",
                crate::text::human(kib),
                crate::text::human(CAP_KIB)
            ),
        }
    }
}

/// Whether the variable <name> goes into a compile's key: cargo's, which
/// proc macros read, and those rustc reads for the target.
fn keyed_variable(name: &str) -> bool {
    (name == "CARGO" || name.starts_with("CARGO_")) && name != "CARGO_MAKEFLAGS"
        || name.ends_with("_DEPLOYMENT_TARGET")
        || ["SDKROOT", "RUSTC_BOOTSTRAP", "RUST_TARGET_PATH"].contains(&name)
}

/// The identity of the compiler <program>: the path, size, inode and
/// modification time of it and of each `librustc_driver` library of its
/// toolchain. None for a compiler that is not rustc, or not in a toolchain's
/// `bin` beside a `lib` that holds such a library; an error when a file of
/// the toolchain cannot be read.
fn identity(program: &Path) -> Result<Option<String>> {
    if !program.is_absolute() || program.file_name() != Some(OsStr::new("rustc")) {
        return Ok(None);
    }
    let Some(top) = program.parent().and_then(Path::parent) else {
        return Ok(None);
    };
    let lib = top.join("lib");
    let entries = match std::fs::read_dir(&lib) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => fail!("listing {}: {error}", lib.display()),
    };
    let mut drivers = Vec::new();
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", lib.display()))?;
        if entry.file_name().as_bytes().starts_with(b"librustc_driver") {
            drivers.push(entry.path());
        }
    }
    if drivers.is_empty() {
        return Ok(None);
    }
    drivers.sort();
    let mut identity = String::new();
    for file in std::iter::once(program.to_path_buf()).chain(drivers) {
        let meta = std::fs::metadata(&file).context(|| format!("reading {}", file.display()))?;
        identity.push_str(&format!(
            "{} {} {} {}.{}\n",
            file.display(),
            meta.len(),
            meta.ino(),
            meta.mtime(),
            meta.mtime_nsec()
        ));
    }
    Ok(Some(identity))
}

/// Runs <command> with its stdout and stderr passed on as it prints them,
/// and returns its status with what it printed.
pub fn run_printing(
    command: &mut std::process::Command,
) -> std::io::Result<(std::process::ExitStatus, Printed)> {
    use std::process::Stdio;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
        unreachable!("both streams are piped");
    };
    let printed = std::thread::scope(|scope| {
        let stdout = scope.spawn(|| passed(out, crate::output::child_stdout()));
        let stderr = scope.spawn(|| passed(err, crate::output::child_stderr()));
        Printed {
            stdout: stdout.join().expect("passing output never panics"),
            stderr: stderr.join().expect("passing output never panics"),
        }
    });
    Ok((child.wait()?, printed))
}

/// Copies each line of <from> to <to> as it comes, and returns what it
/// copied.
fn passed(from: impl Read, to: impl Write) -> Vec<u8> {
    let mut all = Vec::new();
    crate::output::copy_lines(from, to, |line| all.extend_from_slice(line));
    all
}

/// Every record folder of the store at <root>.
fn record_folders(root: &Path) -> Result<Vec<PathBuf>> {
    let mut folders = Vec::new();
    for (_, prefix) in capped_store::tops_in(root)? {
        for (_, key) in capped_store::folders_in(&prefix)? {
            folders.extend(
                capped_store::folders_in(&key)?
                    .into_iter()
                    .map(|(_, folder)| folder),
            );
        }
    }
    Ok(folders)
}

/// The record <folder>, which a hit holds through its `compile.json`.
fn record_unit(folder: PathBuf) -> capped_store::Folder {
    capped_store::Folder {
        reader_lock: Some(folder.join(RECORD)),
        path: folder,
    }
}

/// Every record that holds its `compile.json`, which an add makes room
/// among (store_room.rs).
fn room_units(root: &Path) -> Result<Vec<crate::store_room::Unit>> {
    let mut units = Vec::new();
    for folder in record_folders(root)? {
        if let Some(at) = capped_store::written_at(&folder.join(RECORD))? {
            units.push(crate::store_room::Unit {
                folder: record_unit(folder),
                last_use: Use::At(at),
            });
        }
    }
    Ok(units)
}

/// The store as the cap sees it: one group of every record.
fn group(root: &Path) -> Result<Option<Group>> {
    let mut kept = Vec::new();
    for folder in record_folders(root)? {
        let last_use = match capped_store::published_use(root, &folder, RECORD, "compile record")? {
            capped_store::Published::Used(at) => at,
            capped_store::Published::Gone => continue,
            capped_store::Published::PlanLost => return Ok(None),
        };
        kept.push(Kept::Folder {
            folder: record_unit(folder),
            last_use: Use::At(last_use),
            what: "a compile's record",
        });
    }
    Ok(Some(Group {
        folder: root.to_path_buf(),
        kept,
    }))
}

/// Deletes the least recently used records while the store is over
/// `CAP_KIB` (prune.rs).
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    prune_to(tool, run, CAP_KIB)
}

/// `prune` with the cap <cap_kib>.
pub fn prune_to(tool: &Tool, run: Run, cap_kib: u64) -> Result<()> {
    let root = root(&tool.places);
    if !root.is_dir() {
        return Ok(());
    }
    capped_store::prune(tool, run, &root, cap_kib, || {
        Ok(group(&root)?.map(|group| vec![group]))
    })
}

/// Whether rustc's arguments <args> have it write or print more than its
/// `--out-dir` holds (`-o`, `--print` or `-C save-temps`), or read the
/// crate's source from stdin (`-`).
fn other_outputs(args: &[OsString]) -> bool {
    !super::short_flag_values(args, "-o").is_empty()
        || args.iter().any(|arg| {
            let arg = arg.to_string_lossy();
            arg == "-" || arg == "--print" || arg.starts_with("--print=")
        })
        || super::codegen_settings(args)
            .iter()
            .any(|setting| setting.starts_with("save-temps"))
}

/// The folders that rustc's arguments <args> name with `-L` for native
/// libraries: those of kind `native` or `all`, or of no kind.
fn native_folders(args: &[OsString]) -> Vec<PathBuf> {
    super::short_flag_values(args, "-L")
        .iter()
        .filter_map(|value| match value.split_once('=') {
            Some(("native" | "all", folder)) => Some(PathBuf::from(folder)),
            Some(("dependency" | "crate" | "framework", _)) => None,
            _ => Some(PathBuf::from(value)),
        })
        .collect()
}

/// The file name of the library an `-l` value <value>
/// (`[KIND[:MODIFIERS]=]NAME[:RENAME]`) names, when it is a static one.
fn static_library(value: &str) -> Option<String> {
    let (kind, name) = value.split_once('=')?;
    let (kind, modifiers) = kind.split_once(':').unwrap_or((kind, ""));
    if kind != "static" {
        return None;
    }
    let name = name.split_once(':').map_or(name, |(name, _)| name);
    Some(if modifiers.contains("+verbatim") {
        name.to_string()
    } else {
        format!("lib{name}.a")
    })
}

#[cfg(test)]
#[path = "compile_hits_tests.rs"]
mod tests;
