//! `builds run [--cores N] [--memory SIZE] [--host H] [--name NAME] -- <command>...`:
//! runs any command that is not a cargo run or an app build as a job in the
//! ledger (reservations.rs), so that no heavy work runs outside admission.
//!
//! The job books cores and memory as every job does and waits for room. It
//! books what `--cores` and `--memory` say, else what the latest measured
//! runs of the command's name used (bookings.rs `run_use`); a name with no
//! measured run needs both flags, since builds has no size to book by hand.
//! The command runs under `builds token --count N` (token.rs), N being
//! `--cores`, or 1, so it holds that many core tokens while it runs, under
//! the nice value every job of an agent runs under,
//! with the reservation's variables (reservations.rs `Reservation::variables`),
//! and its output and exit status pass through. A stop signal reaches the
//! command's whole process group, and the booking ends with this process.
//!
//! With no `--host`, or `--host local`, the command runs on this Mac in the
//! folder it was given, and its meter (step_meter.rs) records what it used
//! under its name when it exits with status 0 (run_usage.sql). With
//! `--host <other>` the command runs in a worktree of that host's clone of
//! the repo this folder is the top of, on a commit of the folder's files
//! (`builds remote run --working`); it books on that host, and nothing is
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
use crate::reservations::{Booking, Job, Standing};
use crate::tool::Tool;

/// The cores and memory a `builds run` job books.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Weight {
    pub booking: Booking,
    pub memory: u64,
}

/// What the flags of a `builds run` give.
pub struct Flags {
    pub cores: Option<Booking>,
    pub memory: Option<u64>,
}

/// The weight of the job named <name>: each of the flags' numbers, else what
/// the latest measured runs of <name> used. Fails, naming what is missing,
/// when a number has neither.
pub fn weight(
    (places, rule): (&Places, &crate::reservations::Rule),
    name: &str,
    flags: Flags,
) -> Result<Weight> {
    let measured = match (&flags.cores, flags.memory) {
        (Some(_), Some(_)) => None,
        _ => crate::bookings::run_use(places, name, rule.booking_percentile)?,
    };
    let booking = match (flags.cores, &measured) {
        (Some(booking), _) => booking,
        (None, Some(measured)) => Booking::measured(&measured.busy),
        (None, None) => return Err(unmeasured(name, "--cores N")),
    };
    let memory = match (flags.memory, &measured) {
        (Some(memory), _) => memory,
        (None, Some(measured)) => measured.peak_bytes,
        (None, None) => return Err(unmeasured(name, "--memory SIZE")),
    };
    Ok(Weight { booking, memory })
}

fn unmeasured(name: &str, flag: &str) -> Fail {
    Fail::Message(format!(
        "`builds run` has no measured run of {name:?} to book from: pass {flag}, or --name with the name of a command that has measured runs"
    ))
}

/// The bytes <text> names, a whole number of M or G (`512M`, `2G`), as
/// `--memory` gives it.
pub fn memory_bytes(text: &str) -> Result<u64> {
    Ok(crate::manifest::cap_kib(text, "--memory")? * 1024)
}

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
    let flags = Flags {
        cores: Booking::of_flag(args, false)?,
        memory: args.value("memory")?.map(memory_bytes).transpose()?,
    };
    // The command takes as many core tokens as --cores says, 1 without it.
    let tokens = Booking::of_flag(args, false)?.map_or(1, |booking| booking.cores);
    let rule = crate::reservations::Rule::live(&tool.places)?;
    let weight = weight((&tool.places, &rule), &name, flags)?;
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
            ssh,
            &Local {
                name: &name,
                command,
                what: &what,
                standing,
                weight: &weight,
                tokens,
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
            run_there(
                tool, ssh, host, &what, standing, &weight, &checkout, command,
            )
        }
    }
}

/// What a job on this Mac runs, and under what.
struct Local<'a> {
    name: &'a str,
    command: &'a [String],
    what: &'a str,
    standing: Standing,
    weight: &'a Weight,
    /// The core tokens the command holds while it runs (token.rs).
    tokens: u32,
    /// The live rule the job read when it started.
    rule: crate::reservations::Rule,
    here: &'a Path,
    checkout: Option<&'a Checkout>,
    project: Option<&'a str>,
}

/// Books the job on this Mac, runs its command in its folder, and records
/// what it used.
fn run_here(tool: &Tool, ssh: &Ssh, job: &Local) -> Result<()> {
    let say = |words: String| crate::output::note(words);
    let reservation = crate::reservations::reserve_here_as(
        (&tool.places, job.rule),
        ssh,
        (Job::Run, job.weight.memory),
        job.standing,
        (job.what, job.here.to_str()),
        &job.weight.booking,
        &say,
    )?;
    say(format!(
        "booked {} and {} from {}",
        crate::text::counted(reservation.cores() as usize, "core", "cores"),
        crate::text::human_bytes(job.rule.job_booking(job.weight.memory)),
        job.weight.booking.from
    ));
    let started_at = crate::app_timing::now();
    let metered = Metered::start(crate::step_meter::Watch {
        root: std::process::id() as i32,
        step: crate::step_meter::StepId::of_job(reservation.id()),
        simulator: None,
        gradle: false,
        since: started_at,
    })?;
    // The command runs under `builds token`, which holds its core tokens.
    let mut start = std::process::Command::new(crate::this_program()?);
    start
        .args(["token", "--count", &job.tokens.to_string(), "--"])
        .args(job.command)
        .envs(reservation.variables());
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

/// Books the job on <host>, sends it the files of <checkout>, and runs the
/// command there (`builds remote run --working`).
#[allow(clippy::too_many_arguments)]
fn run_there(
    tool: &Tool,
    ssh: &Ssh,
    host: &str,
    what: &str,
    standing: Standing,
    weight: &Weight,
    checkout: &Checkout,
    command: &[String],
) -> Result<()> {
    let picked = crate::remote::pick_host_for(
        &tool.places,
        ssh,
        tool.rules.floor_kib,
        Some(host),
        standing,
        (what, checkout.top.to_str()),
        (&weight.booking, Job::Run, weight.memory),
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
