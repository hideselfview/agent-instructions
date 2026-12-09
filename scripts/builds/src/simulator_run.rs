//! `builds simulator run -- <command> [<args>...]`: runs a command outside the
//! repo's app build, such as the tests of builds' iOS shots harness, as a test
//! or shots run of an ios lane runs (app_build.rs): leasing one of this Mac's
//! simulator devices through this Mac's record (reservations.rs), with the
//! device booted and its id in `BUILDS_SIMULATOR` (simulator.rs), and its
//! processes taking their cores from this Mac's token pool (token_pool.rs).
//!
//! The device is of the type the `simulator` line of the `.app-build` of the
//! repo at the current folder names. A repo whose `.app-build` names none,
//! such as agent-instructions, uses the device as app builds left builds'
//! devices.

use std::path::Path;
use std::process::Command;

use crate::fail;
use crate::fail::{Context, Result};
use crate::lock::{Ran, end_on_stop_signals, refuse_when_stopped, run_in_group};
use crate::output::note;
use crate::places::Places;

pub fn cmd_simulator(
    places: &Places,
    system: &crate::system::System,
    args: &crate::args::Args,
) -> Result<()> {
    if args
        .positional()
        .first()
        .is_some_and(|word| word == "devices")
    {
        return crate::simulator_devices::cmd_devices(places, system, args);
    }
    let [_run, _dashes, command, rest @ ..] = args.positional() else {
        fail!("{}", crate::command::Command::Simulator.usage_text());
    };
    let here = std::env::current_dir().context(|| "reading the current folder".to_string())?;
    let device_type = device_type_at(&here)?;
    end_on_stop_signals();
    let what = format!("`builds simulator run` of {command} in {}", here.display());
    let mut run = |script: &str, what: &str| crate::host::output_here(system, script, what);
    let log = crate::simulator_log::Log::new(places, crate::host::LOCAL, &what);
    let local = crate::host::Host::local();
    let Some(reservation) = crate::reservations::reserve(
        places,
        &crate::reservations::Ask {
            request: crate::reservations::Request {
                job: crate::reservations::Job::Simulator,
                things: crate::reservations::Things {
                    simulator: true,
                    ..Default::default()
                },
                standing: crate::reservations::Standing::waits(
                    crate::reservations::Priority::Normal,
                ),
                hosts: &[crate::reservations::Capacity {
                    host: local.name.clone(),
                    cores: local.cores,
                }],
                preferred: None,
            },
            what: &what,
            worktree: None,
            rule: crate::reservations::Rule::live(places)?,
        },
        &|words| note(words),
        // Only a takeover stops a wait early, and nothing takes this run over.
        &|| false,
    )?
    else {
        fail!("the wait for this Mac's simulator devices ended with no lease");
    };
    let device = reservation
        .device()
        .expect("a run in the simulator asks for a device");
    let root = crate::simulator::BuildsRoot::here(&places.root);
    let ready = match &device_type {
        Some(device_type) => crate::simulator::ready(&mut run, &log, &root, &device, device_type)?,
        None => crate::simulator::ready_as_it_is(&mut run, &log, &root, &device)?,
    };
    let udid = match ready {
        Ok(udid) => udid,
        Err(unusable) => fail!(
            "this Mac cannot run the simulator, since {}: `builds host setup local` fixes it",
            unusable.words()
        ),
    };
    note(format!(
        "{command} runs in the simulator device {device} ({udid})"
    ));
    refuse_when_stopped(&format!("readied the simulator for {command}"))?;
    // The command's processes take their cores from this Mac's token pool.
    let tokens = crate::token_pool_job::Tokens::of_env(
        &places.token_pool,
        &|name| std::env::var_os(name),
        crate::token_pool_job::now_ms(),
        &what,
    )?;
    let mut start = Command::new(command);
    start
        .args(rest)
        .env(crate::simulator::VARIABLE, &udid)
        .envs(tokens.variables());
    let ran = run_in_group(start, command);
    let ended = crate::simulator::end_apps(&mut run, &device, &udid);
    if let Err(error) = &ended {
        note(format!(
            "could not end and uninstall the apps in the simulator device {device}: {error}"
        ));
    }
    refuse_when_stopped(&format!("ran {command}"))?;
    match ran? {
        Ran::Finished => ended.context(|| {
            format!("{command} finished, and builds could not end and uninstall the apps in the simulator device {device}")
        }),
        Ran::Stopped => fail!("{command} was stopped for a takeover"),
    }
}

/// The device type that the `.app-build` of the repo at <here> names in its
/// `simulator` lines; None when <here> is in no repo, or its repo has no
/// `.app-build` or names no type. Fails for a repo whose apps name several.
fn device_type_at(here: &Path) -> Result<Option<String>> {
    let Some(checkout) = crate::checkout::Checkout::at(here)? else {
        return Ok(None);
    };
    let file = checkout.top.join(crate::app_config::CONFIG);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let config = crate::app_config::parse_config(&text)?;
    let mut types: Vec<&str> = config
        .simulators
        .iter()
        .map(|(_, device_type)| device_type.as_str())
        .collect();
    types.sort();
    types.dedup();
    match types[..] {
        [] => Ok(None),
        [one] => Ok(Some(one.to_string())),
        _ => fail!(
            "{} names the simulator device types {}, and a run readies a device of one type: run the command in an app build of one of its apps",
            file.display(),
            types.join(", ")
        ),
    }
}

#[cfg(test)]
#[path = "simulator_run_tests.rs"]
mod tests;
