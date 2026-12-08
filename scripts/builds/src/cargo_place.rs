//! Where `builds cargo` runs cargo: on this Mac, or on the host where it
//! finishes first.
//!
//! The caller notices nothing: the same command prints the same output as it
//! runs, and its exit status is cargo's. A command that only compiles and
//! runs tests or lints goes to the host that ran the checkout's last run of
//! the same subcommand, while that host can take it (`Warm`): each host keeps
//! a build folder of its own for the checkout, and only that host's folder
//! holds the build the run starts from. Another host's folder for the
//! checkout may be cold, and there cargo compiles again everything that
//! changed since that host's last build of it. A
//! command that no host ran for the checkout before, or whose host cannot
//! take it now, goes to whichever reachable host has the most unreserved cores
//! (reservations.rs; another host wins a tie against this Mac), and waits in line when none has
//! room for the run's cores. While a job that
//! opens windows waits for the only host that can show windows
//! (`shows_windows_alone`), a command goes there only when no other host has
//! room for it, warm or not. The host
//! builds what a build here would: the checkout's HEAD plus its working tree
//! (`What::Working`), in a worktree of its own clone with a warm `target`
//! (remote.rs). The host runs `builds cargo` itself with
//! `BUILDS_CARGO_HOST=local`, so the build there records its build copies and
//! prunes as a build here does.
//!
//! A command that must see this Mac stays here (`may_leave` says why for
//! each). A host that does not answer when asked for its load, or refuses
//! jobs (host.rs), is skipped. A host that refuses the job itself, before
//! cargo starts there (the send of the commit or the claim of a worktree
//! fails there), is recorded as refusing jobs, and the command runs on this
//! Mac. A failed install of the commit's toolchain on the host
//! (rust_toolchain.rs), which comes before the send, fails the command and
//! records no refusal. A host that stops answering while cargo runs ends the command with an
//! error naming the host: nothing runs the command again here, since cargo
//! may have run part of it there.
//!
//! `BUILDS_CARGO_HOST=<name>` picks the host for one command (`local` is this
//! Mac): the person sets it to debug, and a caller sets `local` for a run
//! that must run on this Mac for a reason no argument shows, such as a
//! measurement compared with this Mac's numbers.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::{self, Host, Ssh};
use crate::output::note;
use crate::places::Places;
use crate::procs::{Place, Processes, live_args, place_of_process};
use crate::remote::{self, Job, Request, SSH_FAILED, Start, Transport, What};
use crate::reservations;

/// The environment variable naming a program to run before cargo (`Before`).
pub const BEFORE_VARIABLE: &str = "BUILDS_CARGO_BEFORE";

/// The environment variable that names the host for one command.
pub const HOST_VARIABLE: &str = "BUILDS_CARGO_HOST";

/// The value of the variable <name>, as <env> reads the caller's
/// environment: None when it is unset. A value that is not UTF-8 fails.
pub fn text_variable(env: &dyn Fn(&str) -> Option<OsString>, name: &str) -> Result<Option<String>> {
    env(name)
        .map(|value| match value.into_string() {
            Ok(value) => Ok(value),
            Err(value) => fail!("{name} is not UTF-8: {value:?}"),
        })
        .transpose()
}

/// The host `HOST_VARIABLE` names, as <env> reads the caller's environment:
/// None when the variable is unset or empty.
pub fn named_host(env: &dyn Fn(&str) -> Option<OsString>) -> Result<Option<String>> {
    Ok(text_variable(env, HOST_VARIABLE)?.filter(|name| !name.is_empty()))
}

/// Says on stderr that a command runs on this Mac although <named>, the host
/// `HOST_VARIABLE` names, is another host, and <why>. A named host that
/// cannot take a command runs it here and says so: the name is for debugging
/// a command that could go.
pub fn note_runs_here(named: Option<&str>, why: &str) {
    if let Some(text) = runs_here_note(named, why) {
        note(text);
    }
}

/// Runs `cargo <args>` as given on this Mac in <dir>, for a subcommand that
/// builds nothing and so gets none of what `builds cargo` adds to a build,
/// and exits with cargo's status. When <named>, the host `HOST_VARIABLE`
/// names (`named_host`), is another host, it first says the command runs
/// here, and <why>.
pub fn run_as_given(dir: &Path, args: &[String], named: Option<&str>, why: &str) -> Result<()> {
    note_runs_here(named, why);
    let status = for_cargo(&mut Command::new("cargo"))
        .args(args)
        .current_dir(dir)
        .status()
        .context(|| "running cargo".to_string())?;
    match crate::fail::exit_code(status) {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

/// What `note_runs_here` says, or None when <named> is no host or this Mac.
fn runs_here_note(named: Option<&str>, why: &str) -> Option<String> {
    let name = named.filter(|name| *name != host::LOCAL)?;
    Some(format!(
        "{HOST_VARIABLE} names host {name}; this command runs on this Mac: {why}"
    ))
}

/// What a build on a host gets from the caller's environment. Each changes
/// what the compilers or tests print or check and holds no path of this Mac.
/// CLIPPY_ARGS holds the lint levels of a clippy driver that runs as the
/// workspace's rustc wrapper, as coven's typed lints' driver does.
/// BUILDS_CARGO_LEAN names a Lean package by its folder in the checkout, which
/// the host's worktree holds too, and the host's `builds cargo` builds the
/// runner there (lake_run.rs). RUSTC_BOOTSTRAP lets a stable compiler
/// build crates that use unstable features, as coven's typed lints' driver
/// does to link the compiler's own crates.
const FORWARDED: [&str; 8] = [
    "BUILDS_CARGO_LEAN",
    "CLIPPY_ARGS",
    "RUSTC_BOOTSTRAP",
    "RUSTDOCFLAGS",
    "RUSTFLAGS",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "RUST_TEST_THREADS",
];

/// Where one `builds cargo` command runs.
#[derive(Debug, PartialEq)]
pub enum Choice {
    /// This Mac, and why.
    Here(String),
    /// A host, what it said when asked for its load, and why.
    On(Host, Box<host::Probe>, String),
}

/// The command's arguments as a host runs them (`HostArgs`), when a host may
/// run it; else why it must run on this Mac. <dir> is the caller's working
/// directory in <checkout>, from which cargo reads a relative path, and <env>
/// reads the caller's environment.
///
/// - Only subcommands that compile for the checkout's own files and print
///   verdicts go: `test`, `clippy`, `check`, `doc`, `nextest run|list` and
///   `mutants`.
///   `build`, `rustc` and `rustdoc` leave products in this Mac's `target`
///   that the caller then links, installs or runs (the apps' bridge
///   builds); `run` starts a program that acts on this Mac (the person's
///   app, a server, files outside the checkout); `bench` measures this
///   Mac; `install` puts programs in this Mac's `~/.cargo`.
/// - An argument that `host_args` keeps here: one whose output the caller
///   reads, a target a host may lack, or a path outside the checkout.
/// - A compiler wrapper given as a path, a target directory or an FFmpeg
///   folder in the environment names a program or folder on this Mac (a
///   wrapper given as a bare name, `sccache`, is the host's own).
/// - Main checkouts are the person's; builds there stay on the machine they
///   are using.
/// - A checkout of no repo, and a command a host already runs for a job
///   (`BUILDS_CARGO_HOST=local`), stay where they are.
///
/// Fails when the toolchain file that rustup reads in <dir> does not read.
pub fn may_leave(
    args: &[String],
    tool: CargoTool,
    checkout: Option<&Checkout>,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<std::result::Result<HostArgs, String>> {
    let checkout = match placeable(checkout) {
        Ok(checkout) => checkout,
        Err(why) => return Ok(Err(why)),
    };
    let subcommand = args.first().map(String::as_str).unwrap_or("");
    let goes = match tool {
        CargoTool::Cargo => matches!(subcommand, "test" | "clippy" | "check" | "doc"),
        CargoTool::Nextest => matches!(args.get(1).map(String::as_str), Some("run" | "list")),
        CargoTool::Mutants => true,
    };
    if !goes {
        return Ok(Err(format!(
            "cargo {subcommand} leaves products on this Mac, acts on it or measures it"
        )));
    }
    let host_args = match host_args(args, checkout, dir, env)? {
        Ok(host_args) => host_args,
        Err(why) => return Ok(Err(why)),
    };
    // A compiler wrapper given as a bare program name (sccache) is found on
    // the host's own PATH; one given as a path inside the checkout is the
    // same file in the host's worktree (`host_command` rewrites the path);
    // any other path names a program on this Mac.
    for variable in WRAPPERS {
        if let Some(value) = env(variable).filter(|value| !value.is_empty())
            && value.to_string_lossy().contains('/')
            && inside(checkout, &value).is_none()
        {
            return Ok(Err(format!(
                "{variable} names a program outside the checkout, on this Mac"
            )));
        }
    }
    if let Some(before) = Before::from_env(env)
        && before.in_checkout(checkout).is_none()
    {
        return Ok(Err(format!(
            "{BEFORE_VARIABLE} names a program outside the checkout, on this Mac"
        )));
    }
    for variable in ["CARGO_TARGET_DIR", "FFMPEG_DIR"] {
        if env(variable).is_some_and(|value| !value.is_empty()) {
            return Ok(Err(format!("{variable} names a folder on this Mac")));
        }
    }
    Ok(Ok(host_args))
}

/// The arguments of a cargo run as a host runs them, which only `may_leave`
/// makes, after it found that a host may run the command.
#[derive(Debug, PartialEq)]
pub struct HostArgs(Vec<String>);

impl HostArgs {
    /// The words, for a host's command line.
    pub fn words(&self) -> &[String] {
        &self.0
    }

    /// The arguments of a mutants run with its jobs capped to <cores>
    /// (cargo_mutants.rs `capped`), which changes only the count of jobs.
    pub fn mutants_capped(self, cores: u32) -> HostArgs {
        HostArgs(crate::cargo_mutants::capped(&self.0, cores).0)
    }
}

/// The tools of a C build that the cc crate reads from the environment for
/// one target, as `<TOOL>_<target>`, `<TOOL>_<target with _ for ->` and, for
/// any target but the host's, `TARGET_<TOOL>`.
const C_TOOLS: [&str; 7] = ["CC", "CXX", "AR", "RANLIB", "CFLAGS", "CXXFLAGS", "ARFLAGS"];

/// The settings of one target that cargo reads from the environment, as
/// `CARGO_TARGET_<TARGET>_<SETTING>`, with the target in capitals and `_`
/// for `-` and `.`.
const CARGO_TARGET_SETTINGS: [&str; 4] = ["LINKER", "RUNNER", "RUSTFLAGS", "RUSTDOCFLAGS"];

/// The environment variables that set a tool or setting for <target>
/// (`C_TOOLS`, `CARGO_TARGET_SETTINGS`), none of which a host gets.
fn target_variables(target: &str) -> Vec<String> {
    let underscored = target.replace('-', "_");
    let upper = target.replace(['-', '.'], "_").to_uppercase();
    C_TOOLS
        .iter()
        .flat_map(|tool| {
            [
                format!("{tool}_{target}"),
                format!("{tool}_{underscored}"),
                format!("TARGET_{tool}"),
            ]
        })
        .chain(
            CARGO_TARGET_SETTINGS
                .iter()
                .map(|setting| format!("CARGO_TARGET_{upper}_{setting}")),
        )
        .collect()
}

/// <args> as a host runs them, in the folder of its worktree that matches
/// <dir>, the caller's working directory in <checkout>; or why the command
/// stays on this Mac. A host's worktree holds the checkout's files, so a word
/// that names a place inside the checkout goes: a relative one as it is, and
/// an absolute one as the path to the same place from <dir>, and so does each
/// such path in a `--config` value. A word that is no path, such as `-p` or
/// `--release`, names a place in <dir> when read as a relative path, so it
/// goes too. These stay:
///
/// - `--message-format`: the caller reads cargo's output, which names the
///   paths of the machine cargo ran on.
/// - `--target T`, when the toolchain file that rustup reads in <dir>
///   (rust_toolchain.rs) lists no target T: the host's `builds cargo`
///   installs that file's targets before cargo, and no other. It stays too
///   when <env> sets a tool or setting for T (`target_variables`), such as
///   the Android NDK's compiler or a linker: a host gets none of those
///   variables.
/// - A word that names a place outside the checkout: an absolute path, one
///   under `~`, or a relative path that leaves the checkout from <dir>.
///
/// The words after `--` are the programs' own and go as they are. Fails when
/// the toolchain file does not read.
fn host_args(
    args: &[String],
    checkout: &Checkout,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<std::result::Result<HostArgs, String>> {
    let mut words = Vec::with_capacity(args.len());
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            words.push(arg.clone());
            words.extend(rest.by_ref().cloned());
            break;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg.as_str(), None),
        };
        if matches!(name, "--message-format" | "--cargo-message-format") {
            return Ok(Err(
                "the caller reads cargo's output as JSON, which names the paths of the machine cargo runs on"
                    .to_string(),
            ));
        }
        if !matches!(name, "--target" | "--config") {
            let word = match inline {
                Some(value) => {
                    path_on_host(value, checkout, dir).map(|value| format!("{name}={value}"))
                }
                None => path_on_host(arg, checkout, dir),
            };
            match word {
                Ok(word) => words.push(word),
                Err(why) => return Ok(Err(why)),
            }
            continue;
        }
        let value = match inline {
            Some(value) => value.to_string(),
            None => match rest.next() {
                Some(value) => value.clone(),
                // cargo itself refuses the flag with no value.
                None => {
                    words.push(arg.clone());
                    continue;
                }
            },
        };
        let value = if name == "--target" {
            if let Err(why) = target_on_host(&value, checkout, dir, env)? {
                return Ok(Err(why));
            }
            value
        } else {
            match config_on_host(&value, checkout, dir) {
                Ok(value) => value,
                Err(why) => return Ok(Err(why)),
            }
        };
        match inline {
            Some(_) => words.push(format!("{name}={value}")),
            None => words.extend([arg.clone(), value]),
        }
    }
    Ok(Ok(HostArgs(words)))
}

/// Whether a host gets what a build for <target> in <dir> of <checkout>
/// needs (`host_args`), or why the run stays.
fn target_on_host(
    target: &str,
    checkout: &Checkout,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<std::result::Result<(), String>> {
    let pinned = crate::rust_toolchain::in_checkout(&checkout.top, dir)?
        .map(|toolchain| toolchain.targets)
        .unwrap_or_default();
    if !pinned.iter().any(|pinned| pinned == target) {
        return Ok(Err(format!(
            "--target {target} is no target of the toolchain file, and a host gets only those"
        )));
    }
    if let Some(variable) = target_variables(target)
        .into_iter()
        .find(|variable| env(variable).is_some())
    {
        return Ok(Err(format!(
            "{variable} sets a tool or setting for --target {target} on this Mac, which a host does not get"
        )));
    }
    Ok(Ok(()))
}

/// The value of `--config` <value> as a host reads it (`host_args`): a file's
/// path (`path_on_host`), or `KEY=VALUE` with each string of its TOML value
/// written as the host reads it (`path_on_host`); or why the run stays.
fn config_on_host(
    value: &str,
    checkout: &Checkout,
    dir: &Path,
) -> std::result::Result<String, String> {
    let Some((key, setting)) = value.split_once('=') else {
        return path_on_host(value, checkout, dir);
    };
    let Ok(mut table) = format!("value = {setting}").parse::<toml::Table>() else {
        return Err(format!(
            "builds cannot read --config {value}, so it cannot tell whether it names a place on this Mac"
        ));
    };
    let parsed = table
        .remove("value")
        .expect("the table holds what it parsed");
    let mut changed = false;
    let rewritten = rewrite_strings(parsed, &mut |text| {
        let on_host = path_on_host(&text, checkout, dir)?;
        changed |= on_host != text;
        Ok(on_host)
    })?;
    Ok(if changed {
        format!("{key}={rewritten}")
    } else {
        value.to_string()
    })
}

/// <value> with each string in it replaced by what <change> makes of it, or
/// the first error <change> returns.
fn rewrite_strings(
    value: toml::Value,
    change: &mut dyn FnMut(String) -> std::result::Result<String, String>,
) -> std::result::Result<toml::Value, String> {
    Ok(match value {
        toml::Value::String(text) => toml::Value::String(change(text)?),
        toml::Value::Array(items) => toml::Value::Array(
            items
                .into_iter()
                .map(|item| rewrite_strings(item, change))
                .collect::<std::result::Result<_, _>>()?,
        ),
        toml::Value::Table(table) => toml::Value::Table(
            table
                .into_iter()
                .map(|(key, item)| Ok((key, rewrite_strings(item, change)?)))
                .collect::<std::result::Result<_, String>>()?,
        ),
        other => other,
    })
}

/// <word>, an argument of a cargo run in <dir> of <checkout>, as the host
/// reads it: an absolute path inside the checkout as the path to it from
/// <dir>, any other word as it is; or why the run stays, when <word> names a
/// place outside the checkout (`host_args`).
fn path_on_host(
    word: &str,
    checkout: &Checkout,
    dir: &Path,
) -> std::result::Result<String, String> {
    let outside = || format!("an argument names {word}, a place outside the checkout, on this Mac");
    if word.starts_with('~') {
        return Err(outside());
    }
    let path = Path::new(word);
    let resolved = lexical(&dir.join(path));
    if !resolved.starts_with(&checkout.top) {
        return Err(outside());
    }
    if !path.is_absolute() {
        return Ok(word.to_string());
    }
    let from = lexical(dir);
    let shared = from
        .components()
        .zip(resolved.components())
        .take_while(|(a, b)| a == b)
        .count();
    let relative: PathBuf = std::iter::repeat_n(
        std::path::Component::ParentDir,
        from.components().count() - shared,
    )
    .chain(resolved.components().skip(shared))
    .collect();
    Ok(if relative.as_os_str().is_empty() {
        ".".to_string()
    } else {
        relative.to_string_lossy().into_owned()
    })
}

/// <path> with each `.` dropped and each `..` taking off the name before it,
/// without asking the file system.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// What a `builds cargo` command runs: a subcommand of cargo itself, or
/// cargo-nextest, or cargo-mutants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CargoTool {
    Cargo,
    Nextest,
    Mutants,
}

impl CargoTool {
    /// What the run of cargo subcommand <subcommand> needs of the host that
    /// takes it.
    pub fn runs(self, subcommand: &str) -> host::Runs {
        match self {
            CargoTool::Cargo if subcommand == "test" => host::Runs::Test,
            CargoTool::Cargo => host::Runs::Cargo,
            CargoTool::Nextest => host::Runs::Nextest,
            CargoTool::Mutants => host::Runs::Mutants,
        }
    }

    /// The argument that names the format of cargo's messages: cargo's own
    /// for cargo, nextest's for the cargo it runs; None for cargo-mutants,
    /// which has none (cargo_mutants.rs).
    pub fn message_flag(self) -> Option<&'static str> {
        match self {
            CargoTool::Cargo => Some("--message-format"),
            CargoTool::Nextest => Some("--cargo-message-format"),
            CargoTool::Mutants => None,
        }
    }
}

/// <checkout>, when a build there may leave this Mac; else why it stays: a
/// working directory in no checkout, and a main checkout, the person's, keep
/// their builds where they are.
pub fn placeable(checkout: Option<&Checkout>) -> std::result::Result<&Checkout, String> {
    let Some(checkout) = checkout else {
        return Err("the working directory is in no git checkout".to_string());
    };
    if checkout.is_main() {
        return Err("main is the person's checkout".to_string());
    }
    Ok(checkout)
}

/// The compiler wrappers cargo reads from the environment.
const WRAPPERS: [&str; 2] = ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"];

/// <path> relative to the checkout's top, when it names a file or folder
/// inside it other than the top.
fn inside(checkout: &Checkout, path: impl AsRef<Path>) -> Option<String> {
    path.as_ref()
        .strip_prefix(&checkout.top)
        .ok()
        .map(|rest| rest.to_string_lossy().into_owned())
        .filter(|rest| !rest.is_empty())
}

/// A program the caller wants run before cargo, wherever cargo runs
/// (`BUILDS_CARGO_BEFORE=<path> [<arguments>]`, split at spaces). It is for a
/// step on the checkout's own build folders that the caller cannot take on
/// this Mac alone: the host builds in folders of its own. bae's clippy script
/// uses it to make some units stale before clippy runs.
#[derive(Debug, PartialEq, Eq)]
pub struct Before {
    pub program: String,
    pub args: Vec<String>,
}

impl Before {
    /// The variable's value, None when it is unset or empty.
    pub fn from_env(env: &dyn Fn(&str) -> Option<OsString>) -> Option<Before> {
        let value = env(BEFORE_VARIABLE)?.to_string_lossy().into_owned();
        let mut words = value.split_whitespace().map(str::to_string);
        Some(Before {
            program: words.next()?,
            args: words.collect(),
        })
    }

    /// The program's path from the checkout's top, when it is a file in the
    /// checkout: a relative path that stays inside it, or an absolute path
    /// under it. The same file is in the host's worktree.
    pub fn in_checkout(&self, checkout: &Checkout) -> Option<String> {
        use std::path::{Component, Path};
        let path = Path::new(&self.program);
        let relative = if path.is_absolute() {
            path.strip_prefix(&checkout.top).ok()?
        } else {
            path
        };
        let stays = relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
        (stays && relative.components().next().is_some())
            .then(|| relative.to_string_lossy().into_owned())
    }

    /// Runs the program in the checkout's top on this Mac, as a program of the
    /// run whose variables are <run> (`of_run`), and fails when it does.
    pub fn run_here(&self, checkout: &Checkout, run: &[(&str, String)]) -> Result<()> {
        let program = match self.in_checkout(checkout) {
            Some(relative) => checkout.top.join(relative),
            None => std::path::PathBuf::from(&self.program),
        };
        let mut command = std::process::Command::new(&program);
        of_run(&mut command, run);
        let status = command.args(&self.args).current_dir(&checkout.top).status();
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => fail!("{BEFORE_VARIABLE}: {} failed ({status})", program.display()),
            Err(error) => fail!("{BEFORE_VARIABLE}: running {}: {error}", program.display()),
        }
    }
}

/// Gives <command>, a program builds starts before cargo (a prepare program,
/// a tool's build, the `Before` program, the Lean runner's lake), the
/// variables of the run in <run>: its reservation's cores and the mark of its
/// processes (job_signal.rs), so a `builds cargo` the program runs, as a
/// tool's build does, runs inside the reservation, and the run's patches
/// (cargo_patches.rs), so it builds against the same Cargo.lock. <run> is
/// empty for a command that reserved nothing, such as a prepare program that
/// `builds setup` runs. The program gets
/// none of the run's requests (`without_requests`): a tool's build that ran
/// the `Before` program, which may ask for that tool, would wait for itself.
pub fn of_run(command: &mut std::process::Command, run: &[(&str, String)]) {
    without_requests(command).envs(run.iter().map(|(name, value)| (name, value)));
}

/// Removes from <command> the variables that ask something of the one `builds
/// cargo` run they were set for: `BEFORE_VARIABLE`, the Lean runner's
/// variable, `MEASURE_VARIABLE` and `ASK_VARIABLE`. A `builds cargo` asked to
/// measure prints figures that the run on the other machine reads as its own,
/// and one asked for its units prints those.
fn without_requests(command: &mut std::process::Command) -> &mut std::process::Command {
    command
        .env_remove(BEFORE_VARIABLE)
        .env_remove(crate::lake_run::RUNNER_VARIABLE)
        .env_remove(crate::cargo_run_usage::MEASURE_VARIABLE)
        .env_remove(crate::cargo_run_unit::ASK_VARIABLE)
}

/// Removes from <command>, which runs cargo, what builds alone reads of its
/// environment, so no build script, compiler or test program gets it: the
/// run's requests (`without_requests`), the host the run was told to run on,
/// the hook check that started it and the patches a run gave it
/// (cargo_patches.rs). The variables of the run's reservation
/// stay, which those programs run within.
pub fn for_cargo(command: &mut std::process::Command) -> &mut std::process::Command {
    without_requests(command)
        .env_remove(HOST_VARIABLE)
        .env_remove(crate::cargo_run::HOOK_CHECK_VARIABLE)
        .env_remove(crate::cargo_patches::VARIABLE)
}

/// The words a host runs for <args>: `builds cargo` with the forwarded
/// environment, the variables of the run's <reservation> (its cores and the
/// mark of its processes, job_signal.rs), `MEASURE_VARIABLE`, which asks it
/// for what cargo used, `ASK_VARIABLE`, which asks it for the units cargo
/// compiled, and `BUILDS_CARGO_HOST=local`, so
/// the host's own `builds` runs it there, in the folder of the host's
/// worktree that matches <dir>, the caller's working directory in
/// <checkout>: cargo picks the package of the folder it runs in, so a command
/// run in a crate's folder builds that crate there as it would here.
///
/// <args> are the arguments a host reads (`may_leave`). A wrapper that is a file
/// inside <checkout> is named there by its path relative to the worktree the
/// host runs in (the host `cd`s into it first), and the `Before` program,
/// when there is one, runs there before cargo, with the variables of
/// <reservation> too.
pub fn host_command(
    args: &HostArgs,
    checkout: &Checkout,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
    reservation: &[(&str, String)],
) -> Vec<String> {
    let mut lines = String::new();
    if let Some(relative) = Before::from_env(env).and_then(|before| {
        before.in_checkout(checkout).map(|relative| {
            let args: Vec<String> = before.args.iter().map(|arg| host::sh_quote(arg)).collect();
            let variables: String = reservation
                .iter()
                .map(|(name, value)| format!("{name}={} ", host::sh_quote(value)))
                .collect();
            format!(
                "{variables}\"$PWD\"/{} {}",
                host::sh_quote(&relative),
                args.join(" ")
            )
        })
    }) {
        lines.push_str(&format!("{relative} || exit $?\n"));
    }
    for variable in WRAPPERS {
        if let Some(relative) = env(variable).and_then(|value| inside(checkout, &value)) {
            lines.push_str(&format!(
                "{variable}=\"$PWD\"/{}; export {variable}\n",
                host::sh_quote(&relative)
            ));
        }
    }
    let mut forwarded: Vec<String> = FORWARDED
        .iter()
        .filter_map(|name| Some(format!("{name}={}", env(name)?.to_string_lossy())))
        .collect();
    forwarded.extend(
        reservation
            .iter()
            .map(|(name, value)| format!("{name}={value}")),
    );
    forwarded.push(format!("{}=1", crate::cargo_run_usage::MEASURE_VARIABLE));
    forwarded.push(format!("{}=1", crate::cargo_run_unit::ASK_VARIABLE));
    job_words("cargo", &lines, forwarded, args.words(), checkout, dir, env)
}

/// The words a host runs for `builds <command> <args>`, which it runs itself
/// with `BUILDS_CARGO_HOST=local` and the settings <forwarded> (`NAME=value`),
/// in the folder of its worktree that matches <dir>, the caller's working
/// directory in <checkout>. The shell lines <lines> run first, from the
/// worktree's top; each ends with a newline.
pub fn job_words(
    command: &str,
    lines: &str,
    forwarded: Vec<String>,
    args: &[String],
    checkout: &Checkout,
    dir: &Path,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Vec<String> {
    let mut script = String::new();
    // What the host runs knows a hook check started the run, so it installs,
    // fetches and builds nothing (cargo_run::in_hook).
    if let Some(check) =
        env(crate::cargo_run::HOOK_CHECK_VARIABLE).filter(|value| !value.is_empty())
    {
        script.push_str(&format!(
            "{name}={}; export {name}\n",
            host::sh_quote(&check.to_string_lossy()),
            name = crate::cargo_run::HOOK_CHECK_VARIABLE
        ));
    }
    script.push_str(lines);
    // Last: the lines above name files from the worktree's top.
    if let Some(within) = inside(checkout, dir) {
        script.push_str(&format!("cd {} || exit $?\n", host::sh_quote(&within)));
    }
    let mut words = Vec::new();
    if !script.is_empty() {
        words.extend(
            ["sh", "-c"]
                .map(String::from)
                .into_iter()
                .chain([format!("{script}exec \"$@\""), "sh".to_string()]),
        );
    }
    words.push("env".to_string());
    words.push(format!("{HOST_VARIABLE}=local"));
    words.extend(forwarded);
    words.push("builds".to_string());
    words.push(command.to_string());
    words.extend(args.iter().cloned());
    words
}

/// Does <host> have the clone of <repo> its worktrees come from?
fn has_clone(
    places: &Places,
    ssh: &Ssh,
    host: &Host,
    repo: &str,
) -> std::result::Result<(), String> {
    let transport = Transport { places, ssh, host };
    transport
        .capture(
            &format!("test -e \"$HOME/{}/.git\"", host::clone_path(repo)),
            "looking for the repo's clone",
        )
        .map(|_| ())
        .map_err(|error| error.text())
}

/// The host that ran the checkout's last run of the same subcommand, whose
/// build folder for the checkout holds the build this run starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Warm<'a> {
    pub host: &'a str,
}

/// The host a command asks for before room decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted<'a> {
    /// `HOST_VARIABLE` names it: the command runs there, or fails when that
    /// host cannot take it.
    Named(&'a str),
    /// The command runs on the warm host when that host can take it, and
    /// on the host with the most room otherwise.
    Warm(Warm<'a>),
    /// The host with the most room.
    Room,
}

/// What a command asks of `choose`.
pub struct Placing<'a> {
    pub repo: &'a str,
    pub wanted: Wanted<'a>,
    pub runs: host::Runs,
    pub macos: Option<&'a str>,
    pub standing: reservations::Standing,
    /// What the command is, for the lines that name who holds cores.
    pub what: &'a str,
    /// The worktree the command runs for.
    pub worktree: Option<&'a str>,
    /// The cores the command books.
    pub booking: &'a reservations::Booking,
    /// The live rule the command read when it started, by which it booked
    /// and is admitted.
    pub rule: reservations::Rule,
}

/// Chooses where the command, run by this process, runs, and reserves its
/// cores and memory there (reservations.rs): the host <wanted> names when it
/// can take the command, else the warm host while it has room for the
/// command, else the host with the most unreserved cores that can take it. It
/// leaves the only host that can show windows to the window jobs that wait for
/// it while another has room (`shows_windows_alone`). A command that
/// fits no host waits in line. A job that builds <macos>, a package part of
/// whose code compiles only for macOS (cargo_needs.rs), goes only to a Mac.
/// The caller has already found that the command may leave this Mac
/// (`may_leave`). The reservation lasts until the value returned drops.
pub fn choose(
    places: &Places,
    ssh: &Ssh,
    floor_kib: u64,
    placing: &Placing,
    say: &dyn Fn(String),
) -> Result<(Choice, reservations::Reservation)> {
    let Candidates {
        hosts: candidates,
        why,
        macs,
    } = candidates(places, ssh, floor_kib, placing)?;
    let preferred = match placing.wanted {
        Wanted::Warm(warm) => Some(warm.host),
        Wanted::Named(_) | Wanted::Room => None,
    };
    let hosts: Vec<(Host, u32)> = candidates
        .iter()
        .map(|(host, probe)| {
            (
                host.clone(),
                probe.as_ref().map_or(host.cores, |probe| probe.cores),
            )
        })
        .collect();
    let alone = macs.as_ref().map(|macs| {
        move |name: &str, draws: bool| shows_windows_alone(places, ssh, macs, name, draws)
    });
    let reserved = reserve_among(
        places,
        ssh,
        &hosts,
        (placing.standing, placing.what, placing.worktree),
        (
            placing.booking,
            (
                reservations::Job::Cargo,
                crate::bookings::by_hand(reservations::Job::Cargo),
            ),
            reservations::Things::default(),
            placing.rule,
        ),
        (
            preferred,
            alone
                .as_ref()
                .map(|alone| alone as reservations::ShowsWindowsAlone),
        ),
        say,
    )?;
    let at = candidates
        .iter()
        .position(|(host, _)| host.name == reserved.host)
        .expect("the reservation is on a host that was asked");
    let (host, probe) = candidates.into_iter().nth(at).expect("found above");
    let choice = match (host.target.is_some(), probe) {
        (true, Some(probe)) => Choice::On(host, Box::new(probe), why),
        _ => Choice::Here(why),
    };
    Ok((choice, reserved))
}

/// Reserves a cargo job's cores and memory, and <things>, on one of <hosts>,
/// each with the cores it has, waiting in line for room (reservations.rs): the preferred
/// host while it has room for the whole job, else the host with the most
/// unreserved cores. <priority> and <what> say where the job stands in line
/// and name it for the lines that say who holds cores, and
/// <shows_windows_alone> is the job's `reservations::Ask` field of the name.
pub fn reserve_among(
    places: &Places,
    ssh: &Ssh,
    hosts: &[(Host, u32)],
    (standing, what, worktree): (reservations::Standing, &str, Option<&str>),
    (booking, (job, memory), things, rule): (
        &reservations::Booking,
        (reservations::Job, u64),
        reservations::Things,
        reservations::Rule,
    ),
    (preferred, shows_windows_alone): (Option<&str>, Option<reservations::ShowsWindowsAlone>),
    say: &dyn Fn(String),
) -> Result<reservations::Reservation> {
    // Both Macs take work at once: on a tie in unreserved cores the job goes
    // to another host before this Mac, which is the person's own
    // (reservations.rs `Ask::hosts` breaks a tie by order).
    let mut ordered: Vec<&(Host, u32)> = hosts.iter().collect();
    ordered.sort_by_key(|(host, _)| host.target.is_none());
    let capacities: Vec<reservations::Capacity> = ordered
        .into_iter()
        .map(|(host, cores)| reservations::Capacity {
            host: host.name.clone(),
            cores: *cores,
        })
        .collect();
    let asked_host = |name: &str| {
        let (host, _) = hosts
            .iter()
            .find(|(host, _)| host.name == name)
            .expect("the ledger asks only for the hosts it was given");
        host
    };
    let reserved = reservations::reserve(
        places,
        &reservations::Ask {
            request: reservations::Request {
                job,
                booking,
                busy_at_most: None,
                memory,
                things,
                standing,
                hosts: &capacities,
                preferred,
                steps: &[],
            },
            what,
            worktree,
            shows_windows_alone,
            memory_of: &|name| reservations::HostMemory::of(places, ssh, asked_host(name)),
            rule,
            stopper: &|name| crate::job_signal::Over::on(places, ssh, asked_host(name)),
            shut_down: &|shut| {
                crate::simulator_lock::shut_down_idle(places, ssh, asked_host(&shut.host), shut)
            },
        },
        say,
        &crate::lock::takeover_stopped,
    )?;
    match reserved {
        Some(reserved) => Ok(reserved),
        None => fail!("stopped while waiting for cores"),
    }
}

/// Where a command may run.
struct Candidates {
    /// The hosts that can take it, in the order builds lists them (this Mac
    /// first), each with its probe unless it is this Mac.
    hosts: Vec<(Host, Option<host::Probe>)>,
    /// What the command's note says of the choice: what each host has, and why
    /// the others cannot take it.
    why: String,
    /// The Macs that answered, whether or not they can take the command; None
    /// for a command that may run on one host only, which asks none.
    macs: Option<Vec<Host>>,
}

impl Candidates {
    /// The one host a command may run on.
    fn only(host: Host, probe: Option<host::Probe>, why: String) -> Candidates {
        Candidates {
            hosts: vec![(host, probe)],
            why,
            macs: None,
        }
    }
}

/// Whether <name>, one of <macs>, can show the windows of a job, one that
/// <draws> window scenes or not, while none of the others can.
fn shows_windows_alone(
    places: &Places,
    ssh: &Ssh,
    macs: &[Host],
    name: &str,
    draws: bool,
) -> Result<bool> {
    let names: Vec<&str> = macs.iter().map(|mac| mac.name.as_str()).collect();
    alone_shows(name, &names, |named| {
        let mac = macs
            .iter()
            .find(|mac| mac.name == named)
            .expect("`alone_shows` asks only about <names>");
        Ok(shows_on(mac, display_of(places, ssh, mac)?.as_ref(), draws))
    })
}

/// Whether <name>, one of <names>, shows the windows of a job while none of
/// the others does, as <shows> says of each: asks about the others only when
/// <name> shows them.
pub fn alone_shows(
    name: &str,
    names: &[&str],
    shows: impl Fn(&str) -> Result<bool>,
) -> Result<bool> {
    if !names.contains(&name) || !shows(name)? {
        return Ok(false);
    }
    for other in names.iter().filter(|other| **other != name) {
        if shows(other)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The display of <mac> as a job that opens windows reads it: None when
/// builds counts the Mac as showing no windows, since its Xcode cannot start
/// or its UI tests time out, or since it does not answer, which the command
/// says.
pub fn display_of(
    places: &Places,
    ssh: &Ssh,
    mac: &Host,
) -> Result<Option<crate::host_display::Display>> {
    // A Mac whose Xcode cannot start, or whose UI tests time out, runs no
    // window step of the mac lane (host_display.rs `MoveReason`).
    let refusing = host::refusing_builds_of(places, crate::lane::Lane::MAC)?;
    if refusing.iter().any(|refusal| refusal.host == mac.name) {
        return Ok(None);
    }
    Ok(match crate::host_display::read(ssh, mac) {
        Ok(reading) => Some(reading.display),
        Err(why) => {
            note(format!(
                "builds counts {} as showing no windows: {why}",
                mac.name
            ));
            None
        }
    })
}

/// Whether <mac>, whose display is <display> (`display_of`), can show the
/// windows of a job, one that <draws> window scenes or not.
pub fn shows_on(mac: &Host, display: Option<&crate::host_display::Display>, draws: bool) -> bool {
    let windows = crate::host_display::Windows {
        draws,
        drives_ui: true,
    }
    .on(mac.target.is_some());
    display.is_some_and(|display| display.reasons(windows).is_empty())
}

/// Where the command may run (`Candidates`).
fn candidates(places: &Places, ssh: &Ssh, floor_kib: u64, placing: &Placing) -> Result<Candidates> {
    let Placing {
        repo,
        wanted,
        runs,
        macos,
        ..
    } = *placing;
    let hosts = host::all(places)?;
    if let Wanted::Named(name) = wanted {
        let Some(found) = hosts.into_iter().find(|host| host.name == name) else {
            fail!("{HOST_VARIABLE} names host {name}, which is not recorded (`builds host list`)");
        };
        if found.target.is_none() {
            return Ok(Candidates::only(
                found,
                None,
                format!("{HOST_VARIABLE} names this Mac"),
            ));
        }
        let probe = match host::probe(places, ssh, &found) {
            Ok(probe) => probe,
            Err(error) => fail!("host {name} is not reachable: {error}"),
        };
        if let Err(why) = host::has_what_runs_needs(&found, &probe, runs) {
            fail!("{HOST_VARIABLE} names host {name}, which cannot run this: {why}");
        }
        if let Some(why) = needs_mac(&found, &probe, macos) {
            fail!("{HOST_VARIABLE} names host {name}, which cannot run this: {why}");
        }
        if let Err(error) = has_clone(places, ssh, &found, repo) {
            fail!("host {name} cannot build {repo}: {error}");
        }
        return Ok(Candidates::only(
            found,
            Some(probe),
            format!("named by {HOST_VARIABLE}"),
        ));
    }
    if hosts.len() == 1 {
        return Ok(Candidates::only(
            Host::local(),
            None,
            "no other host is recorded".to_string(),
        ));
    }
    let mut kept_off = Vec::new();
    let answers = host::probe_all(places, ssh, hosts);
    let macs: Vec<Host> = answers
        .iter()
        .filter(|(_, probe)| {
            probe
                .as_ref()
                .is_ok_and(|probe| probe.platform.os == crate::host_platform::Os::Mac)
        })
        .map(|(host, _)| host.clone())
        .collect();
    let probes: Vec<_> = answers
        .into_iter()
        .filter(|(host, probe)| {
            match probe
                .as_ref()
                .ok()
                .and_then(|probe| needs_mac(host, probe, macos))
            {
                Some(why) => {
                    kept_off.push(why);
                    false
                }
                None => true,
            }
        })
        .collect();
    // A job that keeps off a host for a reason of its own says so: the agent
    // sees why it runs where it does.
    if !kept_off.is_empty() {
        note(format!(
            "builds cargo passes over these hosts: {}",
            kept_off.join("; ")
        ));
    }
    let (fits, mut why) = host::takes_runs(&probes, floor_kib, runs);
    let mut taken = Vec::new();
    for (host, probe) in fits {
        if host.target.is_none() {
            taken.push((host, None));
            continue;
        }
        match has_clone(places, ssh, &host, repo) {
            Ok(()) => taken.push((host, Some(probe))),
            Err(error) => why.push_str(&format!("; {} cannot build {repo} ({error})", host.name)),
        }
    }
    if taken.is_empty() {
        // This Mac always takes a command: nothing else could run it.
        taken.push((Host::local(), None));
    }
    Ok(Candidates {
        hosts: taken,
        why,
        macs: Some(macs),
    })
}

/// Why <host>, which answered <probe>, cannot run a job that builds
/// <macos>, a package part of whose code compiles only for macOS; None when
/// it can: the job builds no such package, or the host is a Mac.
fn needs_mac(host: &Host, probe: &host::Probe, macos: Option<&str>) -> Option<String> {
    let package = macos?;
    (probe.platform.os != crate::host_platform::Os::Mac).then(|| {
        format!(
            "{} runs {}, and this job builds {package}, part of whose code compiles only for macOS (its repo's .build-dirs names it in a `macos` line)",
            host.name,
            probe.platform.os.word()
        )
    })
}

/// Starts `builds <command>` where <choice> says. On a host, that sends
/// <checkout>'s working tree there and claims a worktree, where the job runs
/// <words> (`host_command`, `job_words`), and the job comes back to be run
/// (`finish`, `finish_untimed`). A host that refuses the job (the send or the
/// claim fails there) is recorded as refusing jobs (`remote::start_job`), and
/// the command runs on this Mac instead, saying so on stderr. Returns None
/// when the command runs on this Mac.
pub fn start<'a>(
    places: &'a Places,
    ssh: &'a Ssh,
    choice: Choice,
    checkout: &Checkout,
    command: &str,
    words: Vec<String>,
    env: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Option<Job<'a>>> {
    let Choice::On(host, _, why) = choice else {
        return Ok(None);
    };
    note(format!(
        "builds {command} runs on host {}: {why}",
        host.name
    ));
    // A stop signal during the send or the claim stops the job once its
    // command starts, and the job removes what it left on the host.
    remote::stop_on_signals();
    // The host's setup for a hook's job prepares nothing.
    let request = Request {
        repo: checkout.repo(),
        prepare: if crate::cargo_run::in_hook(env) {
            crate::setup::Prepare::No
        } else {
            crate::setup::Prepare::Yes
        },
        what: What::Working,
        host: None,
        command: words,
    };
    match remote::start_job(places, ssh, &host, &checkout.top, &request)? {
        Start::Started(job) => Ok(Some(*job)),
        Start::Refused(said) => {
            note(format!(
                "host {name} refused the job: {said}\nbuilds {command} runs it on this Mac, and passes over host {name} until a probe finds it answering with git running (`builds health` says what to do)",
                name = host.name
            ));
            Ok(None)
        }
    }
}

/// Runs the started cargo job, passing the output through and giving each
/// line to <watch>, and returns cargo's exit status with how long cargo
/// waited for its file locks there and what cargo used there. A host that
/// stops answering fails the command, naming it.
pub fn finish(
    job: Job,
    watch: &crate::cargo_run_outcome::Watch,
) -> Result<crate::cargo_run::Exited> {
    let host = job.host_name().to_string();
    let (code, lock_wait) = job.run_timing_locks(watch)?;
    answered(&host, code)?;
    let used = match watch.used() {
        Some(Ok(used)) => Some(used),
        Some(Err(why)) => {
            note(format!(
                "builds could not read what cargo used on host {host}: {why}"
            ));
            None
        }
        None => {
            if code == 0 {
                note(format!(
                    "host {host} printed no figures of what cargo used, so this run is not measured: its builds may predate measuring cargo runs"
                ));
            }
            None
        }
    };
    Ok(crate::cargo_run::Exited {
        code,
        lock_wait: Some(lock_wait),
        used,
        units: crate::cargo_run_unit::read_from(watch, Some(&host)),
    })
}

/// Runs a started job whose command builds does not time, passing the output
/// through, and returns its exit status. A host that stops answering fails
/// the command, naming it.
pub fn finish_untimed(job: Job) -> Result<i32> {
    let host = job.host_name().to_string();
    let code = job.run()?;
    answered(&host, code)?;
    Ok(code)
}

/// Fails, naming <host>, when <code> is ssh's own failure: the connection to
/// the host failed while the job ran. cargo and the test programs it runs
/// exit with 0, 1, 101 and the like, never 255.
fn answered(host: &str, code: i32) -> Result<()> {
    if code == SSH_FAILED {
        fail!(
            "ssh to host {host} exited {SSH_FAILED} while the command ran, and the lines above say what ssh printed; nothing ran the command again"
        );
    }
    Ok(())
}

/// A `builds cargo` or `builds lake` run on this Mac that uses another host:
/// cargo or lake runs on the host, so no build process of the run runs here.
/// The run belongs to the checkout its `builds` process runs in.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RemoteRun {
    /// The `builds` process on this Mac.
    pub pid: i32,
    /// The index in <places> of the place that holds the working directory
    /// of the `builds` process.
    #[serde(skip)]
    pub place: usize,
    /// The name of the host.
    pub host: String,
    /// What the run runs there: `cargo` or `lake`.
    pub command: String,
}

/// The `builds` commands that run their build on a host (`start`).
const PLACED: [&str; 2] = ["cargo", "lake"];

/// The `builds cargo` and `builds lake` runs among <processes> that use one
/// of <hosts>: each such `builds` whose working directory is in one of
/// <places> and whose child is an ssh to the host, which names the host's
/// target as one argument (`Ssh::command`). Such a `builds` reaches its host
/// through such a child at every step: it asks the host for its load, sends
/// the job, claims a worktree there, runs its build there and releases the
/// worktree. While it asks several hosts for their load before it picks one,
/// the run uses each of them. Also returns what builds could not read: the
/// arguments of a `builds` process or of a child of such a run that still
/// runs, one line each, since without them builds cannot tell whether a run
/// uses a host.
pub fn remote_runs(
    processes: &Processes,
    places: &[Place],
    hosts: &[Host],
) -> (Vec<RemoteRun>, Vec<String>) {
    let targets: Vec<(&str, &str)> = hosts
        .iter()
        .filter_map(|host| Some((host.target.as_deref()?, host.name.as_str())))
        .collect();
    let mut found = Vec::new();
    let mut unread = Vec::new();
    if targets.is_empty() {
        return (found, unread);
    }
    for process in processes.list.iter().filter(|p| p.name == "builds") {
        let argv = match live_args(process.pid) {
            Ok(Some(argv)) => argv,
            // It ended after the listing: it runs nothing now.
            Ok(None) => continue,
            Err(error) => {
                unread.push(format!(
                    "{error}, so health cannot tell whether it is a `builds cargo` or `builds lake` that uses another host"
                ));
                continue;
            }
        };
        let Some(command) = argv
            .get(1)
            .filter(|command| PLACED.contains(&command.as_str()))
        else {
            continue;
        };
        let Some(place) = place_of_process(places, process.pid) else {
            continue;
        };
        for child in processes.children(process.pid) {
            let argv = match live_args(child.pid) {
                Ok(Some(argv)) => argv,
                Ok(None) => continue,
                Err(error) => {
                    unread.push(format!(
                        "{error}; it is a child of `builds {command}` (pid {}) in {}, so health cannot tell whether that run uses another host",
                        process.pid, places[place].label
                    ));
                    continue;
                }
            };
            for (target, name) in &targets {
                if !argv.iter().skip(1).any(|arg| arg == target) {
                    continue;
                }
                let run = RemoteRun {
                    pid: process.pid,
                    place,
                    host: name.to_string(),
                    command: command.clone(),
                };
                if !found.contains(&run) {
                    found.push(run);
                }
            }
        }
    }
    (found, unread)
}

#[cfg(test)]
#[path = "cargo_place_tests.rs"]
mod tests;
