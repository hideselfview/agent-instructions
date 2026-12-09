//! `builds run [--host H] [--name NAME] -- <command>...`: runs any command
//! that is not a cargo run or an app build as a job in the ledger
//! (reservations.rs) and the host's token pool (token_pool.rs), so that no
//! heavy work runs outside them.
//!
//! The job reserves its place as every job does, which it gets at once unless
//! builds is paused, and joins the token pool of the host it runs on. The
//! command runs under `builds token` (token.rs), so it holds one core token
//! of the job's while it runs, under the nice value every job of an agent
//! runs under, with the reservation's variables (reservations.rs
//! `Reservation::variables`) and the job's FIFO (token_pool_job.rs
//! `variables_of`), and its output and exit status pass through. A stop signal reaches the command's whole process
//! group, and the reservation ends with this process.
//!
//! With no `--host`, or `--host local`, the command runs on this Mac in the
//! folder it was given. With `--host <other>` the command runs in a worktree
//! of that host's clone of the repo this folder is the top of, on a commit of
//! the folder's files (`builds remote run --working`); it reserves and joins
//! on that host.

use std::path::Path;

use crate::args::Args;
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::{LOCAL, Ssh};
use crate::reservations::{Job, Standing};
use crate::tool::Tool;

/// The name of a command's job: the file name of its <program>.
pub fn default_name(program: &str) -> String {
    Path::new(program)
        .file_name()
        .map_or(program.to_string(), |name| {
            name.to_string_lossy().into_owned()
        })
}

/// `builds run`.
pub fn cmd_run(tool: &Tool, ssh: &Ssh, args: &Args) -> Result<()> {
    let usage = || Fail::Message(crate::command::Command::Run.usage_text());
    let words = args.positional();
    let Some(dashes) = words.iter().position(|word| word == "--") else {
        return Err(usage());
    };
    let command = &words[dashes + 1..];
    if dashes != 0 || command.is_empty() {
        return Err(usage());
    }
    let name = match args.value("name")? {
        Some("") => fail!("--name is empty"),
        Some(name) => name.to_string(),
        None => default_name(&command[0]),
    };
    let rule = crate::reservations::Rule::live(&tool.places)?;
    let here = std::env::current_dir().context(|| "reading the working directory".to_string())?;
    let checkout = Checkout::at(&here)?;
    let what = format!("builds run {name}: {}", command.join(" "));
    let standing = Standing::of(
        crate::reservations::priority_of(&tool.places, checkout.as_ref())?,
        false,
    );
    match args.value("host")? {
        None | Some(LOCAL) => run_here(
            tool,
            &Local {
                name: &name,
                command,
                what: &what,
                standing,
                rule,
                here: &here,
            },
        ),
        Some(host) => {
            let Some(checkout) = checkout.filter(|checkout| checkout.top == here) else {
                fail!(
                    "--host {host} runs the command in that host's copy of the repo whose top folder is this one, and {} is no checkout's top folder",
                    here.display()
                );
            };
            run_there(tool, ssh, host, (&what, standing), &checkout, command)
        }
    }
}

/// What a job on this Mac runs, and under what.
struct Local<'a> {
    name: &'a str,
    command: &'a [String],
    what: &'a str,
    standing: Standing,
    /// The live rule the job read when it started.
    rule: crate::reservations::Rule,
    here: &'a Path,
}

/// Reserves the job's place on this Mac, joins this Mac's token pool, and
/// runs its command in its folder.
fn run_here(tool: &Tool, job: &Local) -> Result<()> {
    let say = |words: String| crate::output::note(words);
    let reservation = crate::reservations::reserve_here_as(
        (&tool.places, job.rule),
        Job::Run,
        job.standing,
        (job.what, job.here.to_str()),
        &say,
    )?;
    let tokens = crate::token_pool_job::Tokens::of_env(
        &tool.places.token_pool,
        &|name| std::env::var_os(name),
        crate::token_pool_job::now_ms(),
        job.what,
    )?;
    // The command runs under `builds token`, which holds one of the job's
    // core tokens while it runs.
    let mut start = std::process::Command::new(crate::this_program()?);
    start
        .args(["token", "--"])
        .args(job.command)
        .envs(reservation.variables())
        .envs(tokens.variables());
    crate::output::finish();
    let ran = crate::lock::run_in_group(start, &job.command[0]);
    let code = match ran {
        Ok(crate::lock::Ran::Finished) => 0,
        // Only a takeover of an app build's lock stops a command this way.
        Ok(crate::lock::Ran::Stopped) => {
            unreachable!("a takeover stops only the holder of an app lock")
        }
        Err(Fail::Exit(code)) => code,
        Err(error) => return Err(error),
    };
    if let Some(signal) = crate::lock::stop_signal() {
        crate::output::note(format!(
            "builds run {} stopped on {}",
            job.name,
            crate::lock::signal_name(signal)
        ));
    }
    drop(reservation);
    match code {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

/// Reserves the job's place on <host>, sends it the files of <checkout>, and
/// runs the command there joined to the host's token pool (`builds remote
/// run --working`).
fn run_there(
    tool: &Tool,
    ssh: &Ssh,
    host: &str,
    (what, standing): (&str, Standing),
    checkout: &Checkout,
    command: &[String],
) -> Result<()> {
    let picked = crate::remote::pick_host(
        &tool.places,
        ssh,
        tool.rules.floor_kib,
        Some(host),
        standing,
        (what, checkout.top.to_str()),
        Job::Run,
    )?;
    crate::output::note(picked.why.clone());
    let request = crate::remote::Request {
        repo: checkout.repo(),
        what: crate::remote::What::Working,
        host: Some(host.to_string()),
        command: command.to_vec(),
        prepare: crate::setup::Prepare::Yes,
    };
    match crate::remote::run_picked(&tool.places, ssh, &picked, &checkout.top, request)? {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

#[cfg(test)]
#[path = "adhoc_run_tests.rs"]
mod tests;
