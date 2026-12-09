//! A crate's compile that goes to another Mac: which compiles may go, and
//! the send of one there (compile_mirror.rs runs it there).
//!
//! A `builds cargo` run on this Mac that could have gone to other Macs of
//! this Mac's system and processor names them to its compiles in
//! `HOSTS_VARIABLE` (`Offer`). A compile of a library may go to one of them
//! (`plan`) when its last compiles here were recorded (compile_record.rs)
//! and took at least `MOVE_FACTOR` times the time its move takes: the
//! latency of the host's connection and the bytes of its inputs and outputs
//! at the rate the cable between the Macs carries over ssh. The compiler
//! wrapper then waits for a core token in this Mac's pool and on each such
//! host at once, and the compile runs where it would finish first
//! (token_place.rs `place_among`): here at the moment this Mac's pool
//! grants the token plus the compile's time here, there at the moment that
//! host's pool grants it plus the time its compiles from here took there
//! with their moves, or, before any did, its time here plus its move.
//!
//! A compile that goes (`send`) sends the host the files it reads that the
//! host's mirror of this Mac lacks, runs there, and its outputs come back to
//! the same paths here, with what rustc printed. The files it reads are the
//! crate's folder, the sources and other files the dep-info of its last
//! compile names, its build script's output folder, and the libraries of its
//! dependencies, each in the dependency's own output folder. A compile whose
//! last compile left no dep-info, which would name the files it reads outside
//! its folder, stays here, and so does one whose dependencies' libraries
//! share its output folder, as in cargo's older layout of one `deps` folder.
//!
//! These stay here too: a compile of anything but a library (a binary, a
//! test, a procedural macro, a `dylib`, `cdylib` or `staticlib`, each of
//! which links), an incremental compile, and one whose sources name
//! `CARGO_MANIFEST_DIR` or `CARGO_MANIFEST_PATH` other than to include a
//! file, since rustc there would write the mirror's path into it.

use std::ffi::OsString;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::compile_mirror::{Have, Ran, Request};
use super::compile_record::Estimate;
use crate::fail;
use crate::fail::{Context, Result};
use crate::host::Host;
use crate::places::Places;

/// The variable that names the hosts a run's compiles may go to (`Offer`).
pub const HOSTS_VARIABLE: &str = "BUILDS_COMPILE_HOSTS";

/// The bytes a second the cable carries over ssh: 256 MiB went to the M1
/// in 0.34 to 0.36 s, and came back in 0.34 s (measured 2026-12-09).
const BYTES_PER_SECOND: u64 = 750_000_000;

/// The time a move takes before its bytes: three ssh commands on the
/// host's shared connection, each a round trip of about 30 ms and the start
/// of builds there of about 20 ms more (measured 2026-12-09).
const LATENCY: Duration = Duration::from_millis(150);

/// How many times its move a compile's time here must be for it to go.
pub const MOVE_FACTOR: u32 = 4;

/// The hosts a cargo run's compiles may go to, and the job they join there.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Offer {
    /// The hosts' names, as `builds host list` names them.
    pub hosts: Vec<String>,
    /// When the run started, in milliseconds since 1970, by which each
    /// compile stands in the hosts' pools.
    pub started_ms: i64,
    /// What the run is, for the lines that name the jobs.
    pub what: String,
}

impl Offer {
    /// The value of `HOSTS_VARIABLE` for this offer.
    pub fn value(&self) -> String {
        serde_json::to_string(self).expect("an offer serializes")
    }

    /// The offer in <env>'s `HOSTS_VARIABLE`, None when it is unset.
    pub fn from_env(env: &dyn Fn(&str) -> Option<OsString>) -> Result<Option<Offer>> {
        let Some(value) = env(HOSTS_VARIABLE) else {
            return Ok(None);
        };
        let value = value.to_string_lossy();
        Ok(Some(
            serde_json::from_str(&value).context(|| format!("reading {HOSTS_VARIABLE}={value}"))?,
        ))
    }
}

/// A compile that may go, as `plan` found it.
#[derive(Debug)]
pub struct Plan {
    /// What the compile takes here.
    pub here: Duration,
    /// What it takes on each host of the offer, with its move, in the
    /// offer's order.
    pub there: Vec<Duration>,
    pub inputs: Vec<PathBuf>,
}

/// What a compile moves: its inputs' bytes and its outputs', at the cable's
/// rate, after the latency.
fn move_time(bytes: u64) -> Duration {
    LATENCY + Duration::from_millis(bytes.saturating_mul(1000) / BYTES_PER_SECOND)
}

/// Whether the compile of rustc's arguments <args> (the compiler, then its
/// arguments), run in <folder> with the variables <env> reads, may go to a
/// host of <offer>, given its compiles recorded in <compiles> (`Plan`), or
/// why it stays here.
pub fn plan(
    args: &[OsString],
    folder: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    offer: &Offer,
    compiles: &[super::compile_record::Compile],
) -> Result<std::result::Result<Plan, String>> {
    if let Err(why) = only_a_library(args) {
        return Ok(Err(why));
    }
    let Some(here) = super::compile_record::estimate(compiles, crate::host::LOCAL) else {
        return Ok(Err("no compile of it was recorded here".to_string()));
    };
    let here_time = Duration::from_millis(here.ms);
    // A compile that would stay even with no bytes to move reads no inputs.
    if here_time < LATENCY * MOVE_FACTOR {
        return Ok(Err(format!(
            "it takes {} ms here, under {MOVE_FACTOR} times the {} ms a move takes before its bytes",
            here.ms,
            LATENCY.as_millis()
        )));
    }
    let inputs = match inputs(args, folder, env)? {
        Ok(inputs) => inputs,
        Err(why) => return Ok(Err(why)),
    };
    let mut bytes = here.out_bytes;
    for input in &inputs {
        bytes += std::fs::metadata(input)
            .context(|| format!("reading {}", input.display()))?
            .len();
    }
    let moving = move_time(bytes);
    if here_time < moving * MOVE_FACTOR {
        return Ok(Err(format!(
            "it takes {} ms here, under {MOVE_FACTOR} times the {} ms its move takes",
            here.ms,
            moving.as_millis()
        )));
    }
    let there = offer
        .hosts
        .iter()
        .map(
            |host| match super::compile_record::estimate(compiles, host) {
                Some(Estimate { ms, .. }) => Duration::from_millis(ms),
                None => here_time + moving,
            },
        )
        .collect();
    Ok(Ok(Plan {
        here: here_time,
        there,
        inputs,
    }))
}

/// Whether <args> compile only a library, or why the compile stays.
fn only_a_library(args: &[OsString]) -> std::result::Result<(), String> {
    let words: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut types = Vec::new();
    for (at, word) in words.iter().enumerate() {
        let value = |flag: &str| {
            if word == flag {
                words.get(at + 1).cloned()
            } else {
                word.strip_prefix(&format!("{flag}=")).map(str::to_string)
            }
        };
        if let Some(kinds) = value("--crate-type") {
            types.extend(kinds.split(',').map(str::to_string));
        }
        if word == "--test" {
            return Err("it compiles tests, which link".to_string());
        }
        if word.starts_with("-Cincremental=")
            || (word == "-C"
                && words
                    .get(at + 1)
                    .is_some_and(|setting| setting.starts_with("incremental=")))
        {
            return Err("it compiles incrementally, from files only this Mac holds".to_string());
        }
    }
    if types.is_empty() {
        return Err("it names no crate type".to_string());
    }
    match types
        .iter()
        .find(|kind| !matches!(kind.as_str(), "lib" | "rlib"))
    {
        Some(kind) => Err(format!("it compiles a {kind}, which links")),
        None => Ok(()),
    }
}

/// The value of rustc's flag <flag> in <args>, as `--flag value` or
/// `--flag=value`, each time it comes.
fn values(args: &[OsString], flag: &str) -> Vec<String> {
    let words: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut found = Vec::new();
    for (at, word) in words.iter().enumerate() {
        if word == flag {
            found.extend(words.get(at + 1).cloned());
        } else if let Some(value) = word.strip_prefix(&format!("{flag}=")) {
            found.push(value.to_string());
        }
    }
    found
}

/// The files the compile of <args> in <folder> reads, which the host needs
/// (the module's doc), or why it stays.
pub fn inputs(
    args: &[OsString],
    folder: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<std::result::Result<Vec<PathBuf>, String>> {
    let absolute = |path: &str| folder.join(path);
    let Some(dep_info) = super::dep_info(args) else {
        return Ok(Err("it names no output folder".to_string()));
    };
    let named = match std::fs::read_to_string(&dep_info) {
        Ok(text) => dep_info_files(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Err(
                "no dep-info of an earlier compile names the files it reads".to_string(),
            ));
        }
        Err(error) => fail!("reading {}: {error}", dep_info.display()),
    };
    let out_dir = super::out_dir(args).expect("a compile with dep-info has an output folder");
    let mut found: Vec<PathBuf> = Vec::new();
    for path in named {
        let path = absolute(&path);
        // A file the last compile read and that is gone now is no input, and
        // neither is what it wrote.
        if path.is_file() && !path.starts_with(&out_dir) {
            found.push(path);
        }
    }
    let mut sources = Vec::new();
    if let Some(manifest) = env("CARGO_MANIFEST_DIR") {
        // A crate's own target folder holds what it builds, not what it
        // reads.
        all_files(
            Path::new(&manifest),
            &|name| name.starts_with("target"),
            &mut sources,
        )?;
    }
    if let Some(out_dir) = env("OUT_DIR") {
        all_files(Path::new(&out_dir), &|_| false, &mut sources)?;
    }
    for source in &sources {
        if source
            .extension()
            .is_some_and(|extension| extension == "rs")
            && let Some(why) = names_its_folder(source)?
        {
            return Ok(Err(why));
        }
    }
    found.extend(sources);
    for library in values(args, "--extern") {
        if let Some((_, path)) = library.split_once('=') {
            found.push(absolute(path));
        }
    }
    for search in values(args, "-L") {
        if let Some(dir) = search.strip_prefix("dependency=") {
            let dir = absolute(dir);
            // cargo's older layout names one folder of every crate's
            // libraries, where the compile writes too: the libraries it
            // reads there are unknown.
            if dir == out_dir {
                return Ok(Err(format!(
                    "its dependencies' libraries share its output folder {}",
                    out_dir.display()
                )));
            }
            libraries_in(&dir, &mut found)?;
        }
    }
    found.sort();
    found.dedup();
    Ok(Ok(found))
}

/// The files that the dep-info <text> (make's format, as rustc writes it)
/// names, its targets and prerequisites both; rustc's `# env-dep` lines name
/// none.
fn dep_info_files(text: &str) -> Vec<String> {
    let mut files = Vec::new();
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let mut word = String::new();
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek().is_some() => word.push(chars.next().expect("peeked")),
                ' ' => {
                    if !word.is_empty() {
                        files.push(std::mem::take(&mut word));
                    }
                }
                _ => word.push(c),
            }
        }
        if !word.is_empty() {
            files.push(word);
        }
    }
    files
        .into_iter()
        .filter_map(|word| {
            let word = word.strip_suffix(':').map(str::to_string).unwrap_or(word);
            (!word.is_empty()).then_some(word)
        })
        .collect()
}

/// Why the Rust source <file> keeps its compile here: it names
/// `CARGO_MANIFEST_DIR` or `CARGO_MANIFEST_PATH` other than as the folder of
/// a file it includes (`include_str!(concat!(env!("CARGO_MANIFEST_DIR")`),
/// so rustc on the host could write the mirror's path into what it makes.
fn names_its_folder(file: &Path) -> Result<Option<String>> {
    let text = std::fs::read(file).context(|| format!("reading {}", file.display()))?;
    let text = String::from_utf8_lossy(&text);
    for (at, _) in text.match_indices("CARGO_MANIFEST_") {
        let before = &text[..at];
        if !(before.ends_with("include_str!(concat!(env!(\"")
            || before.ends_with("include_bytes!(concat!(env!(\""))
        {
            return Ok(Some(format!(
                "{} names its crate's folder, which rustc on another host would write as that host's",
                file.display()
            )));
        }
    }
    Ok(None)
}

/// Adds every file under <folder> to <found>, but none in a folder whose
/// name <skipped> says to leave out.
fn all_files(
    folder: &Path,
    skipped: &dyn Fn(&str) -> bool,
    found: &mut Vec<PathBuf>,
) -> Result<()> {
    for entry in std::fs::read_dir(folder).context(|| format!("reading {}", folder.display()))? {
        let entry = entry.context(|| format!("reading {}", folder.display()))?;
        let kind = entry
            .file_type()
            .context(|| format!("reading {}", entry.path().display()))?;
        if kind.is_dir() {
            if !skipped(&entry.file_name().to_string_lossy()) {
                all_files(&entry.path(), skipped, found)?;
            }
        } else if kind.is_file() {
            found.push(entry.path());
        }
    }
    Ok(())
}

/// Adds to <found> the libraries in <folder>, a dependency's own output
/// folder (cargo's build-dir layout), that rustc reads for the crates it
/// depends on.
fn libraries_in(folder: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(folder).context(|| format!("reading {}", folder.display()))? {
        let path = entry
            .context(|| format!("reading {}", folder.display()))?
            .path();
        if path.extension().is_some_and(|extension| {
            ["rmeta", "rlib", "dylib", "so"]
                .iter()
                .any(|kind| extension == *kind)
        }) {
            found.push(path);
        }
    }
    Ok(())
}

/// The variables of <env>, the wrapper's, that the compile there gets: those
/// cargo and the crate's build script set for rustc, none of the ones that
/// say what this Mac's processes are (its home, PATH, terminal and
/// session), and none of builds' own or the jobserver's, which the host's
/// compile has of its own. A variable that is not UTF-8 keeps the compile
/// here, saying why.
pub fn sent_variables(
    env: impl Iterator<Item = (OsString, OsString)>,
) -> std::result::Result<Vec<(String, String)>, String> {
    const MACHINE: [&str; 17] = [
        "HOME",
        "PATH",
        "TMPDIR",
        "USER",
        "LOGNAME",
        "SHELL",
        "PWD",
        "OLDPWD",
        "SHLVL",
        "_",
        "MAKEFLAGS",
        "MFLAGS",
        "CARGO_MAKEFLAGS",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "RUSTC_WRAPPER",
    ];
    const MACHINE_PREFIXES: [&str; 7] = [
        "BUILDS_", "SSH_", "SCCACHE_", "DYLD_", "__CF", "XPC_", "TERM",
    ];
    let mut sent = Vec::new();
    for (name, value) in env {
        let (Some(name), Some(value)) = (name.to_str(), value.to_str()) else {
            return Err(format!(
                "the variable {} is not UTF-8",
                name.to_string_lossy()
            ));
        };
        if !MACHINE.contains(&name)
            && !MACHINE_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
        {
            sent.push((name.to_string(), value.to_string()));
        }
    }
    Ok(sent)
}

/// How a compile sent to a host went.
pub struct Sent {
    pub ran: Ran,
    /// The bytes of the inputs sent, and of the outputs that came back.
    pub sent_bytes: u64,
    pub got_bytes: u64,
    pub took: Duration,
}

/// The name of this Mac's mirror on the hosts: its host name.
fn sender() -> Result<String> {
    let mut name = [0u8; 256];
    // SAFETY: gethostname writes at most the buffer's length into it.
    if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } != 0 {
        fail!(
            "reading this Mac's host name: {}",
            std::io::Error::last_os_error()
        );
    }
    let end = name
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(name.len());
    Ok(String::from_utf8_lossy(&name[..end]).into_owned())
}

/// The shell script that runs `builds <words>` on <host>.
fn on_host(host: &Host, words: &[String]) -> String {
    format!(
        "{}{}",
        crate::remote::root_script(host),
        crate::app_remote::shell_line(words)
    )
}

/// Sends the compile of <args> in <folder>, whose inputs are <inputs> and
/// whose variables are <variables>, to <host> (the module's doc), where it
/// joins the host's pool as the job of <offer> and ends the placement
/// <placed> there, and puts its outputs in place here once it passed.
/// Fails when the host does not take the compile or its outputs do not come
/// back, which leaves the compile to run here.
pub fn send(
    places: &Places,
    ssh: &crate::host::Ssh,
    host: &Host,
    (offer, placed): (&Offer, &str),
    (args, folder, variables): (&[OsString], &Path, Vec<(String, String)>),
    inputs: &[PathBuf],
) -> Result<Sent> {
    let began = Instant::now();
    let sender = sender()?;
    let haves = inputs
        .iter()
        .map(|input| Have::of(input))
        .collect::<Result<Vec<_>>>()?;
    let lacking = ask_lacking(ssh, host, &sender, &haves)?;
    let sent: Vec<&Have> = lacking.iter().map(|index| &haves[*index]).collect();
    let sent_bytes = sent.iter().map(|have| have.size).sum();
    let request = Request {
        folder: folder.display().to_string(),
        prefixes: prefixes(places, folder),
        toolchains: rustup_toolchains(places).display().to_string(),
        args: args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect(),
        variables,
    };
    let joined = crate::token_pool_job::joined_there(
        offer.started_ms,
        &offer.what,
        Some(placed),
        vec![
            "builds".to_string(),
            super::compile_mirror::COMMAND.to_string(),
            "run".to_string(),
            sender,
        ],
    );
    let mut child = crate::host::command_at(
        ssh,
        host,
        &on_host(host, &joined),
        crate::host::Terminal::None,
    )?
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .context(|| format!("starting the compile on host {}", host.name))?;
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let stderr = child.stderr.take().expect("stderr was piped");
    let said = std::thread::spawn(move || {
        let mut text = String::new();
        std::io::BufReader::new(stderr)
            .read_to_string(&mut text)
            .map(|_| text)
    });
    let wrote = (|| -> Result<()> {
        writeln!(
            stdin,
            "{}",
            serde_json::to_string(&request).expect("a request serializes")
        )
        .context(|| format!("sending the compile to host {}", host.name))?;
        // The names go on tar's stdin, since a crate's files can be more
        // than a command line holds. tar sends the file each link names
        // (-L), since a link's target is a path of this Mac's.
        let mut tar = Command::new("tar")
            .args(["--format=pax", "-L", "-cf", "-", "-C", "/", "-T", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context(|| "running tar".to_string())?;
        let names: String = sent
            .iter()
            .map(|have| format!("{}\n", have.path.trim_start_matches('/')))
            .collect();
        let mut names_in = tar.stdin.take().expect("stdin was piped");
        let naming = std::thread::spawn(move || names_in.write_all(names.as_bytes()));
        let copied = std::io::copy(tar.stdout.as_mut().expect("stdout was piped"), &mut stdin);
        let status = tar.wait().context(|| "waiting for tar".to_string())?;
        naming
            .join()
            .expect("the writer does not panic")
            .context(|| "naming the compile's files to tar".to_string())?;
        copied.context(|| format!("sending the compile's files to host {}", host.name))?;
        if !status.success() {
            fail!("tar of the compile's files failed ({status})");
        }
        Ok(())
    })();
    drop(stdin);
    let mut stdout = std::io::BufReader::new(child.stdout.take().expect("stdout was piped"));
    let mut line = String::new();
    let read = stdout.read_line(&mut line);
    let outcome = (|| -> Result<(Ran, u64)> {
        wrote?;
        read.context(|| format!("reading how the compile on host {} ended", host.name))?;
        let ran: Ran = serde_json::from_str(&line).context(|| {
            format!(
                "reading how the compile on host {} ended from {line:?}",
                host.name
            )
        })?;
        let got = if ran.code == 0 {
            if ran.outputs.is_empty() {
                fail!(
                    "the compile on host {} passed and named no outputs",
                    host.name
                );
            }
            bring_back(&mut stdout, args, &ran)?
        } else {
            0
        };
        Ok((ran, got))
    })();
    let status = child
        .wait()
        .context(|| format!("waiting for the compile on host {}", host.name))?;
    let said = said
        .join()
        .expect("the stderr reader does not panic")
        .unwrap_or_else(|error| format!("[reading it failed: {error}]"));
    let (ran, got_bytes) = match outcome {
        Ok(outcome) if status.success() => outcome,
        Ok(_) => fail!(
            "the compile on host {} ended {status}: {}",
            host.name,
            said.trim()
        ),
        Err(error) => fail!("{} ({status}: {})", error.text(), said.trim()),
    };
    Ok(Sent {
        ran,
        sent_bytes,
        got_bytes,
        took: began.elapsed(),
    })
}

/// Asks <host> which of <haves> its mirror of <sender> lacks, by index.
fn ask_lacking(
    ssh: &crate::host::Ssh,
    host: &Host,
    sender: &str,
    haves: &[Have],
) -> Result<Vec<usize>> {
    let words = [
        "builds".to_string(),
        super::compile_mirror::COMMAND.to_string(),
        "lacks".to_string(),
        sender.to_string(),
    ];
    let mut child = crate::host::command_at(
        ssh,
        host,
        &on_host(host, &words),
        crate::host::Terminal::None,
    )?
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .context(|| format!("asking host {} for the compile's files", host.name))?;
    let list = serde_json::to_vec(haves).expect("files serialize");
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let writer = std::thread::spawn(move || stdin.write_all(&list));
    let output = child
        .wait_with_output()
        .context(|| format!("asking host {} for the compile's files", host.name))?;
    let wrote = writer.join().expect("the writer does not panic");
    if !output.status.success() {
        fail!(
            "host {} did not say which of the compile's files it lacks ({}): {}",
            host.name,
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    wrote.context(|| format!("sending host {} the compile's files", host.name))?;
    serde_json::from_slice(&output.stdout).context(|| {
        format!(
            "reading which files host {} lacks from {:?}",
            host.name,
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

/// The folders whose files a compile in <folder> reads on this Mac: the
/// home, the builds root, and <folder> when it is in neither.
fn prefixes(places: &Places, folder: &Path) -> Vec<String> {
    let mut prefixes = vec![places.home.clone(), places.root.clone()];
    if !prefixes.iter().any(|prefix| folder.starts_with(prefix)) {
        prefixes.push(folder.to_path_buf());
    }
    prefixes
        .into_iter()
        .map(|prefix| prefix.display().to_string())
        .collect()
}

/// This Mac's folder of Rust toolchains.
fn rustup_toolchains(places: &Places) -> PathBuf {
    std::env::var_os("RUSTUP_HOME")
        .filter(|home| !home.is_empty())
        .map_or_else(|| places.home.join(".rustup"), PathBuf::from)
        .join("toolchains")
}

/// Unpacks the outputs of the compile of <args>, which <ran> names, from the
/// tar archive on <from> into a folder of their own in the compile's output
/// folder, and renames each into place, so that cargo never reads one half
/// written. Returns the bytes of the outputs.
fn bring_back(from: &mut impl Read, args: &[OsString], ran: &Ran) -> Result<u64> {
    let out_dir = super::out_dir(args)
        .ok_or_else(|| crate::fail::Fail::Message("the compile names no output folder".into()))?;
    let staging = out_dir.join(format!(
        ".from-host-{}-{}",
        std::process::id(),
        crate::job_claim::now_nanos()
    ));
    std::fs::create_dir_all(&staging).context(|| format!("creating {}", staging.display()))?;
    let placed = (|| -> Result<u64> {
        let mut tar = Command::new("tar")
            .args(["-xf", "-", "-C"])
            .arg(&staging)
            .stdin(Stdio::piped())
            .spawn()
            .context(|| "running tar".to_string())?;
        let copied = std::io::copy(from, tar.stdin.as_mut().expect("stdin was piped"));
        drop(tar.stdin.take());
        let status = tar.wait().context(|| "waiting for tar".to_string())?;
        copied.context(|| "receiving the compile's outputs".to_string())?;
        if !status.success() {
            fail!("unpacking the compile's outputs failed ({status})");
        }
        let mut bytes = 0;
        for name in &ran.outputs {
            let path = staging.join(name);
            bytes += std::fs::metadata(&path)
                .context(|| format!("reading {}", path.display()))?
                .len();
        }
        for name in &ran.outputs {
            let (path, target) = (staging.join(name), out_dir.join(name));
            std::fs::rename(&path, &target)
                .context(|| format!("moving {} to {}", path.display(), target.display()))?;
        }
        Ok(bytes)
    })();
    let removed =
        std::fs::remove_dir_all(&staging).context(|| format!("removing {}", staging.display()));
    let bytes = placed?;
    removed?;
    Ok(bytes)
}

#[cfg(test)]
#[path = "remote_compile_tests.rs"]
mod tests;
