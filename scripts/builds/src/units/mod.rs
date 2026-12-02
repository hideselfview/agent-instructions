//! Cargo's build copies in a build folder: recording which ones a build used,
//! and deleting the ones no build used for a while, the ones a newer copy of
//! the same thing replaced, and the object files no build or debugger reads.
//!
//! Cargo builds each crate target as a unit and names the unit's files after
//! a hash of everything that build depends on, dependency versions included,
//! so a dependency bump builds a new copy of every unit above it and the old
//! copies stay. Units live in profile folders (<target>/debug,
//! <target>/<triple>/release, and a nested target such as a `cargo install
//! --target-dir` one), in one of two layouts, which this reads from the
//! folder itself. A profile folder can hold both: a checkout that moves to a
//! newer cargo keeps the older cargo's units until they age out.
//!
//! Shared folders, the layout cargo wrote before 1.100, keeps each kind of
//! file of every unit in one folder:
//!
//!     .fingerprint/<package>-<hash>/   cargo's record that the unit is built
//!     deps/<crate>-<hash>*, deps/lib<crate>-<hash>*, examples/<name>-<hash>*
//!     build/<package>-<hash>/          a build script, or what running it wrote
//!
//! A cdylib or staticlib unit's files in deps carry no hash: each build of
//! that crate overwrites them, so they never pile up and nothing here deletes
//! them.
//!
//! Unit folders, the layout cargo writes from 1.100 on, gives each unit a
//! folder of its own, build/<package>/<hash>/, holding
//!
//!     fingerprint/   cargo's record that the unit is built
//!     out/           what rustc wrote (an rlib, a test binary, a binary,
//!                    a cdylib, their object files), or for a build script's
//!                    run, what it wrote (OUT_DIR)
//!     run/           a build script's run: its output and stderr
//!
//! In both layouts cargo copies a binary, an example and a library it builds
//! for the user (target/debug/<name>, target/debug/examples/<name>,
//! target/debug/lib<crate>.rlib) out of the unit's files, keeping their size
//! and modification time.
//!
//! In both, rustc's incremental state is in incremental/<crate>-<id>/ of the
//! profile folder. The id is rustc's, not cargo's hash; the folder belongs to
//! the unit whose output files are hard links to its codegen and metadata
//! files.
//!
//! A unit's files are deleted only while this holds cargo's lock on the
//! profile folder and the checkout's `GUARD`, which `builds cargo` holds for
//! a build's whole life, and never a file a process holds open. Cargo
//! decides which units are up to date for its whole unit graph before it
//! runs any job, and nothing outside cargo can see that graph, so no unit is
//! deleted while a build runs: a build that starts after a deletion finds
//! the unit's fingerprint gone and builds it again. `builds cargo` starts
//! `units after-build` as it exits, so a copy another replaced goes moments
//! after the build that replaced it.
//!
//! A build that finds a unit up to date writes nothing in any of these, so
//! its use is recorded from cargo's own report (`--message-format=json-...`):
//! `record` sets the modification time of the unit's fingerprint folder to
//! the moment that build's cargo began reporting, one time for every unit of
//! the build. A unit's last use is the newest modification time of that
//! folder and the files in it, which for a unit no recorded build has used is
//! when cargo last built it.

pub mod git_checkouts;
pub mod idle;
pub mod objects;
pub mod other_checkouts;
pub mod prune;
pub mod record;
pub mod unit;

use std::collections::HashSet;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::fail;
use crate::fail::{Context, Result, gone};
use crate::whole_file::{lstat, stat};

/// Folders a profile folder in shared folders keeps per-unit files in, beside
/// .fingerprint.
pub const OUTPUT_DIRS: [&str; 2] = ["deps", "examples"];
/// How deep below a build folder a profile folder can sit:
/// owner-construction-check/<rev>/release.
const PROFILE_DEPTH: usize = 3;
/// How deep inside an incremental folder a write counts toward its last one:
/// <crate>-<id>/s-<session>-<hash>/ and the files in it are three levels.
pub const INCREMENTAL_DEPTH: usize = 8;

/// The crate and hash a unit's output file names:
/// deps/libbae_core-8fffeaeaf85dc425.rlib, deps/bae_core-8fffeaeaf85dc425 (a
/// test), deps/bae_core-8fffeaeaf85dc425.bae_core.1c1aebe005fd4a7f-cgu.00.rcgu.o.
pub fn hashed_file(name: &str) -> Option<(&str, &str)> {
    fn parse(rest: &str) -> Option<(&str, &str)> {
        let dash = rest.find('-')?;
        let krate = &rest[..dash];
        if krate.is_empty()
            || !krate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
        let after = &rest[dash + 1..];
        let hash = after.get(..16)?;
        if !is_hash(hash) {
            return None;
        }
        let tail = &after[16..];
        if tail.is_empty() || (tail.starts_with('.') && tail.len() > 1) {
            Some((krate, hash))
        } else {
            None
        }
    }
    name.strip_prefix("lib")
        .and_then(parse)
        .or_else(|| parse(name))
}

/// The package and hash of a unit's folder:
/// .fingerprint/bae-core-8fffeaeaf85dc425, build/aws-lc-sys-3de0343d4993181b.
pub fn unit_dir(name: &str) -> Option<(&str, &str)> {
    if name.len() < 18 || !name.is_char_boundary(name.len() - 17) {
        return None;
    }
    let (package, rest) = name.split_at(name.len() - 17);
    let hash = rest.strip_prefix('-')?;
    if is_hash(hash) {
        Some((package, hash))
    } else {
        None
    }
}

fn is_hash(text: &str) -> bool {
    text.len() == 16
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Is <path> a folder, following links? A path that does not exist is not.
pub fn is_folder(path: &Path) -> Result<bool> {
    Ok(stat(path)?.is_some_and(|meta| meta.is_dir()))
}

/// Is <path> a file, following links? A path that does not exist is not.
pub fn is_file(path: &Path) -> Result<bool> {
    Ok(stat(path)?.is_some_and(|meta| meta.is_file()))
}

/// Does <profile> hold units in shared folders (.fingerprint beside deps)?
pub fn has_shared_folders(profile: &Path) -> Result<bool> {
    is_folder(&profile.join(".fingerprint"))
}

/// The unit folders in <package>, a build/<package>/ folder of the unit
/// folders layout: each folder in it named by a unit hash, with that hash.
/// A <package> that does not exist holds none.
pub fn unit_folders(package: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    for name in names_if_present(package)? {
        let path = package.join(&name);
        if is_hash(&name) && is_folder(&path)? {
            found.push((name, path));
        }
    }
    Ok(found)
}

/// Does <profile> hold units in unit folders (build/<package>/<hash>/)?
pub fn has_unit_folders(profile: &Path) -> Result<bool> {
    let build = profile.join("build");
    for name in names_if_present(&build)? {
        if !unit_folders(&build.join(name))?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Does <path> hold units, in either layout?
pub fn is_profile_dir(path: &Path) -> Result<bool> {
    Ok(has_shared_folders(path)? || has_unit_folders(path)?)
}

/// Every profile folder in <folder>, at most PROFILE_DEPTH levels down; none
/// when <folder> does not exist.
pub fn profile_dirs(folder: &Path) -> Result<Vec<PathBuf>> {
    fn walk(path: &Path, depth: usize, found: &mut Vec<PathBuf>) -> Result<()> {
        if !is_folder(path)? {
            return Ok(());
        }
        if is_profile_dir(path)? {
            found.push(path.to_path_buf());
            return Ok(());
        }
        if depth == PROFILE_DEPTH {
            return Ok(());
        }
        for name in names_if_present(path)? {
            let child = path.join(&name);
            if name != "doc" && lstat(&child)?.is_some_and(|meta| meta.is_dir()) {
                walk(&child, depth + 1, found)?;
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(folder, 0, &mut found)?;
    Ok(found)
}

/// File names in <dir> as text (non-UTF-8 names name no unit).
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

/// Seconds since 1970, with the fraction.
pub fn mtime_of(meta: &std::fs::Metadata) -> f64 {
    meta.mtime() as f64 + meta.mtime_nsec() as f64 / 1e9
}

/// The newest modification time of <path> and what it holds, <depth> levels
/// down; 0 when it is missing.
pub fn newest_mtime(path: &Path, depth: usize) -> Result<f64> {
    let Some(meta) = lstat(path)? else {
        return Ok(0.0);
    };
    let mut newest = mtime_of(&meta);
    if depth > 0 && meta.is_dir() {
        let entries = match std::fs::read_dir(path) {
            Ok(entries) => entries,
            Err(error) if gone(&error) => return Ok(newest),
            Err(error) => fail!("listing {}: {error}", path.display()),
        };
        for entry in entries {
            let entry = entry.context(|| format!("listing {}", path.display()))?;
            newest = newest.max(newest_mtime(&entry.path(), depth - 1)?);
        }
    }
    Ok(newest)
}

/// Takes cargo's lock on <profile> without waiting, as cargo holds it while
/// it builds: the open lock, or None while a build holds it.
pub fn lock_profile(profile: &Path) -> Result<Option<File>> {
    crate::flock::try_lock_creating(&profile.join(".cargo-lock"), libc::LOCK_EX)
}

/// The file in a checkout's build root that `builds cargo` holds a shared
/// lock on from before it starts cargo until cargo has exited and every unit
/// cargo reported is recorded, and `builds lake` while lake runs
/// (`hold_guard`). Cargo's own lock doesn't cover a build's
/// whole use of its folder: `cargo test` releases it once it has compiled,
/// then runs each test binary and rustdoc on the doctests, which reads the
/// rlibs; and the recorder may still be reading cargo's report after cargo
/// let go. Deleting build copies, or a whole folder, takes it exclusively
/// without waiting, beside cargo's.
pub const GUARD: &str = ".builds-cargo.lock";

/// Takes <checkout>'s guard shared, waiting while a deletion holds it, and
/// returns it, so nothing deletes the checkout's build folders while the
/// caller's build writes them; None when the checkout has no build root.
pub fn hold_guard(
    places: &crate::places::Places,
    checkout: Option<&crate::checkout::Checkout>,
) -> Result<Option<File>> {
    match checkout {
        Some(checkout) => hold_guard_of(places, &checkout.repo(), &checkout.name()),
        None => Ok(None),
    }
}

/// `hold_guard` for the checkout <name> of <repo>, which a caller that has no
/// `Checkout` names (a build holding an app checkout).
pub fn hold_guard_of(
    places: &crate::places::Places,
    repo: &str,
    name: &str,
) -> Result<Option<File>> {
    let root = places.checkout_root(repo, name);
    if !root.is_dir() {
        return Ok(None);
    }
    crate::flock::lock_creating(&root.join(GUARD), libc::LOCK_SH).map(Some)
}

/// The guard of the checkout <path> is in: the nearest <GUARD> at <path> or
/// above it.
pub fn guard_of(path: &Path) -> Result<Option<PathBuf>> {
    for dir in path.ancestors() {
        let guard = dir.join(GUARD);
        if is_file(&guard)? {
            return Ok(Some(guard));
        }
    }
    Ok(None)
}

/// Whether a `builds cargo` build is running in the checkout a path is in.
pub enum Guard {
    /// No guard is above the path: no `builds cargo` build takes one there.
    Absent,
    /// Held exclusively by this process until dropped; the file is kept
    /// only to hold the lock.
    Held(#[allow(dead_code)] File),
    /// A `builds cargo` build holds it.
    Busy,
}

/// Takes the guard above <path> exclusively, without waiting.
pub fn lock_guard(path: &Path) -> Result<Guard> {
    let Some(guard) = guard_of(path)? else {
        return Ok(Guard::Absent);
    };
    match crate::evict::try_lock(&guard) {
        Ok(Some(file)) => Ok(Guard::Held(file)),
        Ok(None) => Ok(Guard::Busy),
        // Deleted since it was found: its checkout's root is being deleted.
        Err(_) if stat(&guard)?.is_none() => Ok(Guard::Absent),
        Err(error) => Err(error),
    }
}

/// Like `lock_guard`, for a folder in a checkout's build root (the nearest
/// folder at or above <path> with a `.checkout` marker): creates the guard
/// when it does not exist yet, which is when no `builds cargo` build has run
/// there. A build that starts after this takes the guard, as `builds cargo`
/// does, waits for it, so no build can begin using <path> between its being
/// judged idle and its move. A path in no build root has no guard.
pub fn lock_guard_creating(path: &Path) -> Result<Guard> {
    let Some(root) = crate::checkout::Root::holding(path)? else {
        return lock_guard(path);
    };
    match crate::flock::try_lock_creating(&root.join(GUARD), libc::LOCK_EX)? {
        Some(file) => Ok(Guard::Held(file)),
        None => Ok(Guard::Busy),
    }
}

/// The files and folders under <roots> that a process other than this one
/// holds open (a file, a working directory, a running executable, a mapped
/// file), by inode: lsof names a hard-linked file by whichever of its names
/// it finds, and rustc hard-links a unit's deps files into its incremental
/// folder. Listed once, when first asked, which is after the folder's locks
/// are held.
pub struct OpenFiles {
    /// The system whose lsof lists them.
    system: crate::system::System,
    roots: Vec<Vec<u8>>,
    inodes: Option<HashSet<u64>>,
}

impl OpenFiles {
    pub fn new(system: &crate::system::System, roots: &[PathBuf]) -> OpenFiles {
        OpenFiles {
            system: system.clone(),
            roots: roots
                .iter()
                .map(|root| {
                    let mut bytes = root.as_os_str().as_bytes().to_vec();
                    bytes.push(b'/');
                    bytes
                })
                .collect(),
            inodes: None,
        }
    }

    pub fn get(&mut self) -> Result<&HashSet<u64>> {
        if self.inodes.is_none() {
            let me = std::process::id().to_string();
            let output = self
                .system
                .command(crate::system::Program::Lsof)?
                .args(["-n", "-Fpin"])
                .stdin(Stdio::null())
                .output()
                .context(|| "running lsof".to_string())?;
            // lsof exits 1 when it could not read some process, a process
            // that ended while it ran among them, and lists the rest. One
            // that a signal ended, or that listed nothing, read nothing.
            if output.status.code().is_none()
                || (!output.status.success() && output.stdout.is_empty())
            {
                fail!(
                    "lsof failed ({}), so builds cannot tell which files processes hold: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                );
            }
            let mut inodes = HashSet::new();
            let mut pid: &[u8] = b"";
            let mut inode: Option<u64> = None;
            for line in output.stdout.split(|byte| *byte == b'\n') {
                match line.first() {
                    Some(b'p') => pid = &line[1..],
                    Some(b'f') => inode = None,
                    Some(b'i') => {
                        inode = std::str::from_utf8(&line[1..])
                            .ok()
                            .and_then(|text| text.parse().ok())
                    }
                    Some(b'n') if pid != me.as_bytes() => {
                        let name = &line[1..];
                        if let Some(inode) = inode
                            && self.roots.iter().any(|root| name.starts_with(root))
                        {
                            inodes.insert(inode);
                        }
                    }
                    _ => {}
                }
            }
            self.inodes = Some(inodes);
        }
        Ok(self.inodes.as_ref().expect("listed above"))
    }
}

/// Does a process hold any of <paths>, or a file inside one, open?
pub fn holds_any(paths: &[PathBuf], inodes: &HashSet<u64>) -> Result<bool> {
    if inodes.is_empty() {
        return Ok(false);
    }
    for path in paths {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => fail!("reading {}: {error}", path.display()),
        };
        if inodes.contains(&meta.ino()) {
            return Ok(true);
        }
        if meta.is_dir() {
            let found = std::sync::atomic::AtomicBool::new(false);
            crate::usage::walk(path, meta.dev(), 1, &|_, entry| {
                if inodes.contains(&entry.ino()) {
                    found.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            })?;
            if found.into_inner() {
                return Ok(true);
            }
        }
    }
    Ok(false)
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

/// <text> as a number of a `builds units` command: the steps setup and prune
/// run, on the folders named, which the shell tests drive this way.
/// `after-build` is what `builds cargo` starts as it exits.
fn number(text: &str) -> Result<u64> {
    match text.parse() {
        Ok(n) => Ok(n),
        Err(_) => fail!("{}", crate::command::Command::group_usage_text("units")),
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

/// `builds units prune`.
pub fn cmd_prune(tool: &crate::tool::Tool, args: &crate::args::Args) -> Result<()> {
    let [days, hours, dry, folders @ ..] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Units(crate::command::units::Prune).usage_text()
        );
    };
    let folders: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
    let rules = prune::Ages::new(number(days)?, number(hours)?);
    for (folder, freed_kib) in
        prune::prune(&tool.system, &rules, run(dry)?, &folders, &tool.changed)?
    {
        crate::output::answer_line(format!("{freed_kib}\t{}", folder.display()));
    }
    Ok(())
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

/// `builds units after-build`.
pub fn cmd_after_build(tool: &crate::tool::Tool, args: &crate::args::Args) -> Result<()> {
    let [checkout] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Units(crate::command::units::AfterBuild).usage_text()
        );
    };
    crate::prune::prune_after_build(tool, &crate::checkout::Checkout::find(checkout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dry argument other than 0 or 1 fails with the usage and deletes
    /// nothing, in both commands that take one.
    #[test]
    fn a_dry_argument_other_than_0_or_1_fails() {
        let scratch = crate::testing::Scratch::new("units-dry-arg");
        let tool = scratch.tool(0);
        let folder = scratch.dir.join("target");
        let file = folder.join("debug/deps/libgone-0123456789abcdef.rlib");
        crate::testing::fill(&file, 4);
        let words = |list: &[&str]| -> Vec<String> { list.iter().map(|w| w.to_string()).collect() };
        for dry in ["yes", "true", "2", ""] {
            let folder = folder.display().to_string();
            let cargo_home = scratch.dir.join("cargo").display().to_string();
            for (args, result) in [
                (
                    words(&["0", "0", dry, &folder]),
                    crate::args::Args::of(
                        crate::command::Command::Units(crate::command::units::Prune),
                        &words(&["0", "0", dry, &folder]),
                    )
                    .and_then(|args| cmd_prune(&tool, &args)),
                ),
                (
                    words(&[&cargo_home, dry]),
                    crate::args::Args::of(
                        crate::command::Command::Units(crate::command::units::GitCheckouts),
                        &words(&[&cargo_home, dry]),
                    )
                    .and_then(|args| cmd_git_checkouts(&args)),
                ),
            ] {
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

    /// A missing folder holds no units, but a folder that cannot be listed,
    /// or a path that cannot be read, is an error that names it, never a
    /// profile folder without units or a path that is not a folder.
    #[test]
    fn only_a_missing_folder_holds_no_unit_folders() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = crate::testing::Scratch::new("units-unlistable");
        let profile = scratch.dir.join("debug");
        assert!(!is_profile_dir(&profile).unwrap());
        assert!(profile_dirs(&scratch.dir.join("gone")).unwrap().is_empty());
        let package = profile.join("build/dep");
        crate::testing::fill(&package.join("0123456789abcdef/fingerprint/lib-dep"), 1);
        assert!(is_profile_dir(&profile).unwrap());
        std::fs::set_permissions(&package, std::fs::Permissions::from_mode(0o000)).unwrap();
        let listed = is_profile_dir(&profile);
        let walked = profile_dirs(&scratch.dir);
        std::fs::set_permissions(&package, std::fs::Permissions::from_mode(0o755)).unwrap();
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
        for result in [listed.map(|_| ()), walked.map(|_| ())] {
            match result {
                Err(crate::fail::Fail::Message(message)) => assert!(
                    message.contains(&package.display().to_string()),
                    "{message}"
                ),
                other => panic!("an unlistable package folder gave {other:?}"),
            }
        }
    }

    #[test]
    fn names() {
        assert_eq!(
            hashed_file("libbae_core-8fffeaeaf85dc425.rlib"),
            Some(("bae_core", "8fffeaeaf85dc425"))
        );
        assert_eq!(
            hashed_file("bae_core-8fffeaeaf85dc425"),
            Some(("bae_core", "8fffeaeaf85dc425"))
        );
        assert_eq!(
            hashed_file("bae_core-8fffeaeaf85dc425.bae_core.1c1aebe005fd4a7f-cgu.00.rcgu.o"),
            Some(("bae_core", "8fffeaeaf85dc425"))
        );
        assert_eq!(
            hashed_file("lib-8fffeaeaf85dc425.rlib"),
            Some(("lib", "8fffeaeaf85dc425"))
        );
        assert_eq!(hashed_file("libbae_bridge.a"), None);
        assert_eq!(hashed_file("bae_core-8fffeaeaf85dc425."), None);
        assert_eq!(hashed_file("bae-core-8fffeaeaf85dc425"), None);
        assert_eq!(hashed_file("app.app.abc-cgu.0.rcgu.o"), None);
        assert_eq!(
            unit_dir("bae-core-8fffeaeaf85dc425"),
            Some(("bae-core", "8fffeaeaf85dc425"))
        );
        assert_eq!(unit_dir("-8fffeaeaf85dc425"), None);
        assert_eq!(unit_dir("x-8fffeaeaf85dc42Z"), None);
    }
}
