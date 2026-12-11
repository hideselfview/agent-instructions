//! `builds simulator run -- <command> [<args>...]`: runs a command outside
//! Bazel, such as the tests of builds' iOS shots harness: it leases one of this
//! Mac's simulator devices (simulator_lock.rs) and runs the command with the
//! device booted and its id in `BUILDS_SIMULATOR` (simulator.rs). It waits
//! while builds is paused.
//!
//! The device is of the type the `simulator` line of the `.shots` of the repo
//! at the current folder names. A repo whose `.shots` names none, such as
//! agent-instructions, uses a device of builds' as it is.

use std::path::Path;
use std::process::Command;

use crate::fail;
use crate::fail::{Context, Result};
use crate::group_run::{end_on_stop_signals, refuse_when_stopped, run_in_group};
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
    crate::pause::wait_while_paused_here(places)?;
    lower_priority();
    let what = format!("`builds simulator run` of {command} in {}", here.display());
    let mut run = |script: &str, what: &str| crate::host::output_here(system, script, what);
    let log = crate::simulator_log::Log::new(places, crate::host::LOCAL, &what);
    let lease = crate::simulator_lock::lease(
        places,
        crate::simulator_devices::kept_on(places, crate::host::LOCAL)?,
        &what,
    )?;
    let device = lease.device();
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
    let mut start = Command::new(command);
    start.args(rest).env(crate::simulator::VARIABLE, &udid);
    let ran = run_in_group(start, command);
    let ended = crate::simulator::end_apps(&mut run, &device, &udid);
    if let Err(error) = &ended {
        note(format!(
            "could not end and uninstall the apps in the simulator device {device}: {error}"
        ));
    }
    refuse_when_stopped(&format!("ran {command}"))?;
    ran?;
    ended.context(|| {
        format!("{command} finished, and builds could not end and uninstall the apps in the simulator device {device}")
    })
}

/// Lowers this process by `simulator::NICE`, which the command it starts
/// inherits. Says so when the system refuses, since the command then outranks
/// the control processes.
fn lower_priority() {
    // SAFETY: getpriority and setpriority read and set this process's nice
    // value.
    let refused = unsafe {
        let now = libc::getpriority(libc::PRIO_PROCESS, 0);
        libc::setpriority(libc::PRIO_PROCESS, 0, now + crate::simulator::NICE) != 0
    };
    if refused {
        note(format!(
            "builds could not lower its priority by {}: {}",
            crate::simulator::NICE,
            std::io::Error::last_os_error()
        ));
    }
}

/// The device type that the `.shots` of the repo at <here> names in its
/// `simulator` lines; None when <here> is in no repo, or its repo has no
/// `.shots` or names no type. Fails for a repo whose apps name several.
fn device_type_at(here: &Path) -> Result<Option<String>> {
    let Some(checkout) = crate::checkout::Checkout::at(here)? else {
        return Ok(None);
    };
    let file = checkout.top.join(crate::shots_config::FILE);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let types = crate::shots_config::simulator_types(&text)?;
    match &types[..] {
        [] => Ok(None),
        [one] => Ok(Some(one.to_string())),
        _ => fail!(
            "{} names the simulator device types {}, and a run readies a device of one type: a run needs the file to name one",
            file.display(),
            types.join(", ")
        ),
    }
}

#[cfg(test)]
#[path = "simulator_run_tests.rs"]
mod tests;
