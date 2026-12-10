//! The host side of a crate's compile that another Mac sends here
//! (remote_compile.rs): a mirror of the sender's files and the compile run
//! in it, through `builds __compile-mirror`.
//!
//! The mirror is `.compile-mirror/<sender>` in the host's builds root. A file
//! at the path P on the sender is at `<mirror>/P` here, with the sender's
//! size and modification time, so a compile here reads the same files at the
//! same paths under the mirror, and a file the mirror holds already is not
//! sent again: `lacks` names the files whose size or time differ. `run`
//! takes the files the sender sent, as a tar archive after one line that
//! describes the compile (`Request`), puts each in place by a rename, so a
//! compile that reads it meanwhile reads it whole, and runs the compile with
//! this host's compiler wrapper (rustc_wrapper.rs) in the mirror of the
//! sender's folder. The sender's paths in the arguments and the variables
//! become their mirror's (`Mapping::to_mirror`), and the sender's toolchains
//! this host's. rustc writes the mirror's paths as the sender's
//! (`--remap-path-prefix=<mirror>=`), and the wrapper writes the folder as
//! `.` as it does on the sender, so what rustc writes holds the sender's
//! paths. `run` prints one line of how the compile ended (`Ran`), then, when
//! it passed, a tar archive of its outputs.
//!
//! The outputs stay in the mirror, so a later compile that reads them needs
//! nothing sent once the sender has them with the same time. The mirror
//! keeps each file until the host's volume is under its floor, which deletes
//! the mirror's files with the rest of the build output, the least recently
//! read first (`files`, floor.rs). The prune deletes only the staging folders
//! that an ended `run` left (`prune`).

use std::ffi::OsString;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;

/// The word after `builds` that runs the host side.
pub const COMMAND: &str = "__compile-mirror";

/// The mirrors' folder in a host's builds root.
pub const FOLDER: &str = ".compile-mirror";

/// The mirrors' folder on the host of <places>.
pub fn folder(places: &Places) -> PathBuf {
    places.root.join(FOLDER)
}

/// The mirror of the files of the sender <sender> on the host of <places>.
pub fn mirror(places: &Places, sender: &str) -> PathBuf {
    folder(places).join(sender)
}

/// What a staging folder's name starts with (`unpack`).
const STAGING: &str = ".staging-";

/// A file a compile reads, as the sender has it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Have {
    pub path: String,
    pub size: u64,
    /// Its modification time, in nanoseconds since 1970.
    pub mtime_ns: i128,
}

impl Have {
    /// <path> as it is on this host now.
    pub fn of(path: &Path) -> Result<Have> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).context(|| format!("reading {}", path.display()))?;
        Ok(Have {
            path: path.display().to_string(),
            size: meta.len(),
            mtime_ns: i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
        })
    }

    /// Whether this file has <other>'s size and time.
    fn same(&self, other: &Have) -> bool {
        self.size == other.size && self.mtime_ns == other.mtime_ns
    }
}

/// The compile the sender asks for.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Request {
    /// The folder the sender's cargo ran rustc in.
    pub folder: String,
    /// The sender's folders whose files the compile reads: its home and
    /// builds root, and its folder when that is in neither.
    pub prefixes: Vec<String>,
    /// The sender's folder of Rust toolchains, whose path the compiler's
    /// path starts with.
    pub toolchains: String,
    /// The compiler's path, then rustc's arguments, as the sender's cargo
    /// gave them.
    pub args: Vec<String>,
    /// The variables cargo gave rustc on the sender (remote_compile.rs
    /// `sent_variables`).
    pub variables: Vec<(String, String)>,
}

/// How a compile here ended.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Ran {
    pub code: i32,
    /// What rustc printed, with the sender's paths.
    pub stdout: String,
    pub stderr: String,
    /// The names of the outputs in the compile's output folder, which the
    /// archive after this line holds when the compile passed: at least one
    /// then.
    pub outputs: Vec<String>,
}

/// How paths of the sender become the paths of the mirror here and back.
pub struct Mapping {
    /// Each sender's path prefix and its path here, the longest first.
    pairs: Vec<(String, String)>,
    mirror: String,
}

impl Mapping {
    /// The mapping for <request>, into <mirror>, with this host's toolchains
    /// in <toolchains>.
    pub fn of(request: &Request, mirror: &Path, toolchains: &Path) -> Mapping {
        let mirror = mirror.display().to_string();
        let mut pairs: Vec<(String, String)> = request
            .prefixes
            .iter()
            .map(|prefix| (prefix.clone(), format!("{mirror}{prefix}")))
            .collect();
        pairs.push((request.toolchains.clone(), toolchains.display().to_string()));
        pairs.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
        Mapping { pairs, mirror }
    }

    /// <text> with each path that starts with a sender's prefix written as
    /// its path here. A prefix counts only where a path starts: at the
    /// start of <text> or after a character that no path holds, such as `=`
    /// or a space, and only when the path goes on with `/` or ends there.
    pub fn to_mirror(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        'scan: while at < text.len() {
            let starts = at == 0
                || !text[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|before| before.is_alphanumeric() || "._-/~".contains(before));
            if starts {
                for (from, to) in &self.pairs {
                    let rest = &text[at..];
                    if rest.starts_with(from.as_str())
                        && matches!(rest[from.len()..].chars().next(), None | Some('/'))
                    {
                        out.push_str(to);
                        at += from.len();
                        continue 'scan;
                    }
                }
            }
            let next = text[at..].chars().next().expect("at is inside text");
            out.push(next);
            at += next.len_utf8();
        }
        out
    }

    /// <text>, which names paths here, with each path in the mirror written
    /// as the sender's.
    pub fn to_sender(&self, text: &str) -> String {
        text.replace(&self.mirror, "")
    }

    /// The argument that has rustc write each path in the mirror as the
    /// sender's.
    pub fn remap_arg(&self) -> String {
        format!("--remap-path-prefix={}=", self.mirror)
    }
}

/// `builds __compile-mirror lacks <sender>`: reads the sender's files (a
/// JSON list of `Have`) on stdin and prints, as a JSON list, the index of
/// each that the mirror lacks (`lacking`).
fn lacks(places: &Places, sender: &str) -> Result<()> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .context(|| "reading the sender's files".to_string())?;
    let files: Vec<Have> =
        serde_json::from_str(&text).context(|| "reading the sender's files".to_string())?;
    let lacking = lacking(&mirror(places, sender), &files)?;
    crate::output::answer(format!(
        "{}\n",
        serde_json::to_string(&lacking).expect("indexes serialize")
    ));
    Ok(())
}

/// The index of each of <files> that <mirror> lacks, or holds with another
/// size or time.
pub fn lacking(mirror: &Path, files: &[Have]) -> Result<Vec<usize>> {
    let mut lacking = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let here = in_mirror(mirror, &file.path);
        let held = match std::fs::metadata(&here) {
            Ok(_) => Have::of(&here)?.same(file),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => fail!("reading {}: {error}", here.display()),
        };
        if !held {
            lacking.push(index);
        }
    }
    Ok(lacking)
}

/// The path in <mirror> of the sender's absolute <path>.
pub fn in_mirror(mirror: &Path, path: &str) -> PathBuf {
    mirror.join(path.trim_start_matches('/'))
}

/// `builds __compile-mirror run <sender>` (the module's doc).
fn run(places: &Places, sender: &str) -> Result<()> {
    let mut input = std::io::BufReader::new(std::io::stdin().lock());
    let mut line = String::new();
    input
        .read_line(&mut line)
        .context(|| "reading the compile's request".to_string())?;
    let request: Request =
        serde_json::from_str(&line).context(|| "reading the compile's request".to_string())?;
    let mirror = mirror(places, sender);
    let store = places
        .caches()
        .is_dir()
        .then(|| super::clone_store::root(places));
    receive(&mut input, &mirror, store.as_deref())?;
    let toolchains = places.rustup_home.join("toolchains");
    let mapping = Mapping::of(&request, &mirror, &toolchains);
    let (program, args) = request
        .args
        .split_first()
        .ok_or_else(|| crate::fail::Fail::Message("the request names no compiler".to_string()))?;
    let mut args: Vec<OsString> = args
        .iter()
        .map(|arg| OsString::from(mapping.to_mirror(arg)))
        .collect();
    args.insert(0, OsString::from(mapping.to_mirror(program)));
    args.push(OsString::from(mapping.remap_arg()));
    let folder = PathBuf::from(mapping.to_mirror(&request.folder));
    std::fs::create_dir_all(&folder).context(|| format!("creating {}", folder.display()))?;
    if let Some(out_dir) = super::out_dir(&args) {
        std::fs::create_dir_all(&out_dir).context(|| format!("creating {}", out_dir.display()))?;
    }
    let mut command = Command::new(crate::links::path(&places.home, super::NAME));
    command
        .args(&args)
        .current_dir(&folder)
        .envs(
            request
                .variables
                .iter()
                .map(|(name, value)| (name, mapping.to_mirror(value))),
        )
        .stdin(Stdio::null());
    let output = command
        .output()
        .context(|| "running the compiler wrapper".to_string())?;
    let code = crate::fail::exit_code(output.status);
    let outputs = if code == 0 {
        let outputs = super::outputs(&args)?;
        if outputs.is_empty() {
            fail!("the compile passed and wrote no outputs");
        }
        outputs
    } else {
        Vec::new()
    };
    for output in &outputs {
        if output.extension().is_some_and(|extension| extension == "d") {
            dep_info_as_sender(output, &mapping)?;
        }
    }
    let ran = Ran {
        code,
        stdout: mapping.to_sender(&String::from_utf8_lossy(&output.stdout)),
        stderr: mapping.to_sender(&String::from_utf8_lossy(&output.stderr)),
        outputs: outputs
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect(),
    };
    let mut stdout = crate::output::answer_handle().lock();
    writeln!(
        stdout,
        "{}",
        serde_json::to_string(&ran).expect("an outcome serializes")
    )
    .and_then(|()| stdout.flush())
    .context(|| "printing how the compile ended".to_string())?;
    if code != 0 {
        return Ok(());
    }
    let out_dir = super::out_dir(&args).expect("a compile with outputs names its folder");
    let status = Command::new("tar")
        .args(["--format=pax", "-cf", "-", "-C"])
        .arg(&out_dir)
        .arg("--")
        .args(&ran.outputs)
        .stdout(crate::output::inherit())
        .status()
        .context(|| "running tar".to_string())?;
    if !status.success() {
        fail!("tar of the compile's outputs failed ({status})");
    }
    Ok(())
}

/// Writes the paths of the dep-info <file>, which rustc wrote as the
/// mirror's, as the sender's, keeping the file's time: cargo on the sender
/// reads them to tell when the crate must compile again.
fn dep_info_as_sender(file: &Path, mapping: &Mapping) -> Result<()> {
    let meta = std::fs::metadata(file).context(|| format!("reading {}", file.display()))?;
    let text = std::fs::read_to_string(file).context(|| format!("reading {}", file.display()))?;
    std::fs::write(file, mapping.to_sender(&text))
        .context(|| format!("writing {}", file.display()))?;
    let modified = meta
        .modified()
        .context(|| format!("reading {}", file.display()))?;
    std::fs::File::options()
        .write(true)
        .open(file)
        .and_then(|open| open.set_modified(modified))
        .context(|| format!("setting the time of {}", file.display()))
}

/// Unpacks the tar archive on <input>, the sender's files under their paths
/// from `/`, into <mirror>, and shares them through the clone <store> when
/// there is one.
fn receive(input: &mut impl Read, mirror: &Path, store: Option<&Path>) -> Result<()> {
    std::fs::create_dir_all(mirror).context(|| format!("creating {}", mirror.display()))?;
    let placed = unpack(input, mirror, "the compile's files")?;
    if let Some(store) = store {
        super::clone_store::share(store, &placed);
    }
    Ok(())
}

/// Unpacks the tar archive on <input>, <what>, into a folder of its own in
/// <into>, then renames each file to the same path under <into>, so that a
/// compile never reads one half written. Returns the files it placed.
pub fn unpack(input: &mut impl Read, into: &Path, what: &str) -> Result<Vec<PathBuf>> {
    let staging = into.join(format!(
        "{STAGING}{}-{}",
        std::process::id(),
        crate::job_claim::now_nanos()
    ));
    std::fs::create_dir(&staging).context(|| format!("creating {}", staging.display()))?;
    let unpacked = (|| {
        let mut tar = Command::new("tar")
            .args(["-xf", "-", "-C"])
            .arg(&staging)
            .stdin(Stdio::piped())
            .spawn()
            .context(|| "running tar".to_string())?;
        let copied = std::io::copy(input, tar.stdin.as_mut().expect("stdin was piped"));
        drop(tar.stdin.take());
        let status = tar.wait().context(|| "waiting for tar".to_string())?;
        copied.context(|| format!("receiving {what}"))?;
        if !status.success() {
            fail!("unpacking {what} failed ({status})");
        }
        let mut placed = Vec::new();
        place(&staging, &staging, into, &mut placed)?;
        Ok(placed)
    })();
    let removed =
        std::fs::remove_dir_all(&staging).context(|| format!("removing {}", staging.display()));
    let placed = unpacked?;
    removed?;
    Ok(placed)
}

/// Renames each file under <folder>, a part of <staging>, to the same path
/// under <into>, adding each to <placed>.
fn place(folder: &Path, staging: &Path, into: &Path, placed: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(folder).context(|| format!("reading {}", folder.display()))? {
        let entry = entry.context(|| format!("reading {}", folder.display()))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .context(|| format!("reading {}", path.display()))?;
        if kind.is_dir() {
            place(&path, staging, into, placed)?;
            continue;
        }
        let relative = path
            .strip_prefix(staging)
            .expect("under the staging folder");
        let target = into.join(relative);
        let parent = target.parent().expect("a placed file is in a folder");
        std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
        std::fs::rename(&path, &target)
            .context(|| format!("moving {} to {}", path.display(), target.display()))?;
        placed.push(target);
    }
    Ok(())
}

/// Runs `builds __compile-mirror <lacks|run> <sender>` with <args>, the
/// words after the command.
pub fn run_command(args: &[OsString]) -> Result<()> {
    let places = Places::from_env()?;
    let words: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match words.as_slice() {
        [what, sender] if what == "lacks" => lacks(&places, sender),
        [what, sender] if what == "run" => run(&places, sender),
        _ => fail!("usage: builds {COMMAND} lacks|run <sender>"),
    }
}

/// Deletes each staging folder in the mirrors that a `run` left when it
/// ended before it removed the folder: one that nothing wrote in for a day,
/// since a run's unpack takes seconds (prune.rs).
pub fn prune(tool: &crate::tool::Tool, run: crate::prune::Run) {
    let root = folder(&tool.places);
    let listing = (|| {
        let mirrors: Vec<PathBuf> = match std::fs::read_dir(&root) {
            Ok(entries) => entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("{}: {error}", root.display())),
        };
        crate::prune::old_entries(&mirrors, 1, tool.places.uid, tool.now, |name, meta| {
            name.starts_with(STAGING) && meta.is_dir()
        })
    })();
    crate::prune::prune_listed(
        run,
        "staging folders of the compile mirrors that ended runs left",
        listing,
    );
}

/// Every file in the mirrors on the host of <places> but those of a staging
/// folder, each last used when a compile last read it, which the floor may
/// delete.
pub fn files(places: &Places) -> Result<Vec<crate::floor::StoreFile>> {
    let mut found = Vec::new();
    let root = folder(places);
    for (_, mirror) in crate::capped_store::folders_in(&root)? {
        files_in(&mirror, &mut found)?;
    }
    Ok(found)
}

/// Adds to <found> each file under <folder>, leaving out the staging
/// folders.
fn files_in(folder: &Path, found: &mut Vec<crate::floor::StoreFile>) -> Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => fail!("listing {}: {error}", folder.display()),
    };
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", folder.display()))?;
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            // A compile renamed it away after the listing.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => fail!("reading {}: {error}", path.display()),
        };
        if meta.is_dir() {
            if !entry.file_name().to_string_lossy().starts_with(STAGING) {
                files_in(&path, found)?;
            }
        } else {
            found.push(crate::floor::StoreFile {
                used: meta.accessed().unwrap_or(std::time::UNIX_EPOCH),
                bytes: meta.len(),
                path,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "compile_mirror_tests.rs"]
mod tests;
