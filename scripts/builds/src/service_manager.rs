//! launchd, which runs builds' jobs on each Mac: the cleanup service
//! (cleanup_service.rs) and the NativeLink service (nativelink_service.rs).
//! One `Manager` reads, stops and starts the job of one label.

use std::path::Path;

use crate::fail;
use crate::fail::{Context, Result};
use crate::system::{Program, System};

/// launchctl's exit code when the domain has no service of the label.
const NO_SUCH_SERVICE: i32 = 113;

/// launchd's job of one label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Manager {
    pub label: &'static str,
}

impl Manager {
    /// What launchd says about the job, or None when it has not loaded the
    /// job. <uid> is the user's, and <system> runs launchctl. Fails when
    /// launchctl fails for any other reason, such as a gui domain it cannot
    /// reach over ssh, since the job may then still run.
    pub fn read_job(self, system: &System, uid: u32) -> Result<Option<Job>> {
        let service = format!("gui/{uid}/{}", self.label);
        let output = system
            .command(Program::Launchctl)?
            .args(["print", &service])
            .output()
            .context(|| "running launchctl".to_string())?;
        match output.status.code() {
            Some(0) => parse_job(&String::from_utf8_lossy(&output.stdout)).map(Some),
            Some(NO_SUCH_SERVICE) => Ok(None),
            _ => fail!(
                "launchctl print {service} failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        }
    }

    /// Stops the job, which launchd has loaded, and returns once launchd no
    /// longer lists it: launchd's `bootstrap` of the same job right after a
    /// `bootout` fails with an input/output error.
    pub fn stop(self, system: &System, uid: u32) -> Result<()> {
        // Another install may stop the job between the caller's read of it
        // and this bootout, which then fails with "No such process": the job
        // is stopped, as this call meant, so only a job that is still loaded
        // makes it fail.
        run(
            system,
            Program::Launchctl,
            &["bootout", &format!("gui/{uid}/{}", self.label)],
        )
        .or_else(|failure| match self.read_job(system, uid)? {
            None => Ok(()),
            Some(_) => Err(failure),
        })?;
        let start = std::time::Instant::now();
        while self.read_job(system, uid)?.is_some() {
            if start.elapsed() > std::time::Duration::from_secs(10) {
                fail!(
                    "launchd still lists {} 10 seconds after builds stopped it",
                    self.label
                );
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        Ok(())
    }

    /// Loads the job from its file and starts it.
    pub fn start(self, system: &System, uid: u32, job_file: &Path) -> Result<()> {
        run(
            system,
            Program::Launchctl,
            &[
                "bootstrap",
                &format!("gui/{uid}"),
                &job_file.to_string_lossy(),
            ],
        )
    }
}

/// What launchd says about a job, once it has loaded it (`launchctl print`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// `running`, `spawn scheduled`, `not running` and so on.
    pub state: String,
    /// The pid of the job's process while it runs.
    pub pid: Option<u32>,
    /// How the job's process last exited, as launchctl words it.
    pub last_exit: Option<String>,
}

impl Job {
    /// The pid of the job's process, when the job is running.
    pub fn running_pid(&self) -> Option<u32> {
        (self.state == "running").then_some(self.pid).flatten()
    }

    /// `state = spawn scheduled, last exit code = 2`.
    pub fn text(&self) -> String {
        match &self.last_exit {
            Some(exit) => format!("state = {}, last exit code = {exit}", self.state),
            None => format!("state = {}", self.state),
        }
    }
}

/// Reads what `launchctl print <service>` printed. launchctl indents the
/// job's own fields by one tab; deeper lines belong to nested sections, some
/// of which have a `state` of their own. Fails when the job has no `state`
/// line or a `pid` that is not a number, since launchctl then printed
/// something builds does not know how to read.
pub fn parse_job(text: &str) -> Result<Job> {
    let field = |key: &str| {
        text.lines()
            .find_map(|line| {
                line.strip_prefix('\t')?
                    .strip_prefix(key)?
                    .strip_prefix(" = ")
            })
            .map(|value| value.trim().to_string())
    };
    let Some(state) = field("state") else {
        fail!("launchctl print printed no state for the job: {text:?}");
    };
    let pid = match field("pid") {
        None => None,
        Some(pid) => match pid.parse() {
            Ok(pid) => Some(pid),
            Err(_) => fail!("launchctl print printed a pid that is not a number: {pid:?}"),
        },
    };
    Ok(Job {
        state,
        pid,
        last_exit: field("last exit code"),
    })
}

/// Runs <system>'s <program> <args>, and fails with what it said when it
/// fails.
pub(crate) fn run(system: &System, program: Program, args: &[&str]) -> Result<()> {
    let name = program.name();
    let output = system
        .command(program)?
        .args(args)
        .output()
        .context(|| format!("running {name}"))?;
    if !output.status.success() {
        fail!(
            "{name} {} failed ({}): {}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `launchctl print` prints for a running job and for one launchd
    /// keeps starting again, cut to the lines that matter and one nested
    /// section with a `state` of its own.
    const RUNNING: &str = "gui/501/local.builds-cleanup = {\n\tactive count = 1\n\tstate = running\n\n\tprogram = /bin/sh\n\tpid = 2914\n\tlast exit code = (never exited)\n\tendpoints = {\n\t\tstate = active\n\t}\n}\n";
    const RESPAWNING: &str = "gui/501/local.builds-cleanup = {\n\tendpoints = {\n\t\tstate = active\n\t}\n\tstate = spawn scheduled\n\tlast exit code = 2\n}\n";

    #[test]
    fn reads_what_launchctl_says_about_a_job() {
        let running = parse_job(RUNNING).unwrap();
        assert_eq!(
            running,
            Job {
                state: "running".to_string(),
                pid: Some(2914),
                last_exit: Some("(never exited)".to_string()),
            }
        );
        assert_eq!(running.running_pid(), Some(2914));
        let respawning = parse_job(RESPAWNING).unwrap();
        assert_eq!(respawning.state, "spawn scheduled");
        assert_eq!(respawning.running_pid(), None);
        assert_eq!(
            respawning.text(),
            "state = spawn scheduled, last exit code = 2"
        );
    }

    /// Output with no state for the job, or a pid that is not a number, is a
    /// failure, not a job with an empty state or no pid.
    #[test]
    fn launchctl_output_builds_cannot_read_is_an_error() {
        assert!(parse_job("gui/501/x = {\n\tendpoints = {\n\t\tstate = active\n\t}\n}\n").is_err());
        assert!(parse_job("\tstate = running\n\tpid = twelve\n").is_err());
        assert_eq!(parse_job("\tstate = not running\n").unwrap().pid, None);
    }
}
