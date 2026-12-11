//! `builds fix`: the fixes builds makes on its own, each one a step that needs
//! no judgment call. The dashboard's daemon runs it every 5 minutes
//! (daemon/fixes.rs). It releases idle claims, brings the main checkouts
//! forward, closes review landings with nothing left to land, tells the judges
//! of findings that wait, starts a prune on a host under the free-disk floor,
//! deletes the run folders and the Bazel invocations' files of ended runs,
//! restarts an fseventsd that holds over 1 GiB (fseventsd.rs), loads the cleanup
//! service's job again when launchd cannot start it (cleanup_service.rs `repair`), stops processes
//! whose caller is gone, releases claims on worktrees that
//! stood still, loads again each NativeLink server or worker job that launchd
//! has loaded with no process (nativelink_service.rs `revive`), tells the
//! person of a system dialog that keeps a Mac's display worker from the
//! actions that wait in NativeLink's queue for a display (`ask_for_dialogs`),
//! and puts the stack question for a missing UI test setting. Each fix writes
//! one line to the log (`fix_log`). A host that does not answer, a host whose
//! git fails and a worktree with uncommitted work stay as they are, since they
//! need a person.
//! `builds fix --stop-junk` also stops the junk agent shells and the zombie
//! processes of a host that nothing else stops.

use crate::checkout::parallel_map;
use crate::fail::{Context, Fail, Result};
use crate::fix_log::routine;
use crate::health::{ClaudeSessions, Scanned};
use crate::lists::store::stores;
use crate::tool::Tool;

/// `builds fix [--stop-junk]`.
pub fn cmd_fix(tool: &Tool, args: &crate::args::Args) -> Result<()> {
    tool.places.require_volume()?;
    if args.switch("stop-junk") {
        return stop_junk(tool);
    }
    let mut timing = crate::fix_timing::Timing::start("fix");
    fix_pass(tool, &mut timing)?;
    crate::fix_ran::write(&tool.places.home, tool.now)?;
    if let Some(line) = timing.slow_line() {
        crate::output::note(line);
    }
    Ok(())
}

/// Stops the junk shells and the processes that exceed a host's limit, from
/// the shells that run now and never from the daemon's last reading. Exits 1
/// when one did not stop.
fn stop_junk(tool: &Tool) -> Result<()> {
    let (mut lines, mut failed) =
        crate::shells::stop(&crate::health::current_shells(tool)?, &tool.places)?;
    if lines.is_empty() {
        crate::output::say("no junk shells");
    }
    let (zombie_lines, zombie_failed) = crate::proc_limit::stop(&tool.ssh(), tool.places.uid)?;
    lines.extend(zombie_lines);
    failed += zombie_failed;
    for line in lines {
        crate::output::say(line);
    }
    if failed == 0 {
        Ok(())
    } else {
        Err(Fail::Exit(1))
    }
}

/// Logs each of <lines>.
fn log(tool: &Tool, lines: &[String]) {
    for line in lines {
        routine(&tool.places.home, tool.now, line);
    }
}

/// Counts the actions that ask for a display in NativeLink's queue, and
/// brings the dialog questions and the person's notifications up to date
/// with what <scans> show of each Mac's dialogs (host_dialog.rs `reconcile`):
/// a dialog on a Mac keeps its display worker from every such action. A
/// scheduler that does not answer changes nothing, and says so.
fn ask_for_dialogs(
    tool: &Tool,
    scans: &[(
        crate::host::Host,
        std::result::Result<crate::host_scan::Scan, String>,
    )],
) -> Result<()> {
    let queued = match crate::nativelink_queue::read(
        std::net::Ipv4Addr::LOCALHOST,
        crate::nativelink_service::WORKER_PORT,
    ) {
        Ok(queued) => queued,
        Err(error) => {
            crate::output::note(format!(
                "could not read which actions wait for a display: {}",
                error.text()
            ));
            return Ok(());
        }
    };
    let waiting = queued
        .iter()
        .filter(|action| action.asks_for_display())
        .count();
    let loaded = crate::lists::store::load_all(&tool.places).map_err(Fail::Message)?;
    crate::host_dialog::reconcile(
        &tool.places,
        &loaded,
        &crate::host_dialog::observations_of(scans),
        waiting,
        tool.now,
        &|notice| crate::host_dialog::post(&tool.system, notice),
    )
}

/// Runs every fix, in the order that lets a later one read what an earlier
/// one left.
fn fix_pass(tool: &Tool, timing: &mut crate::fix_timing::Timing) -> Result<()> {
    match crate::fixes::release_idle_claims(tool) {
        Ok((released, failed)) => {
            log(tool, &released);
            for line in failed {
                crate::output::note(line);
            }
        }
        Err(error) => crate::output::note(format!(
            "Builds could not check which claims it can release. {}",
            error.text()
        )),
    }
    timing.done("release idle claims");
    match crate::fixes::forward_main_checkouts(tool) {
        Ok(lines) => log(tool, &lines),
        Err(error) => crate::output::note(format!(
            "could not bring the main checkouts forward: {}",
            error.text()
        )),
    }
    match crate::fixes::close_dead_reviews(tool) {
        Ok(lines) => log(tool, &lines),
        Err(error) => crate::output::note(format!(
            "could not check which reviews have nothing left to land: {}",
            error.text()
        )),
    }
    timing.done("forward mains, close reviews");
    // Before the prune of a host under the floor, which asks this job to run.
    let cleanup_job = match crate::cleanup_service::repair(&tool.places, &tool.system) {
        Ok(None) => Ok(()),
        Ok(Some(line)) => {
            log(tool, std::slice::from_ref(&line));
            Err(Fail::Message(line))
        }
        Err(error) => {
            let said = format!(
                "Builds could not repair the cleanup service: {}",
                error.text()
            );
            crate::output::note(&said);
            Err(Fail::Message(said))
        }
    };
    timing.done("repair the cleanup service");
    let projects = stores(&tool.places);
    let running: ClaudeSessions =
        crate::claude_sessions::running_now(&tool.places.claude_sessions());
    match &projects {
        Ok(stores) => log(tool, &crate::fixes::tell_judges(tool, stores, &running)),
        Err(error) => crate::output::note(format!(
            "Builds could not check which projects need a judge. {error}"
        )),
    }
    timing.done("tell judges");
    let loaded = crate::health::project_lists(&projects);
    let mut health = crate::health::report_health(tool, &loaded, timing)?;
    let ssh = tool.ssh();
    let hosts = crate::host::all(&tool.places)?;
    // Read before the scans, so a job that a process here started after this
    // reading counts as running (job_claim.rs).
    let holders = crate::job_claim::Holders::read()?;
    let (progress, (scans, probes)): (_, (Vec<_>, Vec<_>)) = std::thread::scope(|scope| {
        let progress =
            scope.spawn(|| crate::worktree_movement::Progress::read(&tool.places, &loaded));
        let scans = parallel_map(&hosts, |host| {
            (
                crate::host_scan::read(&ssh, host, &tool.places),
                crate::host::probe(&ssh, host),
            )
        })
        .into_iter()
        .unzip();
        (
            progress
                .join()
                .expect("reading the progress does not panic"),
            scans,
        )
    });
    timing.done("scan and probe hosts");
    log(
        tool,
        &crate::fixes::fix_hosts(
            &hosts,
            &probes,
            tool.rules.floor_kib,
            &crate::fixes::Fixes {
                prune: &|| match crate::cleanup::ask(&tool.places, &tool.system) {
                    Ok(crate::cleanup::Asked::Started) => Ok(()),
                    Ok(crate::cleanup::Asked::AlreadyRunning) => {
                        Err(crate::cleanup::BUSY.to_string())
                    }
                    Err(fault) => Err(fault.text()),
                },
            },
        ),
    );
    timing.done("fix hosts");
    let answering: Vec<_> = hosts
        .iter()
        .zip(&probes)
        .filter(|(_, probe)| probe.is_ok())
        .map(|(host, _)| host.clone())
        .collect();
    log(
        tool,
        &crate::fseventsd::fix_hosts(&answering, &|host, script| {
            crate::host::output_at(
                &ssh,
                host,
                script,
                &format!("the fseventsd script on {}", crate::host::place(&host.name)),
            )
        }),
    );
    timing.done("restart a big fseventsd");
    log(
        tool,
        &crate::nativelink_service::revive(&ssh, &hosts, &probes),
    );
    timing.done("revive NativeLink jobs");
    for (host, probe) in hosts.iter().zip(&probes) {
        if probe.is_err() {
            continue;
        }
        let place = crate::host::place(&host.name);
        match crate::run_tmp::sweep(&tool.places, &ssh, host, &holders) {
            Ok(swept) => {
                for folder in swept.deleted {
                    routine(
                        &tool.places.home,
                        tool.now,
                        format!(
                            "deleted the temporary folder {folder} on {place}: the run that made it ended"
                        ),
                    );
                }
                for error in swept.undeleted {
                    routine(&tool.places.home, tool.now, error);
                }
                for entry in swept.unexpected {
                    routine(
                        &tool.places.home,
                        tool.now,
                        format!(
                            "{place} has an entry in its run folders that no run of builds made: {entry}"
                        ),
                    );
                }
            }
            Err(fault) => crate::output::note(fault.text()),
        }
    }
    match crate::bazel::sweep(&tool.places, &holders) {
        Ok(swept) => {
            for file in swept.deleted {
                routine(
                    &tool.places.home,
                    tool.now,
                    format!("deleted the invocation file {file}: the run that made it ended"),
                );
            }
            for error in swept.undeleted {
                routine(&tool.places.home, tool.now, error);
            }
            for entry in swept.unexpected {
                routine(
                    &tool.places.home,
                    tool.now,
                    format!(
                        "the invocations' folder has a file that names no run of builds: {entry}"
                    ),
                );
            }
        }
        Err(fault) => crate::output::note(fault.text()),
    }
    timing.done("sweep run folders");
    let scans: Vec<_> = hosts.iter().cloned().zip(scans).collect();
    ask_for_dialogs(tool, &scans).context(|| {
        "telling you of a dialog that keeps actions that ask for a display waiting, or closing its question"
            .to_string()
    })?;
    timing.done("dialogs over display actions");
    let orphans = crate::orphans::find(&scans, &holders);
    let scanned = Scanned {
        scans,
        holders,
        at: tool.now,
    };
    let stops = crate::fixes::stop_orphans(orphans, &|host, script| {
        crate::host::output_at(
            &ssh,
            host,
            script,
            &format!("the stop script on {}", crate::host::place(&host.name)),
        )
    });
    log(tool, &stops);
    timing.done("stop orphans");
    crate::worktree_movement::append(&mut health, &progress, &scanned);
    match crate::fixes::release_stalled_claims(tool, &health) {
        Ok(lines) => log(tool, &lines),
        Err(error) => log(
            tool,
            &[format!(
                "could not check which idle claims hold nothing: {}",
                error.text()
            )],
        ),
    }
    timing.done("release stalled claims");
    let installed = crate::host_installed::read_all_installed(&tool.places, &ssh, &hosts);
    crate::host_setting_stack::reconcile(&tool.places, &installed, tool.now).context(|| {
        "putting a missing UI test setting on the stack, or closing its question".to_string()
    })?;
    timing.done("stack UI test settings");
    // After every other fix ran, so that the dashboard's report of this run's
    // failure does not hide them.
    cleanup_job
}
