//! The daemon's health runs for the coordinators: every 5 minutes it runs
//! `builds health --to-coordinators` (health.rs), which sends each project's
//! coordinator the report when something needs action (coordinator.rs).
//! health judges how long work has waited, so the time between reports is
//! what the schedule sets, and no event stands for it.
//!
//! Each run is a child process of this builds program, with its own clock and
//! its own reading of the stores, as a run the person starts in a terminal:
//! the child gets none of the variables that name an agent's session, which
//! the daemon has when an agent's command started it. The child writes its
//! output to the daemon's log. A run that is still going when the next one is
//! due is stopped, and the log says so.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

use crate::fail::{Context, Result};
use crate::output::note;

/// How often the daemon sends the coordinators the health report.
pub const EVERY: Duration = Duration::from_secs(5 * 60);

/// The variables that name the agent session a builds process runs for.
const SESSION_VARIABLES: [&str; 6] = [
    crate::ack::agent::VARIABLE,
    crate::ack::SESSION,
    crate::ack::agent::CODEX_SESSION,
    crate::ack::agent::CODEX_THREAD,
    crate::ack::agent::MESSAGING_SOCKET,
    crate::ack::agent::MESSAGING_TOKEN,
];

/// The command of one run of <program>.
fn command(program: &std::path::Path) -> Result<Command> {
    let mut command = Command::new(program);
    command.args(["health", "--to-coordinators"]);
    for variable in SESSION_VARIABLES {
        command.env_remove(variable);
    }
    command
        .stdin(Stdio::null())
        .stdout(crate::output::stderr_for_child()?)
        .stderr(crate::output::inherit());
    Ok(command)
}

/// Waits for <child> until <limit>, and stops it when it runs past.
fn finish(mut child: Child, limit: Duration) -> Result<()> {
    match child
        .wait_timeout(limit)
        .context(|| "waiting for the health run".to_string())?
    {
        Some(status) if status.success() => Ok(()),
        Some(status) => {
            note(format!(
                "the health run for the coordinators ended with {status}"
            ));
            Ok(())
        }
        None => {
            child
                .kill()
                .context(|| "stopping the health run".to_string())?;
            child
                .wait()
                .context(|| "waiting for the stopped health run".to_string())?;
            note(format!(
                "builds stopped the health run for the coordinators, which ran past {} minutes",
                limit.as_secs() / 60
            ));
            Ok(())
        }
    }
}

/// Starts the thread that runs `builds health --to-coordinators` with
/// <program> every `EVERY`, the first run at once.
pub fn start(program: std::path::PathBuf) -> Result<()> {
    std::thread::Builder::new()
        .name("builds-coordinators".into())
        .spawn(move || {
            loop {
                let started = Instant::now();
                let ran = command(&program).and_then(|mut command| {
                    let child = command
                        .spawn()
                        .context(|| format!("starting {}", program.display()))?;
                    finish(child, EVERY)
                });
                if let Err(error) = ran {
                    note(format!(
                        "the health run for the coordinators failed: {}",
                        error.text()
                    ));
                }
                std::thread::sleep(EVERY.saturating_sub(started.elapsed()));
            }
        })
        .context(|| "starting a thread".to_string())?;
    Ok(())
}
