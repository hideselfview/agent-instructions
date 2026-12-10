//! `builds-cc`: the wrapper of the C and C++ compilers that cargo's build
//! scripts start, so that each of their compiles takes a core token from the
//! host's token pool, as each crate's compile does (rustc_wrapper.rs).
//!
//! cargo runs build scripts itself, and the compiler wrapper wraps only
//! rustc, so a build script that compiles C or C++ (the cc crate, as in
//! libsqlite3-sys, ring and aws-lc-sys, and the cmake crate, which takes
//! its compilers from cc) would start its compilers under cargo's own `-j`
//! limit alone. `builds cargo` therefore gives cargo, for each target the
//! run builds (this host's, and each `--target`), the variables `CC_<target>`
//! and `CXX_<target>` (`cargo_env`), which the cc crate reads before every
//! other compiler variable. Each names a script in `FOLDER` that runs the
//! compiler the cc crate would otherwise have used through `builds-cc`
//! (`script`):
//!   - the compiler that the first of `CC_<target>`, `CC_<target with
//!     underscores>`, `HOST_CC` (for this host's target) or `TARGET_CC` (for
//!     another) and `CC` names that the caller set, as the cc crate takes it;
//!   - when the caller set none, the cc crate's own default: `cc` and `c++`
//!     for this host's target, `clang` and `clang++` for Apple's iOS, tvOS,
//!     watchOS and visionOS targets. The cc crate finds the compiler of any
//!     other target by its own search, which the wrapper leaves alone: such a
//!     target's compiles take no token unless the caller names its compiler.
//!
//! The script has the file name of the compiler, since the cc crate reads
//! some facts from the name, and each compiler's script is in a folder of
//! its own, named for a hash of what it runs. Every checkout of a host gets
//! the same scripts, so a build script that cargo reruns when a variable
//! changes reruns only when the compiler does.
//!
//! `builds-cc <compiler words> <args>` asks the pool for one token as a
//! request of the job `BUILDS_TOKENS` names (token_request.rs), waits until
//! the pool grants it, runs the compiler with <args>, and gives the token back
//! when the compiler ends, by closing its connection, which the kernel does
//! too when the wrapper is killed. It exits with the compiler's exit code.
//! With no `BUILDS_TOKENS`, or no pool socket beside the job's FIFO, it runs
//! the compiler with no token. The compiler runs with `BUILDS_TOKEN_HELD`
//! set, so a wrapped tool it starts, such as the clang of builds' Xcode
//! toolchain (xcode_toolchain.rs), takes no second token; a `builds-cc`
//! started with that variable set takes none either.
//!
//! A compile to an object file (`-c`) runs through sccache, as each crate's
//! compile does, unless the compiler's words name a wrapper already, so a
//! C or C++ file that a checkout compiled is a cache hit in every other
//! checkout on the host.
//! sccache keys a C compiler by its file's bytes and its `__VERSION__`, so
//! a new Xcode's clang misses. The wrapper sets `SCCACHE_BASEDIRS` to the
//! folder the compiler runs in, the cargo home and the home folder, which
//! sccache strips from the compile's arguments and its preprocessed text
//! before it hashes them, and adds a `-ffile-prefix-map` for each, so the
//! object file names none of them and a hit writes the bytes this
//! checkout's compile would write (`Folders`). It strips no folder that lies
//! in the checkout `builds cargo` builds (`BUILDS_CARGO_CHECKOUT`) or holds
//! the build script's `OUT_DIR`: sccache would strip a path in this
//! checkout's build from a string in the source too, such as a generated
//! header's in a `#define`, and a hit would hold another checkout's path in
//! that string, which no map rewrites. Any other call of the compiler, such as a link or a version
//! probe, runs the compiler itself.
//!
//! What a build script does in its own process, such as bindgen's parse of
//! C headers through libclang, takes no token: it runs under cargo's `-j`
//! limit, on the build script's own place in it. The archiver (`AR`) takes
//! none either.
//!
//! `~/.local/bin/builds-cc` is a symlink to builds (`builds install`,
//! `builds host setup`), and builds runs as the wrapper when started by that
//! name.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::fail;
use crate::fail::{Context, Result};

/// The name builds runs as the wrapper under.
pub const NAME: &str = "builds-cc";

/// The compiler cache that a compile to an object file runs through, found
/// on PATH.
const SCCACHE: &str = "sccache";

/// The folder in the home folder that holds the compilers' scripts.
pub const FOLDER: &str = ".local/lib/builds-cc";

/// The compiler variables of the cc crate that `builds cargo` sets: C's,
/// then C++'s.
const KINDS: [Kind; 2] = [
    Kind {
        variable: "CC",
        default: "cc",
        apple_mobile: "clang",
    },
    Kind {
        variable: "CXX",
        default: "c++",
        apple_mobile: "clang++",
    },
];

/// One language's compiler, as the cc crate looks it up.
struct Kind {
    /// The variable that names it: `CC` or `CXX`.
    variable: &'static str,
    /// The cc crate's compiler for this host's target when no variable
    /// names one.
    default: &'static str,
    /// The cc crate's compiler for Apple's iOS, tvOS, watchOS and visionOS
    /// targets when no variable names one.
    apple_mobile: &'static str,
}

/// The targets a cargo run of <args> builds for: <host>, then each target
/// that `--target` names.
pub fn targets(args: &[String], host: &str) -> Vec<String> {
    let mut targets = vec![host.to_string()];
    for target in crate::cargo_run::flag_values(args, "--target")
        .into_iter()
        .flatten()
    {
        if !targets.iter().any(|known| known == target) {
            targets.push(target.to_string());
        }
    }
    targets
}

/// Whether <target> is one of Apple's iOS, tvOS, watchOS or visionOS
/// targets, whose compiler the cc crate calls `clang`.
fn apple_mobile(target: &str) -> bool {
    ["ios", "tvos", "watchos", "visionos"]
        .iter()
        .any(|os| target.contains(&format!("-apple-{os}")))
}

/// The compiler of <kind> that the cc crate uses for <target> when the run
/// is on <host>, as <env> reads the variables: the value of the first of
/// its variables that is set, or its default when none is or that value is
/// empty, as the cc crate takes it. None when the cc crate searches for the
/// compiler.
fn compiler(
    kind: &Kind,
    target: &str,
    host: &str,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Option<String> {
    let variable = kind.variable;
    let build_kind = if target == host { "HOST" } else { "TARGET" };
    let names = [
        format!("{variable}_{target}"),
        format!("{variable}_{}", target.replace(['-', '.'], "_")),
        format!("{build_kind}_{variable}"),
        variable.to_string(),
    ];
    let value = names
        .iter()
        .find_map(|name| env(name))
        .map(|value| value.to_string_lossy().trim().to_string())
        .filter(|value| !value.is_empty());
    if value.is_some() {
        value
    } else if target == host {
        Some(kind.default.to_string())
    } else if apple_mobile(target) {
        Some(kind.apple_mobile.to_string())
    } else {
        None
    }
}

/// The wrappers the cc crate knows, which a variable may name before the
/// compiler, as in `sccache clang`.
const KNOWN_WRAPPERS: [&str; 6] = [
    "ccache",
    "distcc",
    "sccache",
    "icecc",
    "cachepot",
    "buildcache",
];

/// The file name of the compiler that <words> run, as the cc crate finds
/// it: the second word when the first is a wrapper it knows, or the one
/// that `CC_KNOWN_WRAPPER_CUSTOM`, <custom>, names; else the first.
fn compiler_name(words: &[String], custom: Option<&str>) -> Result<OsString> {
    let stem = |word: &str| {
        Path::new(word)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    };
    let wrapped = words.len() > 1
        && stem(&words[0]).is_some_and(|stem| {
            KNOWN_WRAPPERS.contains(&stem.as_str()) || Some(stem.as_str()) == custom
        });
    let compiler = &words[usize::from(wrapped)];
    match Path::new(compiler).file_name() {
        Some(name) => Ok(name.to_os_string()),
        None => fail!("{:?} names no compiler file", words.join(" ")),
    }
}

/// The words of the compiler a variable's value <value> names, as the cc
/// crate reads them: the whole value when it is the path of a file, else
/// its words split at white space (a wrapper such as `sccache cc`, or a
/// compiler and flags).
fn words(value: &str) -> Vec<String> {
    if Path::new(value).is_file() {
        return vec![value.to_string()];
    }
    value.split_whitespace().map(str::to_string).collect()
}

/// The script that runs the compiler <words> through <wrapper>, the path of
/// `builds-cc`.
fn script(wrapper: &Path, words: &[String]) -> String {
    let quoted: Vec<String> = std::iter::once(wrapper.to_string_lossy().into_owned())
        .chain(words.iter().cloned())
        .map(|word| crate::host::sh_quote(&word))
        .collect();
    format!(
        "#!/bin/sh\n\
         # Made by builds (cc_wrapper.rs): runs the compiler under a core token.\n\
         exec {} \"$@\"\n",
        quoted.join(" ")
    )
}

/// The script in <folder> that runs the compiler <words> through
/// <wrapper>, written unless it exists with those contents: in a folder
/// named for a hash of the script, with the file name <name>.
fn ensure(folder: &Path, wrapper: &Path, words: &[String], name: &OsString) -> Result<PathBuf> {
    let text = script(wrapper, words);
    let dir = folder.join(format!("{:08x}", crate::text::fnv1a(&text)));
    let path = dir.join(name);
    if std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
        return Ok(path);
    }
    std::fs::create_dir_all(&dir).context(|| format!("creating {}", dir.display()))?;
    crate::whole_file::write_executable(&path, text)?;
    Ok(path)
}

/// The variables that make cargo's build scripts compile through
/// `builds-cc` on a host whose home folder is <home>: for each of
/// <targets>, on <host>, `CC_<target>` and `CXX_<target>` naming the
/// script of the compiler the cc crate would use (`compiler`), as <env>
/// reads the caller's variables.
pub fn cargo_env(
    home: &Path,
    targets: &[String],
    host: &str,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Vec<(String, PathBuf)>> {
    let folder = home.join(FOLDER);
    let wrapper = crate::links::path(home, NAME);
    let custom = env("CC_KNOWN_WRAPPER_CUSTOM").map(|custom| custom.to_string_lossy().into_owned());
    let mut variables = Vec::new();
    for target in targets {
        for kind in &KINDS {
            let Some(value) = compiler(kind, target, host, env) else {
                continue;
            };
            let words = words(&value);
            let name = compiler_name(&words, custom.as_deref())?;
            let path = ensure(&folder, &wrapper, &words, &name)?;
            variables.push((format!("{}_{target}", kind.variable), path));
        }
    }
    Ok(variables)
}

/// The folders whose paths a build script's compile names and that differ
/// between checkouts or between the Macs: the folder the compiler runs in,
/// the cargo home and the home folder; and the two whose paths must stay as
/// they are: the checkout `builds cargo` builds (None outside `builds
/// cargo`) and the build script's output folder (`OUT_DIR`, None outside a
/// build script).
pub struct Folders {
    pub folder: PathBuf,
    pub checkout: Option<PathBuf>,
    pub out_dir: Option<PathBuf>,
    pub cargo_home: PathBuf,
    pub home: PathBuf,
}

impl Folders {
    /// Each folder with the mark the compiler writes it as, from the widest
    /// to the narrowest: the home folder as `/home`, the cargo home as
    /// `/cargo` and the folder as `.`, but none that lies in the checkout or
    /// holds the output folder (the module's doc says why).
    fn marked(&self) -> Vec<(&Path, &'static str)> {
        let mut marked: Vec<(&Path, &'static str)> = [
            (self.home.as_path(), "/home"),
            (self.cargo_home.as_path(), "/cargo"),
            (self.folder.as_path(), "."),
        ]
        .into_iter()
        .filter(|(folder, _)| {
            !self
                .checkout
                .as_deref()
                .is_some_and(|checkout| folder.starts_with(checkout))
                && !self
                    .out_dir
                    .as_deref()
                    .is_some_and(|out_dir| out_dir.starts_with(folder))
        })
        .collect();
        marked.sort_by_key(|(folder, _)| folder.as_os_str().len());
        marked
    }

    /// The value of `SCCACHE_BASEDIRS`, joined with `:`: sccache strips the
    /// longest of them that a path starts with.
    fn basedirs(&self) -> OsString {
        let folders: Vec<&OsStr> = self
            .marked()
            .into_iter()
            .map(|(folder, _)| folder.as_os_str())
            .collect();
        folders.join(OsStr::new(":"))
    }

    /// A `-ffile-prefix-map=<folder>=<mark>` for each folder, from the widest
    /// to the narrowest, so the narrowest that a path starts with wins
    /// whether the compiler takes the longest map that matches, as clang
    /// does, or the last one given.
    fn maps(&self) -> Vec<OsString> {
        self.marked()
            .into_iter()
            .map(|(folder, mark)| {
                let mut map = OsString::from("-ffile-prefix-map=");
                map.push(folder);
                map.push("=");
                map.push(mark);
                map
            })
            .collect()
    }
}

/// The command that runs the compiler <args> (its words, then its
/// arguments), with `BUILDS_TOKEN_HELD` set: through sccache with <folders>
/// as its base folders and their maps (the module's doc) when it compiles to
/// an object file and its words name no wrapper the cc crate knows or that
/// <custom> (`CC_KNOWN_WRAPPER_CUSTOM`) names; else the compiler itself.
fn command(args: &[OsString], folders: &Folders, custom: Option<&str>) -> Result<Command> {
    let Some((program, rest)) = args.split_first() else {
        fail!("usage: {NAME} <compiler> [<args>...]");
    };
    let stem = Path::new(program)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned());
    let wrapped = stem.is_some_and(|stem| {
        KNOWN_WRAPPERS.contains(&stem.as_str()) || Some(stem.as_str()) == custom
    });
    let compiles = rest.iter().any(|arg| arg == "-c");
    let mut command = if compiles && !wrapped {
        let mut command = Command::new(SCCACHE);
        command
            .arg(program)
            .args(rest)
            .args(folders.maps())
            .env("SCCACHE_BASEDIRS", folders.basedirs());
        command
    } else {
        let mut command = Command::new(program);
        command.args(rest);
        command
    };
    command.env(crate::xcode_toolchain::HELD, "1");
    Ok(command)
}

/// Runs the compiler <args> (`command`, with <folders> and <custom>),
/// holding a core token of the job whose FIFO is <fifo> unless <held>.
/// Returns its exit code.
fn compile(
    args: &[OsString],
    (folders, custom): (&Folders, Option<&str>),
    fifo: Option<&Path>,
    held: bool,
) -> Result<u8> {
    let mut command = command(args, folders, custom)?;
    let _token = match fifo.filter(|_| !held) {
        Some(fifo) => crate::token_request::take(
            fifo,
            &crate::token_request::one_token(&|name| std::env::var_os(name)),
        )?,
        None => None,
    };
    let status = match command.status() {
        Ok(status) => status,
        Err(error) => fail!(
            "running {}: {error}",
            command.get_program().to_string_lossy()
        ),
    };
    Ok(crate::fail::exit_code(status) as u8)
}

/// Runs the compiler <args> under a core token of the job `BUILDS_TOKENS`
/// names (`compile`), unless `BUILDS_TOKEN_HELD` says a process above it
/// holds one. Returns the compiler's exit code, and fails only when it
/// cannot start the compiler or sccache or the pool refuses the request.
pub fn run(args: &[OsString]) -> Result<std::process::ExitCode> {
    let held = std::env::var_os(crate::xcode_toolchain::HELD).is_some_and(|held| !held.is_empty());
    let fifo = crate::token_request::job_fifo(&|name| std::env::var_os(name));
    let places = crate::places::Places::from_env()?;
    let folders = Folders {
        folder: std::env::current_dir().context(|| "reading the current folder".to_string())?,
        checkout: std::env::var_os(crate::rustc_wrapper::roots::VARIABLE).map(PathBuf::from),
        out_dir: std::env::var_os("OUT_DIR").map(PathBuf::from),
        cargo_home: places.cargo_home,
        home: places.home,
    };
    let custom = std::env::var_os("CC_KNOWN_WRAPPER_CUSTOM")
        .map(|custom| custom.to_string_lossy().into_owned());
    crate::output::finish();
    let code = compile(args, (&folders, custom.as_deref()), fifo.as_deref(), held)?;
    crate::output::finish();
    Ok(std::process::ExitCode::from(code))
}

#[cfg(test)]
#[path = "cc_wrapper_tests.rs"]
mod tests;
