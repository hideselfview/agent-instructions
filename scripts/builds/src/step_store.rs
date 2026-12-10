//! Steps whose outputs builds keeps by their inputs, so that a step whose
//! inputs another checkout on the same host already built puts that build's
//! outputs in place instead of running.
//!
//! A repo declares a stored step in `.app-build` with `stored <step> inputs
//! <pathspec>...`, `stored <step> outputs <path>...`, and optionally `stored
//! <step> env <variable>...` and `stored <step> deps <file>...`
//! (app_config.rs). builds then wraps the step's command as `builds
//! __stored-step` (`Stored::wrap`), which runs on the host that runs the step,
//! in the checkout's top folder. On this Mac, `builds app-build` looks in the
//! store first (`look`, through `Stored::unwrap`), before the step reserves
//! its place: a step whose outputs the store holds puts them in place there
//! and reserves nothing and waits for nothing, and a step that misses is
//! admitted and runs the wrapped command, which looks again and then runs:
//!
//! - The key is a hash of the step's name and command, the blobs of every file
//!   the input pathspecs match at HEAD (`git ls-tree -r`), the declared
//!   variables' values and the bytes of the step's program.
//! - When an input differs from HEAD, the key would not describe the files
//!   the step reads, so the step runs and builds keeps nothing.
//! - When the store holds the key, builds puts each output in place from it,
//!   replacing only the files whose bytes differ and deleting the files an
//!   output folder holds that the kept one lacks, and runs nothing.
//! - Otherwise the step runs. When it succeeds, builds reads each dependency
//!   file it declares (make's format, as cargo writes them): a file the step
//!   read in the checkout that git tracks or would track and that no input
//!   pathspec covers fails the step, since its key leaves that file out.
//!   Then builds keeps the outputs under the key.
//!
//! A step that ran on another Mac (app_build.rs) sends its outputs back as a
//! tar archive, which builds unpacks into a staging folder of the store, puts
//! in place from there as it puts kept outputs in place, then keeps under the
//! key that the step's inputs have in the receiving checkout (`receive`). On
//! this Mac that is the key whose lock the build holds; on the other Mac,
//! where the outputs reach the build's tree, `builds __stored-step` with
//! `--receive` reads the archive on its stdin and takes the key's lock. So a
//! step that ran on either Mac is a hit on both.
//!
//! An output with a `*` in a path segment names every path that matches it;
//! putting such an output in place deletes the matches that the kept outputs
//! lack. builds copies each file into and out of the store as a clone where
//! the file system makes one (APFS), so a kept output shares its blocks with
//! the checkouts that use it.
//!
//! Two runs of one key at once run the step once: the run that finds no kept
//! entry takes an exclusive `flock` on `caches/step-locks/<step>/<key>`, looks
//! again once it holds the lock, and a run that waited then finds the entry
//! the other run kept. `builds app-build` takes the lock before the step
//! reserves anything and keeps it while the step runs, which it tells the
//! wrapped command with `--locked`, so a step that waits for the lock holds
//! no place.
//! The OS frees the lock when its process ends, so a killed run leaves none,
//! and the prune deletes lock files that no run took for a day.
//!
//! The store is `caches/steps/<step>/<key>` on the build volume, a capped
//! store (capped_store.rs) of one group, every step's keys, that a run which
//! keeps a key holds under `CAP_KIB` as it keeps it (store_room.rs), deleting
//! the least recently used keys first. A key is used when a run keeps it or
//! puts its outputs in place.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::capped_store::{self, Group, Kept, Use};
use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;
use crate::prune::Run;
use crate::tool::Tool;

/// The hidden command that runs a stored step (main.rs).
pub const COMMAND: &str = "__stored-step";

/// The word after a step's declaration that says the caller holds the lock of
/// the step's key, so the command takes none (`locked`).
const LOCKED: &str = "--locked";

/// The word after a step's declaration that has the command run nothing and
/// instead put in place and keep the step's outputs that another Mac made,
/// which it reads as a tar archive on its stdin (`receiving`).
const RECEIVE: &str = "--receive";

/// What the line a step prints when it put kept outputs in place and ran
/// nothing says, by which app_build.rs records the run as reused work, so
/// that it never counts toward the bookings of the step's runs.
pub const REUSED: &str = "put in place the outputs builds kept for its inputs";

/// The size the store holds on each host, in KiB: a macOS bridge's outputs
/// take 2 to 4 GB, so it keeps about 20 keys, enough that a build finds the
/// key of another recent build among about 15 branches' bridges.
pub const CAP_KIB: u64 = 64 * 1024 * 1024;

/// The folder of a key that holds its outputs, under their checkout paths.
const FILES: &str = "files";

/// The file of a key whose time says when a step last used it.
const USED: &str = "used";

/// What a `stored` line declares of a step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Stored {
    /// Git pathspecs of every file the step reads in the checkout.
    pub inputs: Vec<String>,
    /// The files and folders the step writes, relative to the checkout.
    pub outputs: Vec<String>,
    /// The environment variables whose values the step reads.
    pub env: Vec<String>,
    /// Dependency files the step writes, relative to the checkout, that name
    /// every file it read.
    pub deps: Vec<String>,
}

impl Stored {
    /// The command that runs <command> of step <step> through the store.
    pub fn wrap(&self, step: &str, command: &[String]) -> Vec<String> {
        let mut words = vec![
            "builds".to_string(),
            COMMAND.to_string(),
            step.to_string(),
            serde_json::to_string(self).expect("a Stored serializes"),
            "--".to_string(),
        ];
        words.extend(command.iter().cloned());
        words
    }

    /// The words <wrapped>, which `wrap` made, with the word that says the
    /// caller holds the lock of the step's key.
    pub fn locked(wrapped: &[String]) -> Vec<String> {
        with_word(wrapped, LOCKED)
    }

    /// The words <wrapped>, which `wrap` made, as the command that puts in
    /// place and keeps the step's outputs that another Mac made, read as a
    /// tar archive on its stdin (`RECEIVE`).
    pub fn receiving(wrapped: &[String]) -> Vec<String> {
        with_word(wrapped, RECEIVE)
    }

    /// The step, declaration and command that `wrap` made <words> from, or
    /// None for words it did not make.
    pub fn unwrap(words: &[String]) -> Option<(String, Stored, Vec<String>)> {
        let [builds, command, step, declaration, dashes, rest @ ..] = words else {
            return None;
        };
        if builds != "builds" || command != COMMAND || dashes != "--" || rest.is_empty() {
            return None;
        }
        let stored = serde_json::from_str(declaration).ok()?;
        Some((step.clone(), stored, rest.to_vec()))
    }

    /// The declaration of a `stored` line's <kind> with <words>, added to
    /// this one.
    pub fn add(&mut self, kind: &str, words: Vec<String>) -> std::result::Result<(), String> {
        if words.is_empty() {
            return Err(format!("names no {kind}"));
        }
        let list = match kind {
            "inputs" => &mut self.inputs,
            "outputs" => &mut self.outputs,
            "env" => &mut self.env,
            "deps" => &mut self.deps,
            _ => return Err(format!("says {kind:?}, not inputs, outputs, env or deps")),
        };
        list.extend(words);
        Ok(())
    }

    /// Why the declaration is incomplete, if it is.
    pub fn lacks(&self) -> Option<&'static str> {
        if self.inputs.is_empty() {
            Some("inputs")
        } else if self.outputs.is_empty() {
            Some("outputs")
        } else {
            None
        }
    }
}

/// <wrapped>, which `Stored::wrap` made, with <word> after the declaration.
fn with_word(wrapped: &[String], word: &str) -> Vec<String> {
    let mut words = wrapped.to_vec();
    if let Some(at) = words.iter().position(|each| each == "--") {
        words.insert(at, word.to_string());
    }
    words
}

/// The store's folder on the build volume.
pub fn root(places: &Places) -> PathBuf {
    places.caches().join("steps")
}

/// Runs `builds __stored-step <step> <declaration> [--locked|--receive] --
/// <command>...` in the current folder, the checkout's top, and returns the
/// exit code to end with.
pub fn run_command(args: &[std::ffi::OsString]) -> Result<i32> {
    let mut words = Vec::new();
    for arg in args {
        let Some(word) = arg.to_str() else {
            fail!(
                "{COMMAND}: an argument is not UTF-8: {}",
                arg.to_string_lossy()
            );
        };
        words.push(word.to_string());
    }
    let [step, declaration, rest @ ..] = words.as_slice() else {
        fail!("{COMMAND} needs a step, its declaration, -- and its command");
    };
    let (mode, rest) = match rest {
        [word, rest @ ..] if word == LOCKED => (Some(Lock::Held), rest),
        [word, rest @ ..] if word == RECEIVE => (None, rest),
        rest => (Some(Lock::Take), rest),
    };
    let [dashes, command @ ..] = rest else {
        fail!("{COMMAND} needs -- and the step's command after its declaration");
    };
    if dashes != "--" || command.is_empty() {
        fail!("{COMMAND} needs -- and the step's command after its declaration");
    }
    let stored: Stored = serde_json::from_str(declaration)
        .context(|| format!("{COMMAND}: reading the declaration of step {step}"))?;
    let top =
        std::env::current_dir().context(|| format!("{COMMAND}: reading the current folder"))?;
    let places = Places::from_env()?;
    match mode {
        Some(lock) => run(&root(&places), &top, step, &stored, command, lock),
        None => receive_stdin(&root(&places), &top, step, &stored, command),
    }
}

/// Puts in place in <top> the outputs of step <step> with <command> that
/// another Mac made, which come as a tar archive on stdin, and keeps them
/// under the key the step's inputs have in <top>, holding the key's lock
/// while it does (`receive`). Inputs that differ from HEAD have no key, so
/// builds then keeps nothing.
fn receive_stdin(
    root: &Path,
    top: &Path,
    step: &str,
    stored: &Stored,
    command: &[String],
) -> Result<i32> {
    let (key, _lock) = match key(top, step, stored, command)? {
        Key::Of(key) => {
            let lock = lock_key(root, step, &key)?;
            (Some(key), Some(lock))
        }
        Key::Changed(changed) => {
            note(format!(
                "builds keeps nothing of the outputs of step {step} from another Mac: inputs differ from HEAD ({changed})"
            ));
            (None, None)
        }
    };
    let changed = receive(root, top, step, stored, key.as_deref(), untar_stdin)?;
    note(format!(
        "step {step}: builds put in place the outputs another Mac made, {changed} files changed"
    ));
    Ok(0)
}

/// Unpacks the tar archive on this process's stdin into the folder <into>.
fn untar_stdin(into: &Path) -> Result<()> {
    let status = Command::new("tar")
        .args(["-xf", "-", "-C"])
        .arg(into)
        .status()
        .context(|| "running tar".to_string())?;
    if !status.success() {
        fail!(
            "unpacking the outputs into {} failed ({status})",
            into.display()
        );
    }
    Ok(())
}

/// Puts in place in <top> the outputs of step <step> that another Mac made,
/// which <unpack> writes into the empty folder it is given, under their
/// paths in the checkout, as the step left them there. builds unpacks them
/// into a staging folder of the store at <root>, puts them in place from
/// there as it puts kept outputs in place, writing only the files whose
/// bytes differ (`put_in_place`), then keeps them under <key> as a run of
/// the step here would (`keep`); with no key it keeps nothing. The caller
/// holds the key's lock. Returns how many files it wrote or deleted.
pub fn receive(
    root: &Path,
    top: &Path,
    step: &str,
    stored: &Stored,
    key: Option<&str>,
    unpack: impl FnOnce(&Path) -> Result<()>,
) -> Result<usize> {
    let entry = root.join(step).join(key.unwrap_or_default());
    let staging = capped_store::stage(root, entry, &format!("{step}-received"))?;
    let files = staging.dir().join(FILES);
    let placed = std::fs::create_dir_all(&files)
        .context(|| format!("creating {}", files.display()))
        .and_then(|()| unpack(&files))
        .and_then(|()| put_in_place(&files, top, &stored.outputs));
    let changed = match placed {
        Ok(changed) => changed,
        Err(error) => return crate::fail::with_cleanup(Err(error), staging.discard()),
    };
    match key {
        Some(key) => keep(root, CAP_KIB, step, key, staging)?,
        None => staging.discard()?,
    }
    Ok(changed)
}

/// What a look into the store found for a step.
#[derive(Debug)]
pub enum Look {
    /// The store held the key: the outputs are in place, and this is the line
    /// that says so (`REUSED`).
    Reused(String),
    /// The store lacks the key, so the step has to run. <key> is None when
    /// the inputs differ from HEAD, which have no key. <lock> is the key's
    /// lock, which the look took and the caller keeps until the step has
    /// kept its outputs; None when the key has no lock, or the caller already
    /// held it (`Lock::Held`).
    Absent {
        key: Option<String>,
        lock: Option<std::fs::File>,
    },
}

/// Who holds the lock of a step's key while a look runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    /// The look takes it, waiting while another run holds it.
    Take,
    /// The caller that started the step holds it already (`LOCKED`).
    Held,
}

/// Looks for the outputs kept for step <step> with <command> in <top>, and
/// puts them in place when the store holds them. When it finds none, it takes
/// the key's lock (`Lock::Take`), waiting while another run of the same key
/// holds it, and looks again, since that run may have kept the outputs
/// meanwhile. The look runs before a step reserves anything (app_build.rs),
/// so a step that waits for the lock holds no place, and again in the step's own
/// command; this one function computes the key for both.
pub fn look(
    root: &Path,
    top: &Path,
    step: &str,
    stored: &Stored,
    command: &[String],
    lock: Lock,
) -> Result<Look> {
    let key = match key(top, step, stored, command)? {
        Key::Of(key) => key,
        Key::Changed(changed) => {
            note(format!(
                "step {step} runs and builds keeps nothing of it: inputs differ from HEAD ({changed})"
            ));
            return Ok(Look::Absent {
                key: None,
                lock: None,
            });
        }
    };
    if let Some(line) = reuse(root, top, step, stored, &key)? {
        return Ok(Look::Reused(line));
    }
    if lock == Lock::Held {
        return Ok(Look::Absent {
            key: Some(key),
            lock: None,
        });
    }
    let held = lock_key(root, step, &key)?;
    if let Some(line) = reuse(root, top, step, stored, &key)? {
        return Ok(Look::Reused(line));
    }
    Ok(Look::Absent {
        key: Some(key),
        lock: Some(held),
    })
}

/// Puts the outputs kept under <key> in place when the store holds them, and
/// returns the line that says so.
fn reuse(
    root: &Path,
    top: &Path,
    step: &str,
    stored: &Stored,
    key: &str,
) -> Result<Option<String>> {
    let entry = root.join(step).join(key);
    let _reading = capped_store::writing(root)?;
    let Some(_held) = capped_store::hold_unit(&entry.join(USED))? else {
        return Ok(None);
    };
    let changed = put_in_place(&entry.join(FILES), top, &stored.outputs)?;
    capped_store::mark_used(&entry.join(USED))?;
    Ok(Some(format!(
        "step {step} {REUSED} ({}), {changed} files changed, and ran nothing",
        &key[..12]
    )))
}

/// The folder of the lock files of keys, beside the store: a file in the
/// store would be a step's loose file, which the prune deletes.
fn locks_folder(root: &Path) -> PathBuf {
    root.with_file_name("step-locks")
}

/// Takes the exclusive lock on <key> of step <step>, waiting while another run
/// holds it. The file's time says when a run last took it (`prune_locks`),
/// and the OS frees the lock when the process ends, so a killed run leaves
/// none.
fn lock_key(root: &Path, step: &str, key: &str) -> Result<std::fs::File> {
    let folder = locks_folder(root).join(step);
    std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
    let path = folder.join(key);
    let file = crate::flock::wait_for(
        &path,
        libc::LOCK_EX,
        &format!(
            "runs step {step} for the same inputs, so this one waits and then uses its outputs"
        ),
        &|words| note(words),
    )?;
    file.set_modified(std::time::SystemTime::now())
        .context(|| format!("marking {} used", path.display()))?;
    Ok(file)
}

/// Runs <command> of step <step> in <top> through the store at <root>, whose
/// key's lock is held as <lock> says.
pub fn run(
    root: &Path,
    top: &Path,
    step: &str,
    stored: &Stored,
    command: &[String],
    lock: Lock,
) -> Result<i32> {
    run_capped(root, CAP_KIB, top, step, stored, command, lock)
}

/// `run` in a store capped at <cap_kib>.
fn run_capped(
    root: &Path,
    cap_kib: u64,
    top: &Path,
    step: &str,
    stored: &Stored,
    command: &[String],
    lock: Lock,
) -> Result<i32> {
    // The lock, if this run took it, lasts until the outputs are kept.
    let (key, _lock) = match look(root, top, step, stored, command, lock)? {
        Look::Reused(line) => {
            note(line);
            return Ok(0);
        }
        Look::Absent { key: None, .. } => return execute(top, command),
        Look::Absent {
            key: Some(key),
            lock,
        } => (key, lock),
    };
    let short = &key[..12];
    let entry = root.join(step).join(&key);
    let code = execute(top, command)?;
    if code != 0 {
        return Ok(code);
    }
    check_deps(top, step, stored)?;
    let staging = capped_store::stage(root, entry, &format!("{step}-{short}"))?;
    let files = staging.dir().join(FILES);
    for output in &stored.outputs {
        let found = matches(top, output)?;
        if found.is_empty() {
            fail!("step {step} declares the output {output}, which it did not write");
        }
        for path in found {
            let source = top.join(&path);
            let source = std::fs::canonicalize(&source)
                .context(|| format!("resolving the output {}", source.display()))?;
            clone_tree(&source, &files.join(&path))?;
        }
    }
    keep(root, cap_kib, step, &key, staging)?;
    Ok(0)
}

/// Keeps the outputs in <staging>, under its `FILES`, as the key <key> of
/// step <step> in the store at <root> capped at <cap_kib>, first deleting the
/// least recently used keys until it fits (store_room.rs). A key that another
/// run kept meanwhile stays as it is, since its outputs are the same.
fn keep(
    root: &Path,
    cap_kib: u64,
    step: &str,
    key: &str,
    staging: capped_store::Staging,
) -> Result<()> {
    let short = &key[..12];
    let entry = root.join(step).join(key);
    std::fs::write(staging.dir().join(USED), b"")
        .context(|| format!("writing {}", staging.dir().join(USED).display()))?;
    let room = crate::store_room::Room { root, cap_kib };
    let parent = entry
        .parent()
        .expect("a key's folder is in its step's folder");
    let added = room.add(
        staging,
        || room_units(root),
        |staging| {
            std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
            // Another checkout that ran the same key at the same time may have
            // kept it first; its outputs are the same, so this one keeps
            // nothing.
            match std::fs::rename(staging.dir(), &entry) {
                Ok(()) => {
                    note(format!(
                        "builds kept the outputs of step {step} for its inputs ({short})"
                    ));
                    Ok(())
                }
                Err(_) if entry.join(USED).is_file() => staging.discard(),
                Err(error) => fail!(
                    "moving {} to {}: {error}",
                    staging.dir().display(),
                    entry.display()
                ),
            }
        },
    )?;
    if let crate::store_room::Added::NoRoom { kib } = added {
        note(format!(
            "builds kept nothing of step {step} ({short}): its outputs take {}, and the store's {} cap has no room for them",
            crate::text::human(kib),
            crate::text::human(cap_kib)
        ));
    }
    Ok(())
}

/// A step's key, or why it has none.
#[derive(Debug, PartialEq, Eq)]
pub enum Key {
    Of(String),
    /// The inputs differ from HEAD: the first lines of `git status`.
    Changed(String),
}

/// The key of step <step> with <command> in the checkout at <top>.
pub fn key(top: &Path, step: &str, stored: &Stored, command: &[String]) -> Result<Key> {
    let status = git(
        top,
        &[
            &["status", "--porcelain", "--untracked-files=all", "--"][..],
            &as_strs(&stored.inputs),
        ]
        .concat(),
    )?;
    if !status.trim().is_empty() {
        let lines: Vec<&str> = status.lines().take(3).collect();
        return Ok(Key::Changed(lines.join("; ")));
    }
    let tree = git(
        top,
        &[
            &["ls-tree", "-r", "--full-tree", "HEAD", "--"][..],
            &as_strs(&stored.inputs),
        ]
        .concat(),
    )?;
    if tree.trim().is_empty() {
        fail!(
            "the inputs of step {step} ({}) match no file at HEAD",
            stored.inputs.join(" ")
        );
    }
    let mut hash = crate::key_hash::KeyHash::default();
    hash.part("step", step.as_bytes());
    for word in command {
        hash.part("word", word.as_bytes());
    }
    hash.part("inputs", tree.as_bytes());
    for output in &stored.outputs {
        hash.part("output", output.as_bytes());
    }
    for name in &stored.env {
        let value = std::env::var(name).unwrap_or_default();
        hash.part("env", format!("{name}={value}").as_bytes());
    }
    let program = top.join(&command[0]);
    if program.is_file() {
        let bytes = std::fs::read(&program).context(|| format!("reading {}", program.display()))?;
        hash.part("program", &bytes);
    }
    Ok(Key::Of(hash.hex()))
}

fn as_strs(words: &[String]) -> Vec<&str> {
    words.iter().map(String::as_str).collect()
}

/// What git prints for <args> in <top>, failing when it fails.
fn git(top: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(args)
        .output()
        .context(|| format!("running git {}", args.join(" ")))?;
    if !output.status.success() {
        fail!(
            "git {} in {} failed: {}",
            args.join(" "),
            top.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Runs <command> in <top> with this process's output, returning its exit
/// code.
fn execute(top: &Path, command: &[String]) -> Result<i32> {
    let status = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(top)
        .status()
        .context(|| format!("running {}", command.join(" ")))?;
    Ok(status.code().unwrap_or(1))
}

/// Fails when a dependency file of the step names a file in <top> that git
/// tracks or would track and that no input covers.
fn check_deps(top: &Path, step: &str, stored: &Stored) -> Result<()> {
    let mut read = std::collections::BTreeSet::new();
    for dep in &stored.deps {
        let file = top.join(dep);
        let text = std::fs::read_to_string(&file).context(|| {
            format!(
                "reading the dependency file {} of step {step}",
                file.display()
            )
        })?;
        for path in dep_paths(&text) {
            let path = PathBuf::from(path);
            let relative = if path.is_absolute() {
                match path.strip_prefix(top) {
                    Ok(relative) => relative.to_path_buf(),
                    Err(_) => continue,
                }
            } else {
                path
            };
            read.insert(relative.to_string_lossy().into_owned());
        }
    }
    let uncovered: Vec<String> = read
        .into_iter()
        .filter(|path| !stored.inputs.iter().any(|input| covers(input, path)))
        .filter(|path| !through_a_link(top, path))
        .collect();
    if uncovered.is_empty() {
        return Ok(());
    }
    let ignored = ignored(top, &uncovered)?;
    let missing: Vec<&String> = uncovered
        .iter()
        .filter(|path| !ignored.contains(*path))
        .collect();
    if let Some(first) = missing.first() {
        fail!(
            "step {step} read {} files of the checkout that its `stored {step} inputs` line leaves out, such as {first}, so its key would not change when they do: add them to the line",
            missing.len()
        );
    }
    Ok(())
}

/// Whether <path> in <top> is under a link, such as one that links a build
/// folder or an installed dist into the checkout: git tracks nothing there.
fn through_a_link(top: &Path, path: &str) -> bool {
    let mut at = top.to_path_buf();
    let parts: Vec<&str> = path.split('/').collect();
    parts[..parts.len().saturating_sub(1)].iter().any(|part| {
        at.push(part);
        at.is_symlink()
    })
}

/// The paths of <paths> that git ignores in <top>: build products, which the
/// step derives from its inputs.
fn ignored(top: &Path, paths: &[String]) -> Result<std::collections::BTreeSet<String>> {
    use std::io::Write;
    let mut child = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["check-ignore", "--no-index", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .context(|| "running git check-ignore".to_string())?;
    {
        let mut stdin = child.stdin.take().expect("stdin is piped");
        for path in paths {
            writeln!(stdin, "{path}").context(|| "writing to git check-ignore".to_string())?;
        }
    }
    let output = child
        .wait_with_output()
        .context(|| "running git check-ignore".to_string())?;
    // check-ignore exits 1 when it ignores none of the paths.
    if !matches!(output.status.code(), Some(0 | 1)) {
        fail!("git check-ignore in {} failed", top.display());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_string)
        .collect())
}

/// The prerequisites a make-format dependency file names.
pub fn dep_paths(text: &str) -> Vec<String> {
    let joined = text.replace("\\\n", " ");
    let mut paths = Vec::new();
    for line in joined.lines() {
        let Some((_, after)) = split_rule(line) else {
            continue;
        };
        let mut word = String::new();
        let mut chars = after.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&' ') => {
                    word.push(' ');
                    chars.next();
                }
                ' ' | '\t' => {
                    if !word.is_empty() {
                        paths.push(std::mem::take(&mut word));
                    }
                }
                _ => word.push(c),
            }
        }
        if !word.is_empty() {
            paths.push(word);
        }
    }
    paths
}

/// <line> split at the colon that ends its targets, which is followed by a
/// space or the line's end.
fn split_rule(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    (0..bytes.len()).find_map(|at| {
        (bytes[at] == b':'
            && bytes
                .get(at + 1)
                .is_none_or(|next| *next == b' ' || *next == b'\t'))
        .then(|| (&line[..at], &line[at + 1..]))
    })
}

/// Whether the pathspec <input> covers <path>: it names the path or a folder
/// above it, with `*` matching any text, `/` included, as git's pathspecs do.
pub fn covers(input: &str, path: &str) -> bool {
    let input = input.trim_end_matches('/');
    if input == "." || input.is_empty() {
        return true;
    }
    let mut prefix = String::new();
    for (index, part) in path.split('/').enumerate() {
        if index > 0 {
            prefix.push('/');
        }
        prefix.push_str(part);
        if wild(input, &prefix) {
            return true;
        }
    }
    false
}

/// Whether <text> matches <pattern>, where `*` matches any text.
pub fn wild(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut at = first.len();
    let end = text.len() - last.len();
    for part in &parts[1..parts.len() - 1] {
        match text[at..end].find(part) {
            Some(found) => at += found + part.len(),
            None => return false,
        }
    }
    true
}

/// The paths under <top>, relative to it, that the output <output> names:
/// itself when it has no `*` and exists, else every path whose segments match
/// its segments.
pub fn matches(top: &Path, output: &str) -> Result<Vec<String>> {
    matches_by(
        output,
        &mut |folder| {
            Ok(capped_store::entries_in(&top.join(folder))?
                .into_iter()
                .map(|(name, _)| name)
                .collect())
        },
        &mut |path| Ok(top.join(path).symlink_metadata().is_ok()),
    )
}

/// `matches`, for a checkout that <names> lists the folders of (the names in
/// a folder, by its path relative to the checkout; none for a folder that is
/// not there) and that <exists> says has a path or not.
pub fn matches_by(
    output: &str,
    names: &mut dyn FnMut(&str) -> Result<Vec<String>>,
    exists: &mut dyn FnMut(&str) -> Result<bool>,
) -> Result<Vec<String>> {
    let mut found = vec![String::new()];
    for segment in output.split('/').filter(|segment| !segment.is_empty()) {
        let mut next = Vec::new();
        for base in &found {
            if segment.contains('*') {
                for name in names(base)? {
                    if wild(segment, &name) {
                        next.push(join(base, &name));
                    }
                }
            } else if exists(&join(base, segment))? {
                next.push(join(base, segment));
            }
        }
        found = next;
    }
    Ok(found)
}

fn join(base: &str, name: &str) -> String {
    if base.is_empty() {
        name.to_string()
    } else {
        format!("{base}/{name}")
    }
}

/// Puts each of <outputs> kept in <kept> in place in <top>, and returns how
/// many files it wrote or deleted.
pub fn put_in_place(kept: &Path, top: &Path, outputs: &[String]) -> Result<usize> {
    use std::os::unix::fs::MetadataExt;
    let volume = std::fs::metadata(kept)
        .context(|| format!("reading {}", kept.display()))?
        .dev();
    let mut changed = 0;
    for output in outputs {
        let stored = matches(kept, output)?;
        if output.contains('*') {
            for present in matches(top, output)? {
                if !stored.contains(&present) {
                    remove_any(&top.join(&present))?;
                    changed += 1;
                }
            }
        } else if stored.is_empty() {
            fail!("the kept outputs in {} lack {output}", kept.display());
        }
        for path in stored {
            let from = kept.join(&path);
            let to = through_link(top, &path, from.is_dir(), volume)?;
            changed += mirror(&from, &to)?;
        }
    }
    Ok(changed)
}

/// Where the output <path> of the checkout <top> goes, for a kept output
/// that is a folder when <folder>. A checkout links some build folders to the
/// build volume, which a cleanup may empty, so a link to a folder on <volume>
/// (the store's device) on the way is followed, making the folder it points
/// at when that folder is gone. Any other link, such as one to a file or to a
/// folder on another volume, is the output's own path: putting the output in
/// place replaces the link and never writes through it.
fn through_link(top: &Path, path: &str, folder: bool, volume: u64) -> Result<PathBuf> {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let mut at = top.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        at.push(part);
        let last = index + 1 == parts.len();
        if !at.is_symlink() || (last && !folder) {
            continue;
        }
        let target = std::fs::read_link(&at).context(|| format!("reading {}", at.display()))?;
        let target = at.parent().expect("a link is in a folder").join(target);
        if !on_volume(&target, volume) || target.is_file() {
            if last {
                continue;
            }
            fail!(
                "{} links to {}, which is no folder on the build volume, so builds puts no output through it",
                at.display(),
                target.display()
            );
        }
        std::fs::create_dir_all(&target).context(|| format!("creating {}", target.display()))?;
        at = target;
    }
    Ok(at)
}

/// Whether <path>, or the nearest folder above it that exists, is on the
/// device <volume>.
fn on_volume(path: &Path, volume: u64) -> bool {
    use std::os::unix::fs::MetadataExt;
    path.ancestors()
        .find_map(|at| std::fs::metadata(at).ok())
        .is_some_and(|meta| meta.dev() == volume)
}

/// Makes <to> hold what <from> holds, writing only files whose bytes or mode
/// differ, and returns how many files it wrote or deleted.
fn mirror(from: &Path, to: &Path) -> Result<usize> {
    let kind = from
        .symlink_metadata()
        .context(|| format!("reading {}", from.display()))?
        .file_type();
    let present = to.symlink_metadata().ok().map(|meta| meta.file_type());
    if kind.is_dir() {
        if present.is_some_and(|present| !present.is_dir()) {
            remove_any(to)?;
        }
        std::fs::create_dir_all(to).context(|| format!("creating {}", to.display()))?;
        let mut changed = 0;
        let kept: Vec<(String, PathBuf)> = capped_store::entries_in(from)?;
        for (name, path) in capped_store::entries_in(to)? {
            if !kept.iter().any(|(kept, _)| *kept == name) {
                remove_any(&path)?;
                changed += 1;
            }
        }
        for (name, path) in kept {
            changed += mirror(&path, &to.join(name))?;
        }
        return Ok(changed);
    }
    if kind.is_symlink() {
        let target = std::fs::read_link(from).context(|| format!("reading {}", from.display()))?;
        if std::fs::read_link(to).ok().as_deref() == Some(target.as_path()) {
            return Ok(0);
        }
        remove_any(to)?;
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
        }
        std::os::unix::fs::symlink(&target, to).context(|| format!("linking {}", to.display()))?;
        return Ok(1);
    }
    if present.is_some_and(|present| present.is_file()) && same_file(from, to)? {
        return Ok(0);
    }
    if present.is_some() {
        remove_any(to)?;
    } else if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
    }
    clone_file(from, to)?;
    Ok(1)
}

/// Deletes the file, link or folder at <path>.
pub fn remove_any(path: &Path) -> Result<()> {
    let Ok(meta) = path.symlink_metadata() else {
        return Ok(());
    };
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
    .context(|| format!("deleting {}", path.display()))
}

/// Whether the files <one> and <other> have the same mode and hold the same
/// bytes: a file whose bytes match but whose mode differs, such as a new
/// executable bit, is written again.
fn same_file(one: &Path, other: &Path) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o7777)
            .context(|| format!("reading {}", path.display()))
    };
    Ok(mode(one)? == mode(other)? && same_bytes(one, other)?)
}

/// Whether the files <one> and <other> hold the same bytes.
fn same_bytes(one: &Path, other: &Path) -> Result<bool> {
    let (a, b) = (
        std::fs::metadata(one).context(|| format!("reading {}", one.display()))?,
        std::fs::metadata(other).context(|| format!("reading {}", other.display()))?,
    );
    if a.len() != b.len() {
        return Ok(false);
    }
    let mut a = std::io::BufReader::new(
        std::fs::File::open(one).context(|| format!("opening {}", one.display()))?,
    );
    let mut b = std::io::BufReader::new(
        std::fs::File::open(other).context(|| format!("opening {}", other.display()))?,
    );
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let read = a
            .read(&mut x)
            .context(|| format!("reading {}", one.display()))?;
        if read == 0 {
            return Ok(true);
        }
        b.read_exact(&mut y[..read])
            .context(|| format!("reading {}", other.display()))?;
        if x[..read] != y[..read] {
            return Ok(false);
        }
    }
}

/// Copies the file, link or folder <from> to <to>, which must not exist,
/// cloning files where the file system can.
fn clone_tree(from: &Path, to: &Path) -> Result<()> {
    mirror(from, to).map(|_| ())
}

/// Copies the file <from> to <to>, which does not exist, as a clone where the
/// file system makes one.
fn clone_file(from: &Path, to: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let (src, dst) = (
            std::ffi::CString::new(from.as_os_str().as_bytes()).expect("a path has no NUL"),
            std::ffi::CString::new(to.as_os_str().as_bytes()).expect("a path has no NUL"),
        );
        // SAFETY: both are NUL-terminated paths that live through the call.
        if unsafe { libc::clonefile(src.as_ptr(), dst.as_ptr(), 0) } == 0 {
            return Ok(());
        }
    }
    std::fs::copy(from, to)
        .map(|_| ())
        .context(|| format!("copying {} to {}", from.display(), to.display()))
}

/// Deletes the least recently used keys while the store is over <cap_kib>
/// (prune.rs).
pub fn prune(tool: &Tool, run: Run) -> Result<()> {
    prune_to(tool, run, CAP_KIB)
}

/// `prune` with the cap <cap_kib>.
pub fn prune_to(tool: &Tool, run: Run, cap_kib: u64) -> Result<()> {
    let root = root(&tool.places);
    crate::prune::prune_lock_files(
        tool,
        run,
        &locks_folder(&root),
        "lock files of stored steps, not taken for a day",
    );
    if !root.is_dir() {
        return Ok(());
    }
    capped_store::prune(tool, run, &root, cap_kib, || {
        Ok(Some(vec![Group {
            folder: root.clone(),
            kept: kept(&root)?,
        }]))
    })
}

/// What the store holds, as its cap sees it: one group of every step's keys.
fn kept(root: &Path) -> Result<Vec<Kept>> {
    let mut kept = Vec::new();
    for (_, step) in capped_store::tops_in(root)? {
        kept.extend(kept_of_step(&step)?);
    }
    Ok(kept)
}

/// The keys an add may delete to make room (store_room.rs). A staging
/// folder or a loose file is the cleanup's to delete, and an add neither
/// counts nor deletes it.
fn room_units(root: &Path) -> Result<Vec<crate::store_room::Unit>> {
    Ok(kept(root)?
        .into_iter()
        .filter_map(|kept| match kept {
            Kept::Folder {
                folder, last_use, ..
            } => Some(crate::store_room::Unit { folder, last_use }),
            _ => None,
        })
        .collect())
}

/// What a step's folder holds.
fn kept_of_step(step: &Path) -> Result<Vec<Kept>> {
    let mut kept = Vec::new();
    for (name, path) in capped_store::entries_in(step)? {
        if !path.is_dir() || path.is_symlink() {
            kept.push(Kept::Loose { file: path });
            continue;
        }
        let used = path.join(USED);
        let (last_use, reader_lock) =
            match std::fs::metadata(&used).and_then(|meta| meta.modified()) {
                // A reader holds the key's USED file shared while it puts
                // the outputs in place (`reuse`).
                Ok(time) => (
                    Use::At(
                        time.duration_since(std::time::UNIX_EPOCH)
                            .map(|since| since.as_secs() as i64)
                            .unwrap_or(0),
                    ),
                    Some(used),
                ),
                Err(_) if name.starts_with('.') => {
                    kept.push(Kept::Staging { folder: path });
                    continue;
                }
                Err(_) => (Use::NewestInside, None),
            };
        kept.push(Kept::Folder {
            folder: capped_store::Folder { path, reader_lock },
            last_use,
            what: "a stored step's outputs",
        });
    }
    Ok(kept)
}

#[cfg(test)]
#[path = "step_store_tests.rs"]
mod tests;
