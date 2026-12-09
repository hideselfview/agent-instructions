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
//! folder it was given, and its meter (step_meter.rs) records what it used
//! under its name when it exits with status 0 (run_usage.sql). With
//! `--host <other>` the command runs in a worktree of that host's clone of
//! the repo this folder is the top of, on a commit of the folder's files
//! (`builds remote run --working`); it reserves and joins on that host, and nothing is
//! recorded, since the host's meter measures cargo runs and app build steps
//! only.

use std::path::Path;

use crate::args::Args;
use crate::cargo_run_usage::{Metered, Used};
use crate::checkout::Checkout;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::{LOCAL, Ssh};
use crate::places::Places;
use crate::reservations::{Job, Standing};
use crate::tool::Tool;

/// The name a command is recorded under: the file name of its <program>.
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
                checkout: checkout.as_ref(),
                project: args.value("project")?,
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
    checkout: Option<&'a Checkout>,
    project: Option<&'a str>,
}

/// Reserves the job's place on this Mac, joins this Mac's token pool, runs
/// its command in its folder, and records what it used.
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
    let started_at = crate::app_timing::now();
    let metered = Metered::start(crate::step_meter::Watch {
        root: std::process::id() as i32,
        step: crate::step_meter::StepId::of_job(reservation.id()),
        simulator: None,
        gradle: false,
        since: started_at,
    })?;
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
    let used = match metered.finish() {
        Ok(used) => Some(used),
        Err(error) => {
            crate::output::note(format!(
                "builds could not measure what the command used: {}",
                error.text()
            ));
            None
        }
    };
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
    } else if code == 0
        && let Some(used) = &used
    {
        record_under(&tool.places, job, used, started_at);
    }
    drop(reservation);
    match code {
        0 => Ok(()),
        code => Err(Fail::Exit(code)),
    }
}

/// Records what the job used in the store of the project its folder is in;
/// says so when it cannot, since the job has run.
fn record_under(places: &Places, job: &Local, used: &Used, started_at: i64) {
    let recorded = (|| -> Result<bool> {
        let Some(checkout) = job.checkout else {
            return Ok(false);
        };
        let Some(path) = crate::lists::store::database_of(places, checkout, job.project)? else {
            return Ok(false);
        };
        crate::run_usage::record(&path, job.name, started_at, used)?;
        Ok(true)
    })();
    match recorded {
        Ok(true) => {}
        Ok(false) => crate::output::note(format!(
            "builds recorded nothing of what {} used: {} is in no project's repo",
            job.name,
            job.here.display()
        )),
        Err(error) => crate::output::note(format!(
            "builds could not record what {} used: {}",
            job.name,
            error.text()
        )),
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
