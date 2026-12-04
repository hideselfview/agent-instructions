//! The daemon's health runs for the coordinators: every 5 minutes it runs
//! `builds health --to-coordinators` (health.rs), which sends each project's
//! coordinator the report when something needs action (coordinator.rs), and
//! records when it sent one (`health_new::write_sent_at`). A daemon that
//! restarts waits until 5 minutes after the newest such record.
//! health judges how long work has waited, so the time between reports is
//! what the schedule sets, and no event stands for it.
//!
//! Each run is a child process of this builds program, with its own clock and
//! its own reading of the stores, as a run the person starts in a terminal:
//! the child gets none of the variables that name an agent's session, which
//! the daemon has when an agent's command started it. The child writes its
//! output to the daemon's log. A run that is still going when the next one is
//! due is stopped. The dashboard shows why the last run failed, since then a
//! coordinator may have missed its report (`Model::record_coordinator_reports`).

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wait_timeout::ChildExt;

use super::model::Model;
use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;

/// How often the daemon sends the coordinators the health report.
pub const EVERY: Duration = Duration::from_secs(5 * 60);

/// How long the daemon waits before its first run: until `EVERY` after the
/// newest report that went out (<sent_at>), so that a daemon that restarts
/// sends no report out of turn. None when no report went out: the run is at
/// once. <now> and <sent_at> are seconds since 1970.
fn first_wait(sent_at: Option<i64>, now: i64) -> Duration {
    sent_at.map_or(Duration::ZERO, |sent| {
        let due = sent.saturating_add(EVERY.as_secs() as i64);
        Duration::from_secs(due.saturating_sub(now).clamp(0, EVERY.as_secs() as i64) as u64)
    })
}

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

/// Waits for <child> until <limit>, and stops it when it runs past. Fails
/// when the run fails or runs past.
fn finish(mut child: Child, limit: Duration) -> Result<()> {
    match child
        .wait_timeout(limit)
        .context(|| "waiting for the health run".to_string())?
    {
        Some(status) if status.success() => Ok(()),
        Some(status) => fail!(
            "`builds health --to-coordinators` ended with {status}; the daemon's log has its output"
        ),
        None => {
            child
                .kill()
                .context(|| "stopping the health run".to_string())?;
            child
                .wait()
                .context(|| "waiting for the stopped health run".to_string())?;
            fail!(
                "builds stopped `builds health --to-coordinators`, which ran past {} minutes",
                limit.as_secs() / 60
            )
        }
    }
}

/// Runs `builds health --to-coordinators` with <program> once.
fn run_once(program: &std::path::Path) -> Result<()> {
    let child = command(program)?
        .spawn()
        .context(|| format!("starting {}", program.display()))?;
    finish(child, EVERY)
}

/// Starts the thread that runs `builds health --to-coordinators` with
/// <program> every `EVERY`, the first run `EVERY` after the last report that
/// went out (<home>'s record, which survives a restart of the daemon), and
/// records in <model> how each run ended.
pub fn start(
    program: std::path::PathBuf,
    home: std::path::PathBuf,
    model: Arc<Model>,
) -> Result<()> {
    let sent_at = crate::health_new::newest_sent_at(&home)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    let wait = first_wait(sent_at, now);
    std::thread::Builder::new()
        .name("builds-coordinators".into())
        .spawn(move || {
            std::thread::sleep(wait);
            loop {
                let started = Instant::now();
                let failure = run_once(&program).err().map(|error| {
                    let text = format!(
                        "The health run for the coordinators failed, so a coordinator may have missed its report: {}",
                        error.text()
                    );
                    note(&text);
                    text
                });
                model.record_coordinator_reports(failure);
                std::thread::sleep(EVERY.saturating_sub(started.elapsed()));
            }
        })
        .context(|| "starting a thread".to_string())?;
    Ok(())
}

#[cfg(test)]
#[path = "coordinators_tests.rs"]
mod tests;
