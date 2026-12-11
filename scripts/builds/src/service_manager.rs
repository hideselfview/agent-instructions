//! launchd, which runs builds' jobs on each Mac: the cleanup service
//! (cleanup_service.rs) and the NativeLink service (nativelink_service.rs).
//! One `Manager` reads, stops and starts the job of one label.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use wait_timeout::ChildExt;

use crate::fail;
use crate::fail::{Context, Result};
use crate::system::{Program, System};

/// launchctl's exit code when the domain has no service of the label.
const NO_SUCH_SERVICE: i32 = 113;

/// How long a launchctl command may run. launchd answers each one at once
/// unless it is stuck: a `kickstart` of a job whose program it cannot spawn
/// never returns.
const LAUNCHCTL_LIMIT: Duration = Duration::from_secs(30);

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
        let output = output_within(
            system
                .command(Program::Launchctl)?
                .args(["print", &service]),
            LAUNCHCTL_LIMIT,
            "launchctl",
        )?;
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

    /// Whether launchd has loaded the job from a file whose program is
    /// <program>, the program that the job's file now names. A job that
    /// launchd loaded before an install changed the file keeps the old
    /// program, and fails to start once the install removes it.
    /// Fails when launchctl printed a loaded job with no program.
    pub fn runs_program(self, system: &System, uid: u32, program: &Path) -> Result<bool> {
        match self.read_job(system, uid)? {
            None => Ok(false),
            Some(job) => Ok(job.loaded_program()? == program.to_string_lossy()),
        }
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
    /// The program launchd runs for the job: the one in the job's file when
    /// launchd loaded it.
    pub program: Option<String>,
}

impl Job {
    /// The pid of the job's process, when the job is running.
    pub fn running_pid(&self) -> Option<u32> {
        (self.state == "running").then_some(self.pid).flatten()
    }

    /// The program launchd runs for the job. Fails when launchctl printed
    /// none, since builds then cannot tell which program the job runs.
    pub fn loaded_program(&self) -> Result<&str> {
        match &self.program {
            Some(program) => Ok(program),
            None => fail!(
                "launchctl print printed no program for the job ({})",
                self.text()
            ),
        }
    }

    /// Whether launchd cannot start the job's program: its state is `spawn
    /// failed`, or its last exit code is 78 (EX_CONFIG), as for a program
    /// that no longer exists.
    pub fn cannot_spawn(&self) -> bool {
        self.state == "spawn failed"
            || self
                .last_exit
                .as_deref()
                .is_some_and(|exit| exit.split(':').next() == Some("78"))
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
        program: field("program"),
    })
}

/// Runs <system>'s <program> <args>, and fails with what it said when it
/// fails.
pub(crate) fn run(system: &System, program: Program, args: &[&str]) -> Result<()> {
    let name = program.name();
    let output = output_within(system.command(program)?.args(args), LAUNCHCTL_LIMIT, name)?;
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

/// Runs <command> and returns what it printed, or fails when it has not
/// ended after <limit>, after it kills the command. <name> names it in the
/// failure.
fn output_within(command: &mut Command, limit: Duration, name: &str) -> Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context(|| format!("running {name}"))?;
    let printed = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes)?;
            }
            std::io::Result::Ok(bytes)
        })
    };
    let stdout = printed(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = printed(child.stderr.take().map(|p| Box::new(p) as _));
    let status = child
        .wait_timeout(limit)
        .context(|| format!("waiting for {name}"))?;
    let Some(status) = status else {
        child.kill().context(|| format!("stopping {name}"))?;
        child.wait().context(|| format!("waiting for {name}"))?;
        fail!(
            "{name} had not ended after {} seconds, so builds stopped it",
            limit.as_secs()
        );
    };
    Ok(Output {
        status,
        stdout: stdout
            .join()
            .expect("reading stdout does not panic")
            .context(|| format!("reading what {name} printed"))?,
        stderr: stderr
            .join()
            .expect("reading stderr does not panic")
            .context(|| format!("reading what {name} printed"))?,
    })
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
                program: Some("/bin/sh".to_string()),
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

    /// A job that launchd cannot spawn, as `launchctl print` shows it.
    #[test]
    fn a_job_launchd_cannot_spawn_is_told_from_one_that_failed_once() {
        let failed = parse_job(
            "\tstate = spawn failed\n\tprogram = /gone/builds\n\tlast exit code = 78: EX_CONFIG\n",
        )
        .unwrap();
        assert!(failed.cannot_spawn());
        assert_eq!(failed.program.as_deref(), Some("/gone/builds"));
        let exit_78 =
            parse_job("\tstate = not running\n\tlast exit code = 78: EX_CONFIG\n").unwrap();
        assert!(exit_78.cannot_spawn());
        let cleanup_failed = parse_job("\tstate = not running\n\tlast exit code = 1\n").unwrap();
        assert!(!cleanup_failed.cannot_spawn());
        assert!(!parse_job(RUNNING).unwrap().cannot_spawn());
    }

    /// A command that does not end is stopped, and one that ends is read whole.
    #[test]
    fn a_command_that_does_not_end_is_stopped_after_its_limit() {
        let mut hung = Command::new("sh");
        hung.args(["-c", "sleep 30"]);
        let error = output_within(&mut hung, Duration::from_millis(200), "sh")
            .unwrap_err()
            .text();
        assert!(error.contains("had not ended"), "{error}");
        let mut quick = Command::new("sh");
        quick.args(["-c", "echo out; echo err >&2; exit 3"]);
        let output = output_within(&mut quick, Duration::from_secs(30), "sh").unwrap();
        assert_eq!(output.stdout, b"out\n");
        assert_eq!(output.stderr, b"err\n");
        assert_eq!(output.status.code(), Some(3));
    }
}
