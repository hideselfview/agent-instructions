//! `builds-rustc`: the compiler wrapper `builds cargo` gives cargo
//! (`cargo_env`). builds-rustc runs sccache with rustc's arguments, adding
//! `--remap-path-prefix=<folder>=.` for the folder cargo runs rustc in, and
//! for a crate whose build script wrote files into its OUT_DIR
//! `--remap-path-prefix=<OUT_DIR>=/OUT_DIR` after it. It sets
//! `SCCACHE_BASEDIRS` to that folder, the checkout `builds cargo` builds, the
//! cargo home and the home folder for the compile.
//!
//! cargo runs rustc for a workspace crate in the checkout's top folder, so
//! the paths rustc records in what it writes (debug information's source
//! paths and compile folder, `file!()`) name the checkout. With the remap the
//! same crate built in two checkouts writes the same bytes, which lets a file
//! system share their blocks and lets the bytes of every crate above it match
//! too. A build script's OUT_DIR is inside the checkout's target, and a crate
//! that includes a file its build script wrote there, as serde and thiserror
//! include `private.rs`, records that path; the later OUT_DIR remap wins over
//! the folder's for those paths, so they read `/OUT_DIR/...` wherever they
//! were built.
//!
//! The added arguments and rustc's own (`--out-dir`, the source path, `-L`)
//! name the checkout, and sccache hashes its arguments. `SCCACHE_BASEDIRS`
//! has sccache strip the folder, the checkout, the cargo home and the home
//! folder (the Macs' home folders have different names), from the arguments,
//! the working folder and the `CARGO_*` and `env!` variables before it hashes
//! them, so a crate built in one checkout hits the cache in every other. A
//! dependency compiles in its source folder in the cargo home, so only the
//! checkout strips its OUT_DIR remap, which names the checkout's target. The remap cannot rewrite a
//! path a crate compiles in as text, such as `env!("CARGO_MANIFEST_DIR")` or
//! `env!("OUT_DIR")`, so `SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS` has sccache
//! hash `CARGO_MANIFEST_DIR`, `CARGO_MANIFEST_PATH` and `OUT_DIR` with the
//! folder left in: a crate that reads them gets only its own checkout's
//! compile. Most crates that read `OUT_DIR` only include a file from there,
//! which leaves no path in the output, but sccache cannot tell those from a
//! crate that keeps the path as a string, so they too compile once in each
//! checkout.
//!
//!
//! sccache writes a cache hit by decompressing it, and rustc writes a file
//! new, so each file takes its own blocks even when another file has the same
//! bytes. The wrapper therefore runs sccache as a child, and when the compile
//! succeeds it replaces each output file of the compile with a clone of the
//! file in a content store (`clone_store`), or puts a clone of the output in
//! the store when the store has no file with those bytes. Outputs with the
//! same bytes, in any checkout or commit on the host, then share their disk
//! blocks. The wrapper exits with sccache's exit code, and after a failed
//! compile it changes no file. It finds the outputs from rustc's arguments:
//! the files in `--out-dir` whose names start with the crate name and
//! `-C extra-filename`.
//!
//! Before it runs sccache, the wrapper takes a lock for the crate it compiles
//! (`compile_lock`), so a second checkout that compiles the same crate at the
//! same time waits for the first and then gets its compile.
//!
//! Once it holds the lock, the wrapper looks the compile up in the hit store
//! (`compile_hits`). A compile that a checkout on the host made before comes
//! from there: the wrapper clones its outputs into place, writes its dep-info
//! file, prints what it printed and exits, with no sccache, rustc or token.
//! sccache writes each of its cache hits in full, and a clone writes no data.
//! A compile the store answers but has no record of runs with its output
//! passed on and kept, and the wrapper records it after sharing its outputs
//! through the clone store, whether it ran here or on another Mac
//! (compile_place.rs), whose outputs come back to the same paths.
//!
//! A wrapper that runs the compile takes the crate's core token from the
//! token pool of the host (`token_request`), as a request of the job
//! `BUILDS_TOKENS` names, waits until the pool grants it, and gives it back
//! when the compile ends. rustc runs on that token, and takes the
//! extra tokens of its code generation threads from a FIFO of the wrapper's,
//! which the wrapper joins to the pool as a part of the job
//! (token_pool_job.rs `Joined::join_part`) and gives rustc as its jobserver
//! (`MAKEFLAGS` and `CARGO_MAKEFLAGS`) in place of the one cargo gave it. The
//! pool counts every token it handed through that FIFO as free again when
//! the wrapper's connection closes, so a rustc that is killed while it holds
//! some loses none. A call that compiles
//! no crate, such as cargo's `rustc -vV`, takes no token (`compiles`). With
//! no `BUILDS_TOKENS`, or no pool socket beside the job's FIFO, the wrapper
//! runs the compile with no token.
//!
//! `~/.local/bin/builds-rustc` is a symlink to builds (`builds install`,
//! `builds host setup`), and builds runs as the wrapper when started by that
//! name.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub mod clone_store;
pub mod compile_hits;
pub mod compile_lock;
pub mod compile_mirror;
pub mod compile_place;
pub mod compile_record;
pub mod dep_info;
pub mod remote_compile;
pub mod roots;

use crate::fail;
use crate::fail::{Context, Result};

/// The name builds runs as the compiler wrapper under.
pub const NAME: &str = "builds-rustc";

/// The compiler cache the wrapper runs, found on PATH.
const SCCACHE: &str = "sccache";

/// The path an OUT_DIR becomes in what rustc writes.
const REMAPPED: &str = "/OUT_DIR";

/// The `RUSTC_WRAPPER` that `builds cargo` gives cargo when the caller's,
/// <caller>, is unset or sccache itself: this wrapper. None leaves the
/// caller's own wrapper in place, such as bae's clippy wrapper, which runs
/// this wrapper itself where it would run sccache. cargo reads the variable
/// before its config files, so the wrapper also replaces a repo's
/// `build.rustc-wrapper = "sccache"`.
pub fn cargo_env(caller: Option<&OsStr>, home: &Path) -> Option<PathBuf> {
    match caller {
        None => Some(crate::links::path(home, NAME)),
        Some(caller) if caller == OsStr::new(SCCACHE) => Some(crate::links::path(home, NAME)),
        Some(_) => None,
    }
}

/// The argument to add to rustc's for a crate whose OUT_DIR is <out_dir>
/// (None when it has no build script): the remap of that folder, when the
/// build script wrote anything there.
pub fn added_arg(out_dir: Option<&Path>) -> Result<Option<OsString>> {
    let Some(out_dir) = out_dir else {
        return Ok(None);
    };
    let mut entries =
        std::fs::read_dir(out_dir).context(|| format!("reading {}", out_dir.display()))?;
    if entries.next().is_none() {
        return Ok(None);
    }
    let mut remap = OsString::from("--remap-path-prefix=");
    remap.push(out_dir);
    remap.push("=");
    remap.push(REMAPPED);
    Ok(Some(remap))
}

/// The argument that has rustc write the folder <folder>, where cargo runs
/// it, as `.`.
pub fn folder_arg(folder: &Path) -> OsString {
    let mut remap = OsString::from("--remap-path-prefix=");
    remap.push(folder);
    remap.push("=.");
    remap
}

/// The variable that tells sccache which folder to strip before it hashes a
/// compile.
const BASEDIRS: &str = "SCCACHE_BASEDIRS";

/// The variable that names the variables sccache hashes with the folder
/// left in: a crate that compiles in `env!("CARGO_MANIFEST_DIR")` or
/// `env!("OUT_DIR")` holds its checkout's path, so it must not come from
/// another checkout's compile.
const VERBATIM: &str = "SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS";

/// The folders sccache strips from a compile's paths before it hashes them:
/// the folder and the checkout of <roots>, then <homes>: the cargo home and
/// the home folder, which hold the registry sources of the crates the
/// checkout depends on, the rustup toolchain's compiler and builds' linker,
/// all of which a compile's arguments name. A dependency's OUT_DIR remap
/// names the checkout's target, so without the checkout each checkout hashes
/// its own key for every crate whose build script writes there. The Macs'
/// home folders have different names, so without them each Mac hashes its
/// own key and the shared compile cache (shared_cache.rs) never hits across
/// them. sccache strips the longest folder that a path starts with. The
/// folders are joined with `:`, as sccache reads them.
fn basedirs(roots: &roots::Roots, homes: &[PathBuf]) -> OsString {
    let mut dirs = roots.folder().as_os_str().to_os_string();
    for dir in roots
        .checkout()
        .into_iter()
        .chain(homes.iter().map(PathBuf::as_path))
    {
        dirs.push(":");
        dirs.push(dir);
    }
    dirs
}

/// What the wrapper reads of its process once, at its top (`run`), and
/// passes to what it calls: the host's places and the process's variables.
pub struct Process {
    pub places: crate::places::Places,
    pub variables: Vec<(OsString, OsString)>,
}

impl Process {
    /// The value of the variable <name>, None when it is unset.
    pub fn var(&self, name: &str) -> Option<OsString> {
        self.variables
            .iter()
            .find(|(set, _)| set == name)
            .map(|(_, value)| value.clone())
    }

    /// The process's cargo home and home folder (`basedirs`).
    fn homes(&self) -> [PathBuf; 2] {
        [self.places.cargo_home.clone(), self.places.home.clone()]
    }
}

/// The folder rustc's arguments <args> write their outputs to (`--out-dir`),
/// None when they name none.
pub fn out_dir(args: &[OsString]) -> Option<PathBuf> {
    flag_value(args, "--out-dir").map(PathBuf::from)
}

/// The dep-info that a compile of rustc's arguments <args> writes: `<crate
/// name><extra filename>.d` in its `--out-dir`. None when <args> name no
/// output folder or crate.
pub fn dep_info(args: &[OsString]) -> Option<PathBuf> {
    let name = flag_value(args, "--crate-name")?;
    let extra = extra_filename(args);
    Some(out_dir(args)?.join(format!("{name}{extra}.d")))
}

/// Every value of rustc's flag <flag> in <args>, in order, each given as
/// `<flag> value` or `<flag>=value`.
pub fn flag_values(args: &[OsString], flag: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut words = args.iter().map(|arg| arg.to_string_lossy().into_owned());
    while let Some(word) = words.next() {
        if word == flag {
            found.extend(words.next());
        } else if let Some(value) = word.strip_prefix(&format!("{flag}=")) {
            found.push(value.to_string());
        }
    }
    found
}

/// The last value of rustc's flag <flag> in <args> (`flag_values`).
pub fn flag_value(args: &[OsString], flag: &str) -> Option<String> {
    flag_values(args, flag).pop()
}

/// Every value of rustc's one-letter flag <flag> in <args>, such as `-C`,
/// in order, each given as `<flag> value` or `<flag>value`.
pub fn short_flag_values(args: &[OsString], flag: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut words = args.iter().map(|arg| arg.to_string_lossy().into_owned());
    while let Some(word) = words.next() {
        if word == flag {
            found.extend(words.next());
        } else if let Some(value) = word.strip_prefix(flag) {
            found.push(value.to_string());
        }
    }
    found
}

/// Every code generation setting in <args>, in order, each given as
/// `-C setting` or `-Csetting`.
pub fn codegen_settings(args: &[OsString]) -> Vec<String> {
    short_flag_values(args, "-C")
}

/// The crate types that <args> name, each `--crate-type` split at its
/// commas.
pub fn crate_types(args: &[OsString]) -> Vec<String> {
    flag_values(args, "--crate-type")
        .iter()
        .flat_map(|kinds| kinds.split(',').map(str::to_string))
        .collect()
}

/// Whether <args> compile incrementally (`-C incremental=<folder>`).
pub fn incremental(args: &[OsString]) -> bool {
    codegen_settings(args)
        .iter()
        .any(|setting| setting.starts_with("incremental="))
}

/// The `-C extra-filename` of rustc's arguments <args>, empty when they set
/// none.
pub fn extra_filename(args: &[OsString]) -> String {
    codegen_settings(args)
        .iter()
        .rev()
        .find_map(|setting| setting.strip_prefix("extra-filename="))
        .unwrap_or_default()
        .to_string()
}

/// The files a compile of rustc's arguments <args> wrote in its `--out-dir`:
/// those named for its `--crate-name` and `-C extra-filename`, as `lib<name>
/// <extra>.rlib`, `<name><extra>` or `<name><extra>.d`. None when <args> name
/// no output folder or crate, as for `rustc -vV`. Fails when the folder does
/// not read.
pub fn outputs(args: &[OsString]) -> Result<Vec<PathBuf>> {
    let (Some(out_dir), Some(name)) = (out_dir(args), flag_value(args, "--crate-name")) else {
        return Ok(Vec::new());
    };
    let stem = format!("{name}{}", extra_filename(args));
    let mut found = Vec::new();
    for entry in std::fs::read_dir(&out_dir).context(|| format!("reading {}", out_dir.display()))? {
        let entry = entry.context(|| format!("reading {}", out_dir.display()))?;
        let file = entry.file_name().to_string_lossy().into_owned();
        if file == stem
            || file.starts_with(&format!("{stem}."))
            || file.starts_with(&format!("lib{stem}."))
        {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}

/// Runs <program>, sccache, with <args> (the compiler, then its arguments),
/// the remap of the folder of <roots>, the current folder, and <added>
/// (`added_arg`), with <roots> and <homes> as its base folders, and waits
/// for it. When it succeeds and <store>
/// is some, shares its outputs through the store (`clone_store::share`), and
/// when <recorded> is some, records the compile in the hit store with what it
/// printed (`compile_hits`). Returns its exit code.
///
/// A compile that holds a pool token gets <jobserver>, the FIFO of its part
/// of the job, as the jobserver of its extra threads.
fn compile(
    program: &OsStr,
    args: &[OsString],
    roots: &roots::Roots,
    added: Option<OsString>,
    homes: &[PathBuf],
    (store, jobserver): (Option<&Path>, Option<&Path>),
    recorded: Option<&compile_hits::Compile>,
) -> Result<u8> {
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .arg(folder_arg(roots.folder()))
        .args(added)
        .env(BASEDIRS, basedirs(roots, homes))
        .env(VERBATIM, compile_hits::VERBATIM.join(","));
    if let Some(fifo) = jobserver {
        command.envs(crate::token_pool_job::jobserver_variables_of(fifo));
    }
    let ran = match recorded {
        Some(_) => compile_hits::run_printing(&mut command)
            .map(|(status, printed)| (status, Some(printed))),
        None => command.status().map(|status| (status, None)),
    };
    let (status, printed) = match ran {
        Ok(ran) => ran,
        Err(error) => fail!("running {}: {error}", program.to_string_lossy()),
    };
    if status.success() {
        if let Some(store) = store {
            clone_store::share(store, &outputs(args)?);
        }
        if let (Some(compile), Some(printed)) = (recorded, printed) {
            compile.record(&printed);
        }
        return Ok(0);
    }
    Ok(crate::fail::exit_code(status) as u8)
}

/// The folders on the build volume that the wrapper writes.
struct Volume {
    /// The clone store (`clone_store`).
    store: PathBuf,
    /// The compile locks (`compile_lock`).
    locks: PathBuf,
    /// The compiles' records (`compile_record`).
    records: PathBuf,
    /// The hit store (`compile_hits`).
    hits: PathBuf,
}

/// The folders on the build volume of <places> that the wrapper writes, when
/// the volume has its caches.
fn volume(places: &crate::places::Places) -> Option<Volume> {
    places.caches().is_dir().then(|| Volume {
        store: clone_store::root(places),
        locks: compile_lock::root(places),
        records: compile_record::root(places),
        hits: compile_hits::root(places),
    })
}

/// Whether <args> compile a crate, which takes a core token: rustc's call
/// names the crate and the folder it writes to, and the calls cargo makes to
/// learn the compiler's version and target (`-vV`, `--print`) name no such
/// folder.
fn compiles(args: &[OsString]) -> bool {
    let has = |flag: &str| {
        args.iter().any(|arg| {
            let arg = arg.to_string_lossy();
            arg == flag || arg.starts_with(&format!("{flag}="))
        })
    };
    has("--crate-name") && has("--out-dir")
}

/// `compile`, with the caches of the build volume <volume> when it has them.
/// The compile holds the lock of its key while it runs, when it has a key
/// (`compile_lock::key`). Once it holds the lock, a compile that the hit
/// store has a record of takes the record's
/// outputs and prints what the compile printed (`compile_hits`), with no
/// sccache, rustc or token. Any other compile takes a core token of the job
/// <fifo> when it is of a crate, so that a compile that waits for another's
/// lock holds no token, and a compile that the hit store can answer is
/// recorded there, whether it ran here or came back from another host. The
/// token is this host's (`token_request`), or the compile runs on another
/// host where it would finish first (compile_place.rs). The hit store is
/// read before the compile is placed, so a compile it answers never goes;
/// sccache answers nothing without running rustc for the dep-info, so its
/// hits cannot be read before the placement. A crate's compile that passes
/// adds its record under <records> (compile_record.rs). <process> gives
/// the variables and places of the wrapper's process.
fn compile_locked(
    program: &OsStr,
    args: &[OsString],
    folder: &Path,
    added: Option<OsString>,
    volume: Option<&Volume>,
    process: &Process,
    fifo: Option<&Path>,
) -> Result<u8> {
    let manifest = process.var("CARGO_MANIFEST_DIR").map(PathBuf::from);
    let checkout = process.var(roots::VARIABLE).map(PathBuf::from);
    let roots = roots::Roots::of(folder, checkout.as_deref());
    let keyed = volume.and_then(|volume| {
        compile_lock::key(args, &roots, manifest.as_deref()).map(|key| (volume, key))
    });
    let _lock = keyed
        .as_ref()
        .and_then(|(volume, key)| compile_lock::take(&volume.locks, &key.text));
    let recorded = keyed.as_ref().and_then(|(volume, key)| {
        let variables = process.variables.clone();
        compile_hits::Compile::of(&volume.hits, args, &roots, added.as_deref(), key, variables)
    });
    let store = volume.map(|volume| volume.store.as_path());
    let records = volume.map(|volume| volume.records.as_path());
    if let Some(printed) = recorded.as_ref().and_then(compile_hits::Compile::place) {
        printed.print();
        return Ok(0);
    }
    let crate_key = compiles(args)
        .then(|| compile_record::Key::of(args, &|name| process.var(name)))
        .flatten();
    let token = match fifo.filter(|_| compiles(args)) {
        Some(fifo) => match compile_place::take_or_send(
            args,
            folder,
            fifo,
            (crate_key.as_ref(), records),
            store,
            process,
        )? {
            compile_place::Took::Here(Some(held)) => {
                let part = crate::token_pool_job::Joined::join_part(fifo)?;
                Some((held, part))
            }
            compile_place::Took::Here(None) => None,
            compile_place::Took::Sent(printed) => {
                came_back(recorded.as_ref(), &printed);
                return Ok(0);
            }
        },
        None => None,
    };
    let began = std::time::Instant::now();
    let code = compile(
        program,
        args,
        &roots,
        added,
        &process.homes(),
        (
            store,
            token
                .as_ref()
                .and_then(|(_, part)| part.as_ref())
                .map(crate::token_pool_job::Joined::fifo),
        ),
        recorded.as_ref(),
    )?;
    if let (0, Some(key), Some(records)) = (code, &crate_key, records) {
        record_here(records, key, began.elapsed(), args);
    }
    Ok(code)
}

/// Records in the hit store the compile <recorded>, when it is one the store
/// answers, which ran on another Mac and printed <printed> there, and whose
/// outputs came back into its `--out-dir`: the next checkout on this Mac that
/// makes the same compile then takes it from the store, with no send.
fn came_back(recorded: Option<&compile_hits::Compile>, printed: &compile_hits::Printed) {
    if let Some(compile) = recorded {
        compile.record(printed);
    }
}

/// Adds the record of a compile of <key> on this host, which took <took>
/// and wrote the outputs of <args>, under <records>; a failure says why on
/// stderr and leaves the compile as it passed.
fn record_here(
    records: &Path,
    key: &compile_record::Key,
    took: std::time::Duration,
    args: &[OsString],
) {
    let out_bytes = outputs(args).and_then(|outputs| {
        outputs
            .iter()
            .map(|output| std::fs::metadata(output).map(|meta| meta.len()))
            .sum::<std::io::Result<u64>>()
            .context(|| "reading the compile's outputs".to_string())
    });
    let added = match out_bytes {
        Ok(out_bytes) => compile_record::add(
            records,
            key,
            &compile_record::Compile {
                at_ms: crate::token_pool_job::now_ms(),
                host: crate::host::LOCAL.to_string(),
                ms: took.as_millis() as u64,
                out_bytes,
                sent_bytes: None,
            },
        ),
        Err(error) => Err(error),
    };
    if let Err(error) = added {
        crate::output::note(format!(
            "builds-rustc: recording the compile of {}: {}",
            key.text(),
            error.text()
        ));
    }
}

/// Deletes the compile locks that no compile took for a day (prune.rs).
pub fn prune_locks(tool: &crate::tool::Tool, run: crate::prune::Run) {
    crate::prune::prune_lock_files(
        tool,
        run,
        &compile_lock::root(&tool.places),
        "compile lock files, not taken for a day",
    );
}

/// Runs sccache with <args> (the compiler, then its arguments), the remap of
/// the current folder and what `added_arg` adds for the OUT_DIR in this
/// process's environment, with the current folder as sccache's base folder,
/// holding the compile's lock (`compile_lock`). When it succeeds, shares the
/// outputs through the clone store. Returns sccache's exit code, and fails
/// only when it cannot start sccache.
pub fn run(args: &[OsString]) -> Result<std::process::ExitCode> {
    let process = Process {
        places: crate::places::Places::from_env()?,
        variables: std::env::vars_os().collect(),
    };
    let folder = std::env::current_dir().context(|| "reading the current folder".to_string())?;
    let out_dir = process.var("OUT_DIR").map(PathBuf::from);
    let added = added_arg(out_dir.as_deref())?;
    crate::output::finish();
    let volume = volume(&process.places);
    let fifo = crate::token_request::job_fifo(&|name| process.var(name));
    let code = compile_locked(
        OsStr::new(SCCACHE),
        args,
        &folder,
        added,
        volume.as_ref(),
        &process,
        fifo.as_deref(),
    )?;
    crate::output::finish();
    Ok(std::process::ExitCode::from(code))
}

#[cfg(test)]
mod tests {
    use super::compile_lock::key;
    use super::*;
    use crate::capped_store;
    use crate::testing::Scratch;

    #[test]
    fn sccache_strips_the_folder_the_checkout_and_the_home_folders() {
        let homes = [PathBuf::from("/Users/a/.cargo"), PathBuf::from("/Users/a")];
        assert_eq!(
            basedirs(
                &roots::Roots::of(
                    Path::new("/Users/a/.cargo/registry/src/x-1.0"),
                    Some(Path::new("/v/co"))
                ),
                &homes
            ),
            OsString::from("/Users/a/.cargo/registry/src/x-1.0:/v/co:/Users/a/.cargo:/Users/a")
        );
        assert_eq!(
            basedirs(&roots::Roots::of(Path::new("/v/co"), None), &[]),
            OsString::from("/v/co")
        );
    }

    #[test]
    fn only_an_out_dir_with_files_gets_the_remap() {
        let scratch = Scratch::new("rustc-wrapper-remap");
        let out = scratch.dir.join("target/debug/build/serde/0d7b/out");
        std::fs::create_dir_all(&out).unwrap();
        assert_eq!(added_arg(None).unwrap(), None);
        assert_eq!(added_arg(Some(&out)).unwrap(), None, "an empty OUT_DIR");
        std::fs::write(out.join("private.rs"), "").unwrap();
        assert_eq!(
            added_arg(Some(&out)).unwrap(),
            Some(OsString::from(format!(
                "--remap-path-prefix={}=/OUT_DIR",
                out.display()
            )))
        );
        assert!(added_arg(Some(&scratch.dir.join("gone"))).is_err());
    }

    #[test]
    fn the_folder_cargo_runs_rustc_in_becomes_dot() {
        assert_eq!(
            folder_arg(Path::new("/Users/someone/dev/bae-worktrees/side-3")),
            OsString::from("--remap-path-prefix=/Users/someone/dev/bae-worktrees/side-3=.")
        );
    }

    #[test]
    fn the_wrapper_replaces_only_an_unset_wrapper_or_sccache() {
        let home = Path::new("/Users/someone");
        let wrapper = PathBuf::from("/Users/someone/.local/bin/builds-rustc");
        assert_eq!(cargo_env(None, home), Some(wrapper.clone()));
        assert_eq!(cargo_env(Some(OsStr::new("sccache")), home), Some(wrapper));
        assert_eq!(
            cargo_env(
                Some(OsStr::new("/d/bae/scripts/clippy-rustc-wrapper.sh")),
                home
            ),
            None
        );
        assert_eq!(cargo_env(Some(OsStr::new("")), home), None);
    }

    /// A stand-in for sccache: writes a 100000-byte `libx-abc.rlib` of zeros
    /// in the `--out-dir` it is given, with the modification time 2001-09-09,
    /// then exits with the code after `--exit`.
    fn fake_sccache(scratch: &Scratch) -> PathBuf {
        let script = scratch.dir.join("sccache");
        std::fs::write(
            &script,
            "#!/bin/sh\ncode=0\nwhile [ $# -gt 0 ]; do\n\
             case \"$1\" in --out-dir) out=$2;; --exit) code=$2;; esac\n\
             shift\ndone\n\
             head -c 100000 /dev/zero > \"$out/libx-abc.rlib\"\n\
             touch -t 200109090000 \"$out/libx-abc.rlib\"\n\
             exit $code\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        script
    }

    fn rustc_args(out: &Path, exit: &str) -> Vec<OsString> {
        ["rustc", "--crate-name", "x", "--out-dir"]
            .iter()
            .map(OsString::from)
            .chain([
                out.as_os_str().to_owned(),
                "-C".into(),
                "extra-filename=-abc".into(),
                "--exit".into(),
                exit.into(),
            ])
            .collect()
    }

    #[test]
    fn a_compile_names_its_outputs_by_crate_and_extra_filename() {
        let scratch = Scratch::new("rustc-wrapper-outputs");
        let out = scratch.dir.join("deps");
        std::fs::create_dir_all(&out).unwrap();
        for name in [
            "libx-abc.rlib",
            "libx-abc.rmeta",
            "x-abc.d",
            "libx-def.rlib",
            "libxy-abc.rlib",
        ] {
            std::fs::write(out.join(name), "").unwrap();
        }
        let args = rustc_args(&out, "0");
        assert_eq!(
            outputs(&args).unwrap(),
            vec![
                out.join("libx-abc.rlib"),
                out.join("libx-abc.rmeta"),
                out.join("x-abc.d")
            ]
        );
        assert!(outputs(&["rustc".into(), "-vV".into()]).unwrap().is_empty());
        std::fs::remove_dir_all(&out).unwrap();
        assert!(outputs(&args).is_err(), "an output folder that is gone");
    }

    /// The caches of a build volume in the folder of <scratch>.
    fn scratch_volume(scratch: &Scratch) -> Volume {
        Volume {
            store: scratch.dir.join("store"),
            locks: scratch.dir.join("locks"),
            records: scratch.dir.join("records"),
            hits: scratch.dir.join("hits"),
        }
    }

    fn stored(store: &Path) -> usize {
        capped_store::tops_in(store)
            .unwrap()
            .iter()
            .map(|(_, prefix)| capped_store::entries_in(prefix).unwrap().len())
            .sum()
    }

    #[test]
    fn a_successful_compile_shares_its_output_and_a_failed_one_changes_nothing() {
        use std::os::unix::fs::MetadataExt;
        let scratch = Scratch::new("rustc-wrapper-compile");
        let program = fake_sccache(&scratch);
        let store = scratch.dir.join("store");
        let folder = scratch.dir.join("checkout");
        let (one, two, three) = (
            scratch.dir.join("one"),
            scratch.dir.join("two"),
            scratch.dir.join("three"),
        );
        for dir in [&folder, &one, &two, &three] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let run = |out: &Path, exit: &str| {
            compile(
                program.as_os_str(),
                &rustc_args(out, exit),
                &roots::Roots::of(&folder, None),
                None,
                &[],
                (Some(&store), None),
                None,
            )
            .unwrap()
        };
        let rlib = |out: &Path| out.join("libx-abc.rlib");

        assert_eq!(run(&three, "3"), 3, "the exit code is sccache's");
        assert!(
            !store.exists() || stored(&store) == 0,
            "a failed compile stores nothing"
        );
        assert_eq!(std::fs::metadata(rlib(&three)).unwrap().len(), 100_000);

        assert_eq!(run(&one, "0"), 0);
        assert_eq!(stored(&store), 1);
        let written = std::fs::metadata(rlib(&one)).unwrap().mtime();

        assert_eq!(run(&two, "0"), 0);
        assert_eq!(stored(&store), 1, "the same bytes are stored once");
        let shared = std::fs::metadata(rlib(&two)).unwrap();
        assert_eq!(
            shared.mtime(),
            written,
            "the clone has the compile's file time"
        );
        assert_eq!(std::fs::read(rlib(&two)).unwrap(), vec![0u8; 100_000]);
        assert_eq!(
            std::fs::read_dir(&two).unwrap().count(),
            1,
            "no temporary file"
        );
    }

    /// A crate's compile that passes adds its record, with the bytes it
    /// wrote; one that fails adds none.
    #[test]
    fn a_crates_compile_that_passes_is_recorded() {
        let scratch = Scratch::new("rustc-wrapper-record");
        let program = fake_sccache(&scratch);
        let (folder, out, volume) = (
            scratch.dir.join("checkout"),
            scratch.dir.join("out"),
            scratch_volume(&scratch),
        );
        let records = &volume.records;
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let process = Process {
            places: scratch.places(),
            variables: Vec::new(),
        };
        let run = |exit: &str| {
            compile_locked(
                program.as_os_str(),
                &rustc_args(&out, exit),
                &folder,
                None,
                Some(&volume),
                &process,
                None,
            )
            .unwrap()
        };
        let key = compile_record::Key::of(&rustc_args(&out, "0"), &|_| None).unwrap();
        assert_eq!(run("1"), 1);
        assert!(compile_record::read(records, &key).unwrap().is_empty());
        assert_eq!(run("0"), 0);
        let recorded = compile_record::read(records, &key).unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].host, crate::host::LOCAL);
        assert_eq!(recorded[0].out_bytes, 100_000);
    }

    /// rustc's flags read in each of their forms, and a flag's value is no
    /// flag of its own.
    #[test]
    fn a_flag_reads_in_each_of_its_forms() {
        let args: Vec<OsString> = [
            "rustc",
            "--crate-type",
            "lib",
            "--crate-type=rlib,dylib",
            "-C",
            "opt-level=1",
            "-Cincremental=/t/inc",
            "--cfg",
            "-C",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        assert_eq!(crate_types(&args), ["lib", "rlib", "dylib"]);
        assert_eq!(flag_value(&args, "--crate-type").unwrap(), "rlib,dylib");
        assert_eq!(
            codegen_settings(&args),
            ["opt-level=1", "incremental=/t/inc"]
        );
        assert!(incremental(&args));
    }

    /// The dep-info of a compile is its crate's name and extra filename in
    /// its output folder.
    #[test]
    fn a_compiles_dep_info_is_in_its_output_folder() {
        let args = rustc_args(Path::new("/t/out"), "0");
        assert_eq!(out_dir(&args), Some(PathBuf::from("/t/out")));
        assert_eq!(dep_info(&args), Some(PathBuf::from("/t/out/x-abc.d")));
        assert_eq!(dep_info(&["rustc".into(), "-vV".into()]), None);
    }

    /// A stand-in for sccache that appends `ran` to the file after `--log`,
    /// writes `libx-abc.rmeta`, `libx-abc.rlib` and a dep-info file
    /// `x-abc.d` that names the files' folder in the `--out-dir` it is
    /// given, and prints a line on stderr.
    fn recording_sccache(scratch: &Scratch) -> PathBuf {
        let script = scratch.dir.join("recording-sccache");
        std::fs::write(
            &script,
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n\
             case \"$1\" in --out-dir) out=$2;; --log) log=$2;; esac\n\
             shift\ndone\n\
             echo ran >> \"$log\"\n\
             printf m > \"$out/libx-abc.rmeta\"\nprintf r > \"$out/libx-abc.rlib\"\n\
             printf '%s/x-abc.d: src/lib.rs\\n\\nsrc/lib.rs:\\n' \"$out\" > \"$out/x-abc.d\"\n\
             echo \"warning: in $out\" >&2\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        script
    }

    #[test]
    fn a_compile_another_checkout_made_comes_from_the_hit_store_without_sccache() {
        let scratch = Scratch::new("rustc-wrapper-hits");
        let program = recording_sccache(&scratch);
        let toolchain = scratch.dir.join("toolchain");
        std::fs::create_dir_all(toolchain.join("bin")).unwrap();
        std::fs::create_dir_all(toolchain.join("lib")).unwrap();
        std::fs::write(toolchain.join("bin/rustc"), "").unwrap();
        std::fs::write(toolchain.join("lib/librustc_driver-1.dylib"), "").unwrap();
        let volume = scratch_volume(&scratch);
        let log = scratch.dir.join("log");
        let compile_in = |name: &str| {
            let folder = scratch.dir.join(name);
            let out = folder.join("target/debug/deps");
            std::fs::create_dir_all(&out).unwrap();
            std::fs::create_dir_all(folder.join("src")).unwrap();
            std::fs::write(folder.join("src/lib.rs"), "pub fn f() {}").unwrap();
            let args: Vec<OsString> = [
                toolchain.join("bin/rustc").to_str().unwrap(),
                "--crate-name",
                "x",
                "--crate-type",
                "lib",
                "--emit=dep-info,metadata,link",
                "-C",
                "extra-filename=-abc",
                "--out-dir",
                out.to_str().unwrap(),
                "--log",
                log.to_str().unwrap(),
            ]
            .iter()
            .map(OsString::from)
            .collect();
            let process = Process {
                places: scratch.places(),
                variables: vec![("CARGO_MANIFEST_DIR".into(), folder.clone().into())],
            };
            let code = compile_locked(
                program.as_os_str(),
                &args,
                &folder,
                None,
                Some(&volume),
                &process,
                None,
            )
            .unwrap();
            (code, out)
        };
        let ran = || std::fs::read_to_string(&log).unwrap().lines().count();

        let (code, _) = compile_in("one");
        assert_eq!((code, ran()), (0, 1));
        let (code, out) = compile_in("two");
        assert_eq!((code, ran()), (0, 1), "sccache did not run again");
        assert_eq!(std::fs::read(out.join("libx-abc.rlib")).unwrap(), b"r");
        assert_eq!(std::fs::read(out.join("libx-abc.rmeta")).unwrap(), b"m");
        assert_eq!(
            std::fs::read_to_string(out.join("x-abc.d")).unwrap(),
            format!("{}/x-abc.d: src/lib.rs\n\nsrc/lib.rs:\n", out.display())
        );
    }

    /// A compile whose outputs came back from another Mac enters the hit
    /// store, so the next checkout here takes it from there, with no
    /// sccache.
    #[test]
    fn a_compile_that_came_back_from_another_mac_answers_the_next_checkout() {
        let scratch = Scratch::new("rustc-wrapper-came-back");
        let program = recording_sccache(&scratch);
        let toolchain = scratch.dir.join("toolchain");
        std::fs::create_dir_all(toolchain.join("bin")).unwrap();
        std::fs::create_dir_all(toolchain.join("lib")).unwrap();
        std::fs::write(toolchain.join("bin/rustc"), "").unwrap();
        std::fs::write(toolchain.join("lib/librustc_driver-1.dylib"), "").unwrap();
        let volume = scratch_volume(&scratch);
        let log = scratch.dir.join("log");
        std::fs::write(&log, "").unwrap();
        let checkout = |name: &str| {
            let folder = scratch.dir.join(name);
            let out = folder.join("target/debug/deps");
            std::fs::create_dir_all(&out).unwrap();
            std::fs::create_dir_all(folder.join("src")).unwrap();
            std::fs::write(folder.join("src/lib.rs"), "pub fn f() {}").unwrap();
            let args: Vec<OsString> = [
                toolchain.join("bin/rustc").to_str().unwrap(),
                "--crate-name",
                "x",
                "--crate-type",
                "lib",
                "--emit=dep-info,metadata,link",
                "-C",
                "extra-filename=-abc",
                "--out-dir",
                out.to_str().unwrap(),
                "--log",
                log.to_str().unwrap(),
            ]
            .iter()
            .map(OsString::from)
            .collect();
            let process = Process {
                places: scratch.places(),
                variables: vec![("CARGO_MANIFEST_DIR".into(), folder.clone().into())],
            };
            (folder, out, args, process)
        };

        let (folder, out, args, process) = checkout("one");
        let roots = roots::Roots::of(&folder, None);
        let lock = key(&args, &roots, Some(&folder)).unwrap();
        let recorded =
            compile_hits::Compile::of(&volume.hits, &args, &roots, None, &lock, process.variables)
                .unwrap();
        // The outputs as the other Mac's compile sent them back.
        std::fs::write(out.join("libx-abc.rmeta"), "m").unwrap();
        std::fs::write(out.join("libx-abc.rlib"), "r").unwrap();
        std::fs::write(
            out.join("x-abc.d"),
            format!("{}/x-abc.d: src/lib.rs\n\nsrc/lib.rs:\n", out.display()),
        )
        .unwrap();
        came_back(
            Some(&recorded),
            &compile_hits::Printed {
                stdout: Vec::new(),
                stderr: b"warning: there\n".to_vec(),
            },
        );

        let (folder, out, args, process) = checkout("two");
        let code = compile_locked(
            program.as_os_str(),
            &args,
            &folder,
            None,
            Some(&volume),
            &process,
            None,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "",
            "sccache did not run"
        );
        assert_eq!(std::fs::read(out.join("libx-abc.rlib")).unwrap(), b"r");
        assert_eq!(std::fs::read(out.join("libx-abc.rmeta")).unwrap(), b"m");
    }

    /// A stand-in for sccache that appends `start <name>` to the file after
    /// `--log`, sleeps a second, and appends `end <name>`, `<name>` being
    /// the word after `--crate-name`.
    fn slow_sccache(scratch: &Scratch) -> PathBuf {
        let script = scratch.dir.join("slow-sccache");
        std::fs::write(
            &script,
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n\
             case \"$1\" in --log) log=$2;; --crate-name) name=$2;; esac\n\
             shift\ndone\n\
             echo \"start $name\" >> \"$log\"\nsleep 1\necho \"end $name\" >> \"$log\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        script
    }

    /// The lines the stand-in logged when <runs> (crate name, crate type)
    /// ran at once through the wrapper with the locks in `locks`.
    fn logged(scratch: &Scratch, runs: &[(&str, &str)]) -> Vec<String> {
        logged_for_job(scratch, runs, None)
    }

    /// `logged`, for compiles of the job whose FIFO is <fifo>, whose crates
    /// take tokens of its pool.
    fn logged_for_job(
        scratch: &Scratch,
        runs: &[(&str, &str)],
        fifo: Option<&Path>,
    ) -> Vec<String> {
        let program = slow_sccache(scratch);
        let (folder, volume) = (scratch.dir.join("checkout"), scratch_volume(scratch));
        let out = scratch.dir.join("out");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        let process = Process {
            places: scratch.places(),
            variables: Vec::new(),
        };
        let log = scratch.dir.join("log");
        std::thread::scope(|scope| {
            for (name, kind) in runs {
                let (program, folder, volume, out, log, process) =
                    (&program, &folder, &volume, &out, &log, &process);
                scope.spawn(move || {
                    let args: Vec<OsString> = [
                        "rustc",
                        "--crate-name",
                        name,
                        "--crate-type",
                        kind,
                        "--out-dir",
                        &out.to_string_lossy(),
                        "--log",
                        &log.to_string_lossy(),
                    ]
                    .iter()
                    .map(OsString::from)
                    .collect();
                    compile_locked(
                        program.as_os_str(),
                        &args,
                        folder,
                        None,
                        Some(volume),
                        process,
                        fifo,
                    )
                    .unwrap();
                });
            }
        });
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn two_compiles_of_one_crate_at_once_run_one_after_the_other() {
        let scratch = Scratch::new("rustc-wrapper-lock-same");
        let lines = logged(&scratch, &[("x", "lib"), ("x", "lib")]);
        assert_eq!(lines, ["start x", "end x", "start x", "end x"]);
    }

    #[test]
    fn compiles_of_different_crates_run_at_once() {
        let scratch = Scratch::new("rustc-wrapper-lock-different");
        let lines = logged(&scratch, &[("x", "lib"), ("y", "lib")]);
        assert!(
            lines[0].starts_with("start") && lines[1].starts_with("start"),
            "both started before either ended: {lines:?}"
        );
    }

    /// With one token in the job's pool, the compiles of two crates run one
    /// after the other, and a call that compiles no crate takes no token.
    #[test]
    fn a_crates_compile_takes_a_token_of_the_pool_and_gives_it_back() {
        let scratch = Scratch::new("rustc-wrapper-token");
        let pool = crate::testing::TokenPool::start_at(crate::testing::test_dir("rw-token"), 1);
        let job = crate::token_pool_job::Joined::join(&pool.dir, 1_000, "a job").unwrap();
        let lines = logged_for_job(&scratch, &[("x", "lib"), ("y", "lib")], Some(job.fifo()));
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(
            lines[0].starts_with("start") && lines[1].starts_with("end"),
            "the second compile waited for the first one's token: {lines:?}"
        );
        assert!(!compiles(&["rustc".into(), "-vV".into()]));
        assert!(!compiles(&[
            "rustc".into(),
            "--crate-name".into(),
            "___".into(),
            "--print=cfg".into()
        ]));
    }

    /// A compile of a job with no pool socket beside its FIFO runs with no
    /// token, at once.
    #[test]
    fn a_compile_with_no_pool_runs_with_no_token() {
        let scratch = Scratch::new("rustc-wrapper-no-pool");
        let fifo = scratch.dir.join("jobs").join("1.0");
        let lines = logged_for_job(&scratch, &[("x", "lib"), ("y", "lib")], Some(&fifo));
        assert!(
            lines[0].starts_with("start") && lines[1].starts_with("start"),
            "both started before either ended: {lines:?}"
        );
    }

    #[test]
    fn a_compile_sccache_does_not_cache_takes_no_lock() {
        let scratch = Scratch::new("rustc-wrapper-lock-bin");
        let lines = logged(&scratch, &[("x", "bin"), ("x", "bin")]);
        assert!(
            lines[0].starts_with("start") && lines[1].starts_with("start"),
            "both started before either ended: {lines:?}"
        );
        let args = |words: &[&str]| -> Vec<OsString> { words.iter().map(OsString::from).collect() };
        let folder = &roots::Roots::of(Path::new("/f"), None);
        for kind in ["dylib", "cdylib", "proc-macro", "bin"] {
            assert_eq!(key(&args(&["--crate-type", kind]), folder, None), None);
        }
        assert_eq!(key(&args(&["--crate-name", "x"]), folder, None), None);
        assert_eq!(
            key(
                &args(&["--crate-type", "lib", "-C", "incremental=/t/inc"]),
                folder,
                None
            ),
            None
        );
        assert!(key(&args(&["--crate-type", "lib"]), folder, None).is_some());
    }

    #[test]
    fn a_dependencys_key_is_the_same_in_every_checkout() {
        let scratch = Scratch::new("rustc-wrapper-lock-dependency");
        let source = scratch.dir.join("registry/x-1.0");
        std::fs::create_dir_all(source.join("src")).unwrap();
        std::fs::write(source.join("src/lib.rs"), "").unwrap();
        let keyed = |checkout: &str| {
            let checkout = scratch.dir.join(checkout);
            let out = checkout.join("target/debug/build/x/1/out");
            let args: Vec<OsString> = ["--crate-type", "lib", "--out-dir", out.to_str().unwrap()]
                .iter()
                .map(OsString::from)
                .collect();
            key(
                &args,
                &roots::Roots::of(&source, Some(&checkout)),
                Some(&source),
            )
            .unwrap()
            .text
        };
        assert_eq!(keyed("one"), keyed("two"));
    }

    #[test]
    fn the_key_ignores_the_checkouts_path_and_follows_sources_and_externs() {
        let scratch = Scratch::new("rustc-wrapper-lock-key");
        let make = |name: &str, source: &str, dep: &str| -> (PathBuf, Vec<OsString>) {
            let folder = scratch.dir.join(name);
            std::fs::create_dir_all(folder.join("src")).unwrap();
            std::fs::create_dir_all(folder.join("target/debug")).unwrap();
            std::fs::write(folder.join("src/lib.rs"), source).unwrap();
            std::fs::write(folder.join("target/debug/junk"), name).unwrap();
            std::fs::write(folder.join("target/debug/libd.rlib"), dep).unwrap();
            let args = [
                "--crate-type".to_string(),
                "lib".to_string(),
                "--extern".to_string(),
                format!("d={}/target/debug/libd.rlib", folder.display()),
            ];
            (folder, args.iter().map(OsString::from).collect())
        };
        let keyed = |name: &str, source: &str, dep: &str| {
            let (folder, args) = make(name, source, dep);
            key(&args, &roots::Roots::of(&folder, None), Some(&folder))
                .unwrap()
                .text
        };
        let one = keyed("one", "a", "d1");
        assert_eq!(one, keyed("two", "a", "d1"), "the path is not in the key");
        assert_ne!(one, keyed("three", "b", "d1"), "a source changes it");
        assert_ne!(one, keyed("four", "a", "d2"), "an extern changes it");
    }
}
