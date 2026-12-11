//! What a Mac worker's action gets before the steps every action shares
//! (worker_action.rs):
//!
//! 1. The Xcode that Bazel's local runner would give it. A remote action
//!    carries XCODE_VERSION_OVERRIDE, APPLE_SDK_PLATFORM and
//!    APPLE_SDK_VERSION_OVERRIDE but no DEVELOPER_DIR or SDKROOT, and the
//!    worker's environment is not part of the action's cache key, so every
//!    Mac worker must set both the same way for every action, or a wrong
//!    result enters the shared cache. DEVELOPER_DIR is the installed Xcode
//!    whose build (or, with no build, version) XCODE_VERSION_OVERRIDE names,
//!    else the one xcode-select names; SDKROOT is that Xcode's SDK for the
//!    platform and version. When the action names an Xcode or SDK that is
//!    not installed, the action fails here instead of running against
//!    another one.
//! 2. A failure when the Mac's memory pressure level cannot be read: the
//!    workers' precondition, which declines actions above normal pressure,
//!    refuses nothing then (worker_precondition.rs).
//! 3. For an action whose environment names a simulator device type
//!    (`SIMULATOR_TYPE`), one of the devices builds keeps booted on this Mac
//!    (simulator_lock.rs), leased, booted and of that type (simulator.rs
//!    `ready`), whose id the command gets as `BUILDS_SIMULATOR`. Before the
//!    command runs and when it ends, it ends the device's apps and uninstalls
//!    those that are not Apple's (`end_apps`), so no action sees the apps of
//!    one the worker killed, and then lets the lease go. A failed cleanup
//!    fails the action, naming the device.

use std::ffi::OsString;
use std::path::Path;

use super::{Environment, SIMULATOR_TYPE, Worker, record, required, run_held, value, whole};
use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;
use crate::simulator_lock::Lease;
use crate::system::System;

/// 27.2 and 27.2.0 name the same Xcode.
fn three_part(version: &str) -> String {
    let mut version = version.to_string();
    while version.split('.').count() < 3 {
        version.push_str(".0");
    }
    version
}

/// The Developer folder of the Xcode in <xcodes> that <wanted>, an
/// XCODE_VERSION_OVERRIDE such as `27.2.0.27B52`, names: by its build, or,
/// with no build, by its version. With nothing wanted, the first, which
/// xcode-select names.
pub(super) fn developer_dir(xcodes: &str, wanted: Option<&str>) -> Result<String> {
    let installed = xcodes
        .lines()
        .map(|line| match line.splitn(3, ' ').collect::<Vec<_>>()[..] {
            [build, version, dir] if !dir.is_empty() => Ok((build, version, dir)),
            _ => fail!("NL_XCODES has a line that is not BUILD VERSION DEVELOPER_DIR: {line:?}"),
        })
        .collect::<Result<Vec<_>>>()?;
    let mut installed = installed.into_iter();
    let found = match wanted {
        None => installed.next(),
        // Bazel writes VERSION or VERSION.BUILD, and a build has a letter.
        Some(wanted) => match wanted
            .rsplit('.')
            .next()
            .filter(|last| last.bytes().any(|byte| byte.is_ascii_alphabetic()))
        {
            Some(build) => installed.find(|(installed, _, _)| *installed == build),
            None => installed.find(|(_, version, _)| three_part(version) == three_part(wanted)),
        },
    };
    match (found, wanted) {
        (Some((_, _, dir)), _) => Ok(dir.to_string()),
        (None, Some(wanted)) => {
            fail!("no installed Xcode matches XCODE_VERSION_OVERRIDE={wanted}")
        }
        (None, None) => fail!("NL_XCODES names no Xcode: {xcodes:?}"),
    }
}

/// Sets DEVELOPER_DIR and SDKROOT in <environment> where the action names
/// none, and returns the Developer folder.
fn add_xcode(environment: &mut Environment, xcodes: &str) -> Result<String> {
    let dir = match value(environment, "DEVELOPER_DIR")? {
        Some(dir) => dir.to_string(),
        None => {
            let dir = developer_dir(xcodes, value(environment, "XCODE_VERSION_OVERRIDE")?)?;
            environment.insert("DEVELOPER_DIR".into(), dir.clone().into());
            dir
        }
    };
    if value(environment, "SDKROOT")?.is_none()
        && let Some(platform) = value(environment, "APPLE_SDK_PLATFORM")?
    {
        // Bazel names no version for a platform's default SDK.
        let version = value(environment, "APPLE_SDK_VERSION_OVERRIDE")?.unwrap_or_default();
        let sdk =
            format!("{dir}/Platforms/{platform}.platform/Developer/SDKs/{platform}{version}.sdk");
        if !Path::new(&sdk).is_dir() {
            fail!("no SDK at {sdk}");
        }
        environment.insert("SDKROOT".into(), sdk.into());
    }
    Ok(dir)
}

/// The device an action runs in, leased until this drops.
struct Simulator<'a> {
    places: &'a Places,
    system: &'a System,
    developer_dir: String,
    lease: Lease,
    udid: String,
}

/// Runs <script> on this Mac for the simulator, with the action's Xcode and
/// the home folder, which the worker gives no action.
fn script_runner<'a>(
    places: &'a Places,
    system: &'a System,
    developer_dir: &'a str,
) -> impl FnMut(&str, &str) -> Result<String> + 'a {
    move |script: &str, what: &str| {
        let mut command = system.sh(script);
        command
            .env("HOME", &places.home)
            .env("DEVELOPER_DIR", developer_dir);
        crate::host::output_of(command, what).map_err(crate::fail::Fail::Message)
    }
}

impl<'a> Simulator<'a> {
    /// Leases a booted device of <device_type>, with the Xcode in
    /// <developer_dir>.
    fn lease(
        places: &'a Places,
        system: &'a System,
        developer_dir: String,
        count: usize,
        device_type: &str,
    ) -> Result<Simulator<'a>> {
        let lease = crate::simulator_lock::lease(places, count, "a Bazel test action")?;
        let log = crate::simulator_log::Log::new(places, crate::host::LOCAL, "a Bazel test action");
        let ready = crate::simulator::ready(
            &mut script_runner(places, system, &developer_dir),
            &log,
            &crate::simulator::BuildsRoot::here(&places.root),
            &lease.device(),
            device_type,
        )?;
        let udid = match ready {
            Ok(udid) => udid,
            Err(unusable) => fail!(
                "this Mac cannot run the simulator, since {}: `builds host setup local` fixes it",
                unusable.words()
            ),
        };
        let simulator = Simulator {
            places,
            system,
            developer_dir,
            lease,
            udid,
        };
        // An action the worker killed ended none of its apps.
        simulator.end_apps()?;
        Ok(simulator)
    }

    /// Ends the device's apps and uninstalls those that are not Apple's.
    fn end_apps(&self) -> Result<()> {
        let device = self.lease.device();
        crate::simulator::end_apps(
            &mut script_runner(self.places, self.system, &self.developer_dir),
            &device,
            &self.udid,
        )
        .context(|| {
            format!(
                "could not end and uninstall the apps in the simulator device {device} ({})",
                self.udid
            )
        })
    }
}

/// The processes of this process's group, itself among them.
fn group_processes() -> Result<Vec<i32>> {
    // `PROC_PGRP_ONLY` of <sys/proc_info.h>.
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = [0 as libc::pid_t; 4096];
    // SAFETY: <pids> is writable for the size given.
    let size = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            libc::getpgrp() as u32,
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(&pids) as libc::c_int,
        )
    };
    // The group holds this process, so an empty list is a failure too.
    if size <= 0 {
        fail!(
            "could not list the action's processes: {}",
            std::io::Error::last_os_error()
        );
    }
    let count = size as usize / std::mem::size_of::<libc::pid_t>();
    Ok(pids[..count].to_vec())
}

/// The sum, in bytes, of the memory in use (procs.rs `memory_in_use`) of the
/// processes of this process's group but itself.
pub(super) fn group_memory() -> Result<u64> {
    let me = std::process::id() as i32;
    let others: Vec<i32> = group_processes()?
        .into_iter()
        .filter(|pid| *pid != 0 && *pid != me)
        .collect();
    Ok(crate::procs::memory_in_use(&others)?.values().sum())
}

/// Runs the action <command> in <environment>, the action's own with what the
/// worker's config adds, and returns the command's exit status.
pub(super) fn act(
    places: &Places,
    system: &System,
    mut environment: Environment,
    command: &[OsString],
) -> Result<u8> {
    let worker = Worker::of(&environment)?;
    let xcodes = required(&environment, "NL_XCODES")?.to_string();
    let simulators = whole(
        required(&environment, "NL_SIMULATORS")?,
        "NL_SIMULATORS",
        "devices",
    )?;
    let developer_dir = add_xcode(&mut environment, &xcodes)?;
    let simulator = match value(&environment, SIMULATOR_TYPE)? {
        Some(device_type) => Some(Simulator::lease(
            places,
            system,
            developer_dir,
            simulators,
            device_type,
        )?),
        None => None,
    };
    if let Some(simulator) = &simulator {
        environment.insert(
            crate::simulator::VARIABLE.into(),
            simulator.udid.clone().into(),
        );
    }
    let ran = run_held(&worker, environment, command);
    // The device is cleaned up however the command went.
    // The lease goes once the device is clean again.
    let cleaned = simulator.map_or(Ok(()), |simulator| simulator.end_apps());
    let ran = match ran {
        Ok(ran) => ran,
        Err(error) => {
            if let Err(cleanup) = cleaned {
                note(cleanup.text());
            }
            return Err(error);
        }
    };
    let status = match cleaned {
        Ok(()) => ran.status,
        Err(error) => {
            note(error.text());
            ran.status.max(1)
        }
    };
    record(&worker, command, &ran, status)?;
    Ok(status)
}

/// Runs the action <command> in <environment> on this Mac.
pub(super) fn start(
    environment: Environment,
    system: Result<System>,
    command: &[OsString],
) -> Result<u8> {
    // The worker gives no action a HOME, and the places builds keeps things
    // in start from it. The command gets none either, since it gets
    // <environment>, read before.
    if std::env::var_os("HOME").is_none() {
        let Some(home) = std::env::home_dir() else {
            fail!("this account has no home folder");
        };
        // SAFETY: no other thread runs yet, so none reads the environment
        // while set_var writes it.
        unsafe { std::env::set_var("HOME", home) };
    }
    let mut places = Places::from_env()?;
    places.root = required(&environment, "NL_BUILD_ROOT")?.into();
    // The precondition refuses nothing on a level it cannot read.
    crate::host_memory::here()?;
    act(&places, &system?, environment, command)
}
